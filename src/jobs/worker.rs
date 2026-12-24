use std::{sync::Arc, time::Duration as StdDuration};

use serde::Deserialize;
use time::{Duration, OffsetDateTime};
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use super::{
    Jobs, db_failure_category,
    error::JobsError,
    model::JobPayload,
    official_accounts::{OfficialAccountBridge, download_failure_category},
};
use crate::{
    db::*,
    http_client::{
        BeatmapDownloadRequest, DownloadError, DownloadManager, DownloaderConfig, OfficialSource,
        SourcePolicy,
    },
    mirror::{error::MirrorError, model::UpstreamSnapshot, upstream},
};

#[derive(Clone, Copy)]
pub(super) enum WorkerMode {
    General,
    Admin,
    Import,
}

impl Jobs {
    pub(super) async fn worker_loop(
        &self,
        name: String,
        stop: CancellationToken,
        mode: WorkerMode,
    ) -> Result<(), JobsError> {
        loop {
            match self.worker_loop_inner(&name, &stop, mode).await {
                Err(JobsError::Db(DbError::LeaseLost { .. })) => continue,
                result => return result,
            }
        }
    }

    async fn worker_loop_inner(
        &self,
        name: &str,
        stop: &CancellationToken,
        mode: WorkerMode,
    ) -> Result<(), JobsError> {
        let lease_duration = Duration::seconds(self.config.scheduler.lease_seconds as i64);
        let signals = &self.mirror.db.signals;
        let ready = match mode {
            WorkerMode::General => &signals.general,
            WorkerMode::Admin => &signals.admin,
            WorkerMode::Import => &signals.import,
        };
        loop {
            if stop.is_cancelled() {
                return Ok(());
            }
            if matches!(mode, WorkerMode::Import)
                && self.mirror.storage.require_space(0).is_err_and(|error| {
                    matches!(error, crate::storage::error::StorageError::Io(ref io) if disk_full(io))
                })
            {
                tokio::select! {
                    _ = stop.cancelled() => return Ok(()),
                    _ = tokio::time::sleep(StdDuration::from_secs(self.config.downloader.retry_seconds)) => continue,
                }
            }

            let Some(job) = self.claim_worker_job(mode, name, lease_duration).await? else {
                tokio::select! {
                    _ = stop.cancelled() => return Ok(()),
                    _ = ready.notified() => continue,
                }
            };
            if !matches!(mode, WorkerMode::Admin) {
                ready.notify_one();
            }
            self.run_claimed_job(&job, stop, lease_duration).await?;
        }
    }

    async fn claim_worker_job(
        &self,
        mode: WorkerMode,
        name: &str,
        lease_duration: Duration,
    ) -> Result<Option<JobLease>, JobsError> {
        let db = &self.mirror.db;
        let job = match mode {
            WorkerMode::Admin => {
                db.claim_next_admin_job(&[JobKind::CheckUpdate], name, lease_duration)
                    .await?
            }
            WorkerMode::Import => {
                db.claim_next_job(&[JobKind::Import], name, lease_duration)
                    .await?
            }
            WorkerMode::General => {
                let kinds = [
                    JobKind::PrepareSet,
                    JobKind::CheckUpdate,
                    JobKind::Cleanup,
                    JobKind::ResolveBeatmap,
                ];

                db.claim_next_job(&kinds, name, lease_duration).await?
            }
        };
        Ok(job)
    }

    async fn run_claimed_job(
        &self,
        job: &JobLease,
        stop: &CancellationToken,
        lease_duration: Duration,
    ) -> Result<(), JobsError> {
        let local_stop = stop.child_token();
        let started = std::time::Instant::now();

        let span = tracing::info_span!(
            "job",
            job_id = job.row.id,
            set_id = ?job.row.beatmapset_id,
            kind = job.row.kind.as_str(),
            fencing = job.token.fencing
        );
        let execution = self.execute_job(job, &local_stop).instrument(span);
        tokio::pin!(execution);
        let period = StdDuration::from_secs((self.config.scheduler.lease_seconds / 3).max(1));
        let mut heartbeat = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        // biased: 任务已完成时优先结算, 避免停机与完成同时就绪时把已发布结果重新入队.

        let result = loop {
            tokio::select! {
                biased;
                result = &mut execution => break result,
                _ = stop.cancelled() => {
                    local_stop.cancel();
                    self.requeue_after_shutdown(job).await;
                    return Ok(());
                }
                _ = heartbeat.tick() => {
                    let heartbeat = self.mirror.db.heartbeat_job(job.token, lease_duration).await?;
                    if !matches!(heartbeat, Heartbeat::Alive) {
                        local_stop.cancel();
                        break Err(JobsError::Cancelled);
                    }
                    self.mirror.db.renew_blob_refs(job.token, lease_duration * 2).await?;
                }
            }
        };
        self.settle_job(job, stop, started, result).await
    }

    async fn settle_job(
        &self,
        job: &JobLease,
        stop: &CancellationToken,
        started: std::time::Instant,
        result: Result<serde_json::Value, JobsError>,
    ) -> Result<(), JobsError> {
        match result {
            Ok(summary) => {
                tracing::info!(
                    job_id = job.row.id,
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "job completed"
                );
                self.finish_if_owned(
                    job.token,
                    JobFinish::Succeeded {
                        summary: Some(summary.to_string()),
                    },
                )
                .await?;
            }

            // 停机时 execution 可能先于 select 返回 Cancelled, 不能据此永久取消.
            Err(JobsError::Cancelled) if stop.is_cancelled() => {
                self.requeue_after_shutdown(job).await
            }
            Err(JobsError::Cancelled) => {
                self.finish_if_owned(job.token, JobFinish::Cancelled)
                    .await?
            }
            Err(error) if waiting_for_disk(&error) => self.requeue_for_disk(job).await?,
            Err(JobsError::Deferred) => self.requeue_deferred(job).await?,
            Err(error) if is_stale_result(&error) => {
                tracing::debug!(
                    job_id = job.row.id,
                    set_id = ?job.row.beatmapset_id,
                    failure = job_failure_category(&error),
                    "stale job result discarded"
                );
                self.finish_if_owned(job.token, JobFinish::Cancelled)
                    .await?;
            }
            Err(error) => {
                if let Some(finish) = self.handle_job_failure(job, error, started).await? {
                    return self.finish_if_owned(job.token, finish).await;
                }
            }
        }
        if job.row.kind == JobKind::Import {
            self.mirror
                .storage
                .cleanup_attempt(&self.mirror.db, job.token)
                .await;
        }
        Ok(())
    }

    async fn requeue_for_disk(&self, job: &JobLease) -> Result<(), JobsError> {
        let reason = "waiting for disk space";
        if job.row.error_summary.as_deref() != Some(reason) {
            tracing::warn!(job_id = job.row.id, "waiting for disk space");
        }
        self.mirror
            .db
            .requeue_waiting_job(
                job.token,
                OffsetDateTime::now_utc()
                    + Duration::seconds(self.config.downloader.retry_seconds as i64),
                reason,
            )
            .await?;
        Ok(())
    }

    async fn requeue_deferred(&self, job: &JobLease) -> Result<(), JobsError> {
        const REASON: &str = "waiting for capacity";
        let now = OffsetDateTime::now_utc();
        let (run_after, wait_reason) = match self.mirror.db.next_download_at().await? {
            Some(ready) => (ready.max(now), REASON),
            None => (
                now + Duration::seconds(self.config.downloader.retry_seconds as i64),
                "no enabled account with session",
            ),
        };
        if job.row.error_summary.as_deref() != Some(REASON) {
            tracing::info!(
                job_id = job.row.id,
                set_id = ?job.row.beatmapset_id,
                retry_at = %run_after,
                retry_reason = wait_reason,
                "job deferred"
            );
        } else {
            tracing::debug!(
                job_id = job.row.id,
                set_id = ?job.row.beatmapset_id,
                retry_at = %run_after,
                retry_reason = wait_reason,
                "job deferred"
            );
        }
        // 账号创建/启用按该精确文案唤醒等待中的任务.
        self.mirror
            .db
            .requeue_waiting_job(job.token, run_after, REASON)
            .await?;
        Ok(())
    }

    async fn handle_job_failure(
        &self,
        job: &JobLease,
        error: JobsError,
        started: std::time::Instant,
    ) -> Result<Option<JobFinish>, JobsError> {
        tracing::warn!(
            job_id = job.row.id,
            set_id = ?job.row.beatmapset_id,
            attempt = job.row.attempts,
            elapsed_ms = started.elapsed().as_millis() as u64,
            failure = job_failure_category(&error),
            "job attempt failed"
        );
        let missing = matches!(&error, JobsError::Api(rosu_v2::error::OsuError::NotFound));
        let attempt_limit = if job.row.kind == JobKind::ResolveBeatmap
            || matches!(&error, JobsError::QueryFailed)
        {
            self.config.osu_api.max_attempts
        } else {
            self.config.downloader.max_attempts
        };
        let exhausted = job.row.attempts >= attempt_limit as i32;
        let checking = job.row.kind == JobKind::CheckUpdate;
        if (missing || (checking && exhausted))
            && let Some(set_id) = job.row.beatmapset_id
            && let Some(finish) = self
                .record_unavailable(job, set_id, missing, exhausted)
                .await?
        {
            return Ok(Some(finish));
        }
        if missing || exhausted {
            self.finish_if_owned(
                job.token,
                JobFinish::Failed {
                    error: if missing {
                        "upstream item unavailable".into()
                    } else if job.row.kind == JobKind::Import {
                        format!("import failed: {}", job_failure_category(&error))
                    } else {
                        "background operation failed".into()
                    },
                },
            )
            .await?;
        } else {
            let delay = self
                .config
                .downloader
                .retry_seconds
                .saturating_mul(1u64 << job.row.attempts.clamp(0, 10));
            tracing::debug!(
                retry_reason = "retrying background operation",
                attempt = job.row.attempts,
                "job attempt requeued"
            );
            self.mirror
                .db
                .requeue_job(
                    job.token,
                    OffsetDateTime::now_utc() + Duration::seconds(delay as i64),
                    "retrying background operation",
                )
                .await?;
        }

        Ok(None)
    }

    async fn record_unavailable(
        &self,
        job: &JobLease,
        set_id: i64,
        missing: bool,
        exhausted: bool,
    ) -> Result<Option<JobFinish>, JobsError> {
        let checking = job.row.kind == JobKind::CheckUpdate;
        let set = self
            .mirror
            .db
            .get_set(set_id)
            .await?
            .ok_or_else(|| JobsError::Invalid("set disappeared".into()))?;
        let stop_checks =
            checking && (exhausted || set.upstream_state.as_deref() == Some("unavailable"));
        let recorded = self
            .mirror
            .db
            .record_check_result(
                job.token,
                &CheckOutcome {
                    set_id,
                    expected_generation: set.generation,
                    status: set.status,
                    last_updated: set.last_updated,
                    next_check_at: (!stop_checks).then(|| {
                        OffsetDateTime::now_utc()
                            + Duration::seconds(self.config.osu_api.not_found_seconds as i64)
                    }),
                    upstream_state: Some("unavailable".into()),
                    metadata: None,
                },
            )
            .await?;
        if recorded.is_none() {
            tracing::debug!(
                job_id = job.row.id,
                set_id,
                expected_generation = set.generation,
                "check result discarded because the set changed"
            );

            return Ok(Some(JobFinish::Cancelled));
        }
        if missing
            && checking
            && set.source == SetSource::Upload
            && !set.update_enabled
            && set.ready
        {
            return Ok(Some(JobFinish::Succeeded {
                summary: Some(
                    serde_json::json!({"ready":true,"upstream":"unavailable"}).to_string(),
                ),
            }));
        }
        Ok(None)
    }

    async fn finish_if_owned(&self, token: LeaseToken, finish: JobFinish) -> Result<(), JobsError> {
        match self.mirror.db.finish_job(token, finish).await {
            Ok(()) | Err(DbError::LeaseLost { .. }) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// 停机中断的运行任务回到队列, 回退 attempts 以便重启后复用同一查询去重键.
    async fn requeue_after_shutdown(&self, job: &JobLease) {
        let lease = Duration::seconds(self.config.scheduler.lease_seconds as i64);
        match self.mirror.db.heartbeat_job(job.token, lease).await {
            Ok(Heartbeat::Alive) => {
                match self
                    .mirror
                    .db
                    .requeue_waiting_job(
                        job.token,
                        OffsetDateTime::now_utc(),
                        "interrupted by shutdown",
                    )
                    .await
                {
                    Ok(()) => tracing::info!(
                        job_id = job.row.id,
                        kind = job.row.kind.as_str(),
                        "job requeued for shutdown"
                    ),
                    Err(error) => tracing::warn!(
                        job_id = job.row.id,
                        failure = db_failure_category(&error),
                        "shutdown requeue failed"
                    ),
                }
            }
            Ok(Heartbeat::CancelRequested) => {
                if let Err(error) = self.finish_if_owned(job.token, JobFinish::Cancelled).await {
                    tracing::warn!(
                        job_id = job.row.id,
                        failure = job_failure_category(&error),
                        "shutdown cancellation failed"
                    );
                }
            }
            Ok(Heartbeat::Lost) => {
                tracing::debug!(job_id = job.row.id, "job lease lost during shutdown");
            }
            Err(error) => tracing::warn!(
                job_id = job.row.id,
                failure = db_failure_category(&error),
                "shutdown requeue failed"
            ),
        }
    }

    /// generation 已变或 set 已禁用时丢弃检查结果, 不覆盖更新后的当前索引.
    async fn persist_check(&self, job: &JobLease, outcome: CheckOutcome) -> Result<(), JobsError> {
        match self
            .mirror
            .db
            .record_check_result(job.token, &outcome)
            .await?
        {
            Some(_) => Ok(()),
            None => {
                tracing::debug!(
                    job_id = job.row.id,
                    set_id = outcome.set_id,
                    expected_generation = outcome.expected_generation,
                    "check result discarded because the set changed"
                );
                Ok(())
            }
        }
    }

    async fn execute_job(
        &self,
        job: &JobLease,
        stop: &CancellationToken,
    ) -> Result<serde_json::Value, JobsError> {
        if job.row.kind == JobKind::Cleanup {
            return self.execute_cleanup(job, stop).await;
        }
        let payload = JobPayload::deserialize(&job.row.metadata)?;
        match job.row.kind {
            JobKind::ResolveBeatmap => self.resolve_beatmap(job, stop).await,
            _ => self.execute_set_job(job, payload, stop).await,
        }
    }

    async fn execute_cleanup(
        &self,
        job: &JobLease,
        stop: &CancellationToken,
    ) -> Result<serde_json::Value, JobsError> {
        let scanned = match self
            .mirror
            .storage
            .reconcile(
                &self.mirror.db,
                Duration::seconds(self.config.cleanup.staging_seconds as i64),
                stop,
            )
            .await
        {
            Ok(scanned) => scanned,
            Err(crate::storage::error::StorageError::Cancelled) => {
                return Err(JobsError::Cancelled);
            }
            Err(err) => return Err(err.into()),
        };
        let mut report = match self
            .mirror
            .storage
            .collect(
                &self.mirror.db,
                Duration::seconds(self.config.cleanup.grace_seconds as i64),
                self.config.cleanup.batch_size,
                stop,
            )
            .await
        {
            Ok(report) => report,
            Err(crate::storage::error::StorageError::Cancelled) => {
                return Err(JobsError::Cancelled);
            }
            Err(err) => return Err(err.into()),
        };
        report.scanned = scanned;
        tracing::info!(
            scanned,
            deleted = report.deleted,
            released_bytes = report.released_bytes,
            failed = report.failed,
            blocked_current = report.blocked_references.current,
            blocked_job = report.blocked_references.job,
            "cleanup pass finished"
        );
        let summary = serde_json::to_value(&report)?;
        match self
            .mirror
            .db
            .record_cleanup_report(job.token, &summary)
            .await
        {
            Ok(()) | Err(DbError::LeaseLost { .. }) => {}
            Err(error) => return Err(error.into()),
        }

        Ok(summary)
    }

    async fn resolve_beatmap(
        &self,
        job: &JobLease,
        stop: &CancellationToken,
    ) -> Result<serde_json::Value, JobsError> {
        let value = self
            .query_value(job, ApiQueryKind::BeatmapResolve, "resolve", false, stop)
            .await?;
        let id = value["set_id"]
            .as_u64()
            .and_then(|id| u32::try_from(id).ok())
            .ok_or_else(|| JobsError::Invalid("invalid resolved set".into()))?;
        match self
            .mirror
            .request_set(id, crate::mirror::CacheAccess::AllowQueue)
            .await
        {
            Ok(_) | Err(MirrorError::Unavailable) => {}
            Err(error) => return Err(error.into()),
        }

        Ok(value)
    }

    async fn execute_set_job(
        &self,
        job: &JobLease,
        payload: JobPayload,
        stop: &CancellationToken,
    ) -> Result<serde_json::Value, JobsError> {
        let official_id = payload
            .official_set_id
            .filter(|id| *id > 0)
            .ok_or_else(|| JobsError::Invalid("missing set id".into()))?;
        let set = self
            .mirror
            .db
            .get_set_by_official(official_id as i64)
            .await?
            .ok_or_else(|| JobsError::Invalid("set not registered".into()))?;
        if set.is_disabled() {
            return Err(JobsError::Cancelled);
        }

        if job.row.kind == JobKind::PrepareSet
            && let Some(summary) = self.check_preparation(job, &set)?
        {
            return Ok(summary);
        }
        if let Some(relative) = payload.upload_path {
            return self.import_upload(job, &set, official_id, &relative).await;
        }
        let suffix = if set.source == SetSource::Upload || set.metadata["incomplete"] == true {
            format!("full:{}", job.row.attempts)
        } else {
            format!("pre:{}", job.row.attempts)
        };
        // 管理员豁免只作用于本次检查的首次尝试, 重试按普通后台请求计数.
        let admin_exempt =
            payload.admin && job.row.kind == JobKind::CheckUpdate && job.row.attempts <= 1;
        let upstream = self
            .query_set(job, Some(&set), &suffix, admin_exempt, stop)
            .await?;
        if upstream.set_id != official_id {
            return Err(JobsError::Invalid("upstream returned different set".into()));
        }

        if job.row.kind == JobKind::CheckUpdate
            && let Some(summary) = self
                .check_for_changes(job, &set, &upstream, payload.force)
                .await?
        {
            return Ok(summary);
        }
        self.download_and_publish(job, &set, official_id, &upstream, stop)
            .await
    }

    fn check_preparation(
        &self,
        job: &JobLease,
        set: &BeatmapsetRow,
    ) -> Result<Option<serde_json::Value>, JobsError> {
        if set.ready {
            tracing::debug!(
                job_id = job.row.id,
                set_id = set.id,
                generation = set.generation,
                "set already ready before preparation"
            );
            return Ok(Some(
                serde_json::json!({"ready":true,"generation":set.generation}),
            ));
        }
        if set.source == SetSource::Upload && !set.update_enabled {
            tracing::debug!(
                job_id = job.row.id,
                set_id = set.id,
                "upload update disabled; official preparation skipped"
            );
            return Ok(Some(
                serde_json::json!({"ready":false,"skipped":"upload update disabled"}),
            ));
        }
        self.mirror
            .storage
            .require_space(self.config.storage.max_package_bytes)?;

        Ok(None)
    }

    async fn import_upload(
        &self,
        job: &JobLease,
        set: &BeatmapsetRow,
        official_id: u32,
        relative: &str,
    ) -> Result<serde_json::Value, JobsError> {
        // 本地上传先离线解包归档并置为就绪, 官方状态由后台 CheckUpdate 异步同步.
        let retention = Duration::seconds(self.config.cleanup.staging_seconds as i64);
        let package = self.mirror.storage.path(relative)?;
        let imported = self
            .mirror
            .storage
            .import_package(&self.mirror.db, job.token, package, official_id, retention)
            .await?;
        let generation = self.mirror.publish_upload(job.token, set, imported).await?;
        tracing::info!(generation, "upload set published");

        Ok(serde_json::json!({"generation":generation}))
    }

    async fn check_for_changes(
        &self,
        job: &JobLease,
        set: &BeatmapsetRow,
        upstream: &UpstreamSnapshot,
        force: bool,
    ) -> Result<Option<serde_json::Value>, JobsError> {
        let upload_only = set.source == SetSource::Upload && !set.update_enabled;

        let unchanged = !upload_only
            && set.ready
            && !force
            && UpstreamSnapshot::deserialize(&set.metadata)
                .is_ok_and(|old| !upstream::content_changed(&old, upstream));
        if !upload_only && !unchanged {
            return Ok(None);
        }
        let maps = self.mirror.db.set_beatmaps(set.id).await?;
        let metadata = upstream::checked_metadata(
            upstream,
            set.metadata["missing_resources"] == true,
            maps.iter()
                .filter(|map| map.active)
                .map(|map| (map.beatmap_id, map.checksum.as_deref())),
        )?;
        self.persist_check(
            job,
            CheckOutcome {
                set_id: set.id,
                expected_generation: set.generation,
                status: upstream.status.clone(),
                last_updated: Some(upstream.last_updated),
                next_check_at: upstream::next_check(
                    upstream,
                    OffsetDateTime::now_utc(),
                    &self.config.scheduler,
                ),
                upstream_state: None,
                metadata: Some(metadata),
            },
        )
        .await?;

        let summary = if upload_only {
            serde_json::json!({"changed":false,"skipped":"upload update disabled"})
        } else {
            serde_json::json!({"changed":false})
        };
        Ok(Some(summary))
    }

    async fn download_and_publish(
        &self,
        job: &JobLease,
        set: &BeatmapsetRow,
        official_id: u32,
        upstream: &UpstreamSnapshot,
        stop: &CancellationToken,
    ) -> Result<serde_json::Value, JobsError> {
        let retention = Duration::seconds(self.config.cleanup.staging_seconds as i64);
        let imported = async {
            let package = self.download(job, set, stop).await?;
            let package = self
                .mirror
                .storage
                .import_package(&self.mirror.db, job.token, package, official_id, retention)
                .await?;
            Ok::<_, JobsError>(package)
        }
        .await;
        self.mirror
            .storage
            .cleanup_attempt(&self.mirror.db, job.token)
            .await;
        let imported = imported?;
        let after = self
            .query_set(
                job,
                Some(set),
                &format!("post:{}", job.row.attempts),
                false,
                stop,
            )
            .await?;
        if upstream::content_changed(upstream, &after) {
            return Err(JobsError::Invalid(
                "upstream changed while downloading".into(),
            ));
        }
        let generation = self
            .mirror
            .publish(
                job.token,
                set,
                imported,
                &after,
                SetSource::Official,
                &self.config.scheduler,
            )
            .await?;
        tracing::info!(generation, "set published");
        Ok(serde_json::json!({"generation":generation}))
    }

    async fn download(
        &self,
        job: &JobLease,
        set: &BeatmapsetRow,
        stop: &CancellationToken,
    ) -> Result<std::path::PathBuf, JobsError> {
        let started = std::time::Instant::now();
        if self
            .mirror
            .db
            .service_cooldown_until("ip")
            .await?
            .is_some_and(|until| until > OffsetDateTime::now_utc())
        {
            return Err(JobsError::Deferred);
        }
        let _permit = tokio::select! {
            _ = stop.cancelled() => return Err(JobsError::Cancelled),
            permit = self.download_slots.acquire() => permit.map_err(|_| JobsError::Cancelled)?,
        };
        self.mirror
            .storage
            .require_space(self.config.storage.max_package_bytes)?;
        let (record, path) = self
            .mirror
            .storage
            .plan_file(
                &self.mirror.db,
                job.token,
                "package.osz",
                ManagedCategory::Download,
                Duration::seconds(self.config.cleanup.staging_seconds as i64),
            )
            .await?;
        let accounts = Arc::new(OfficialAccountBridge::new(
            self.mirror.db.clone(),
            self.config,
            set.id,
            set.official_set_id,
            job.token,
        ));
        let official = Arc::new(OfficialSource::with_transport_cache(
            accounts,
            DownloaderConfig {
                max_concurrent_files: self.config.downloader.concurrency.max(1),
                requests_per_file: self.config.downloader.requests_per_file,
                wait_timeout: None,
                download_timeout: Some(StdDuration::from_secs(
                    self.config.downloader.timeout_seconds,
                )),
            },
            self.official_transports.clone(),
        ));
        let manager = DownloadManager::builder()
            .with_official(official, SourcePolicy::default())
            .with_transport(self.shared_transport()?)
            .build()
            .map_err(|_| JobsError::Invalid("downloader initialization failed".into()))?;
        let mut request = BeatmapDownloadRequest::new(set.official_set_id as u64, path.clone());
        request.options.max_bytes = Some(self.config.storage.max_package_bytes);
        request.options.cancellation = stop.child_token();
        match manager.download(request).await {
            Ok(result) => {
                self.mirror
                    .db
                    .mark_managed_present(record, result.bytes as i64)
                    .await?;
                tracing::info!(
                    set_id = set.id,
                    bytes = result.bytes,
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "official package downloaded"
                );
                Ok(path)
            }
            Err(failure) => {
                let message = match &failure.reason {
                    DownloadError::SizeLimitExceeded { .. } => "package size exceeds limit",
                    DownloadError::InvalidResponse(msg) if msg.contains("login page") => {
                        "download returned login page"
                    }
                    _ => "official package download failed",
                };
                self.mirror.db.mark_managed_error(record, message).await?;
                match &failure.reason {
                    DownloadError::SourceOverloaded => Err(JobsError::Deferred),
                    DownloadError::Cancelled => Err(JobsError::Cancelled),
                    DownloadError::SizeLimitExceeded { .. } => {
                        tracing::warn!(
                            set_id = set.id,
                            failure = "package_too_large",
                            elapsed_ms = started.elapsed().as_millis() as u64,
                            "official package rejected by size limit"
                        );
                        Err(JobsError::Invalid("package size exceeds limit".into()))
                    }
                    DownloadError::InvalidResponse(msg) if msg.contains("login page") => {
                        Err(JobsError::Invalid("download returned login page".into()))
                    }
                    _ => Err(failure.into()),
                }
            }
        }
    }
}

fn disk_full(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded
    )
}

fn waiting_for_disk(error: &JobsError) -> bool {
    match error {
        JobsError::Storage(crate::storage::error::StorageError::Io(error)) => disk_full(error),
        JobsError::Download(failure) => {
            matches!(&failure.reason, DownloadError::Io(error) if disk_full(error))
        }
        _ => false,
    }
}

/// 管理员删除或并发发布已改变当前索引, 旧任务不应继续重试.
fn is_stale_result(error: &JobsError) -> bool {
    matches!(
        error,
        JobsError::Db(DbError::SetDisabled(_) | DbError::PublishConflict { .. })
            | JobsError::Mirror(MirrorError::Db(
                DbError::SetDisabled(_) | DbError::PublishConflict { .. },
            ))
            | JobsError::Mirror(MirrorError::Conflict)
    )
}

fn job_failure_category(error: &JobsError) -> &'static str {
    match error {
        JobsError::Db(error) => db_failure_category(error),
        JobsError::Storage(crate::storage::error::StorageError::Db(error)) => {
            db_failure_category(error)
        }
        JobsError::Storage(error) => error.error_code(),
        JobsError::Mirror(MirrorError::Db(error)) => db_failure_category(error),
        JobsError::Mirror(MirrorError::Invalid(_)) => "mirror_invalid",
        JobsError::Mirror(MirrorError::Unavailable) => "mirror_unavailable",
        JobsError::Mirror(MirrorError::Conflict) => "mirror_conflict",
        JobsError::Mirror(_) => "mirror",
        JobsError::Api(rosu_v2::error::OsuError::NotFound) => "upstream_not_found",
        JobsError::Api(rosu_v2::error::OsuError::RequestTimeout) => "upstream_timeout",
        JobsError::Api(rosu_v2::error::OsuError::ServiceUnavailable { .. }) => {
            "upstream_unavailable"
        }
        JobsError::Api(rosu_v2::error::OsuError::Response { status, .. })
            if matches!(status.as_u16(), 429 | 503) =>
        {
            "upstream_unavailable"
        }
        JobsError::Api(_) => "upstream_api",
        JobsError::Download(failure) => download_failure_category(failure),
        JobsError::Json(_) => "invalid_data",
        JobsError::QueryFailed => "query_failed",
        JobsError::UploadConflict(_) => "upload_conflict",
        JobsError::Invalid(_) => "invalid_state",
        JobsError::Cancelled => "cancelled",
        JobsError::Deferred => "deferred",
    }
}

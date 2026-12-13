use std::{sync::Arc, time::Duration as StdDuration};

use chrono::{DateTime, Duration, Utc};
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use super::{Jobs, error::JobsError, model::JobPayload};
use crate::{
    db::*,
    http_client::{
        DownloadError, DownloadFailure, DownloadRequest, Downloader, DownloaderConfig, OsuCookie,
    },
    mirror::{error::MirrorError, model::UpstreamSnapshot, upstream},
};

impl Jobs {
    pub(super) async fn worker_loop(
        &self,
        name: String,
        stop: CancellationToken,
        admin_only: bool,
    ) -> Result<(), JobsError> {
        loop {
            match self
                .worker_loop_inner(name.clone(), stop.clone(), admin_only)
                .await
            {
                Err(JobsError::Db(DbError::LeaseLost { .. })) => continue,
                result => return result,
            }
        }
    }

    async fn worker_loop_inner(
        &self,
        name: String,
        stop: CancellationToken,
        admin_only: bool,
    ) -> Result<(), JobsError> {
        let lease_duration = Duration::seconds(self.config.scheduler.lease_seconds as i64);
        loop {
            if stop.is_cancelled() {
                return Ok(());
            }
            let kinds = [
                JobKind::PrepareSet,
                JobKind::CheckUpdate,
                JobKind::Import,
                JobKind::Cleanup,
                JobKind::ResolveBeatmap,
            ];
            let job = if admin_only {
                self.mirror
                    .db
                    .claim_next_admin_job(&[JobKind::CheckUpdate], &name, lease_duration)
                    .await?
            } else {
                self.mirror
                    .db
                    .claim_next_job(&kinds, &name, lease_duration)
                    .await?
            };
            let Some(job) = job else {
                tokio::select! {_ = stop.cancelled() => return Ok(()), _ = tokio::time::sleep(StdDuration::from_secs(self.config.scheduler.poll_seconds)) => {}}
                continue;
            };
            let local_stop = stop.child_token();
            let started = std::time::Instant::now();
            let execution = self.execute_job(&job, &local_stop).instrument(tracing::info_span!("job", job_id = job.row.id, set_id = ?job.row.beatmapset_id, kind = job.row.kind.as_str(), fencing = job.token.fencing));
            tokio::pin!(execution);
            let mut heartbeat = tokio::time::interval(StdDuration::from_secs(
                (self.config.scheduler.lease_seconds / 3).max(1),
            ));
            // biased: 任务已完成时优先结算, 避免停机与完成同时就绪时把已发布结果重新入队.
            let mut shutdown_interrupted = false;
            let result = loop {
                tokio::select! {
                    biased;
                    result = &mut execution => break result,
                    _ = stop.cancelled() => {local_stop.cancel(); shutdown_interrupted = true; break Err(JobsError::Cancelled);}
                    _ = heartbeat.tick() => {
                        match self.mirror.db.heartbeat_job(job.token,lease_duration).await? {
                            Heartbeat::Alive => {self.mirror.db.renew_blob_refs(job.token,lease_duration * 2).await?;}
                            _ => {local_stop.cancel(); break Err(JobsError::Cancelled);}
                        }
                    }
                }
            };
            if shutdown_interrupted {
                self.requeue_after_shutdown(&job).await;
                continue;
            }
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
                Err(JobsError::Cancelled) => {
                    // 停机时 execution 可能先于 select 返回 Cancelled, 不能据此永久取消.
                    if stop.is_cancelled() {
                        self.requeue_after_shutdown(&job).await;
                    } else {
                        self.finish_if_owned(job.token, JobFinish::Cancelled)
                            .await?;
                    }
                }
                Err(JobsError::Deferred) => {
                    let now = Utc::now();
                    let quota_ready = self.mirror.db.next_download_at().await?;
                    let run_after = match quota_ready {
                        Some(ready) => ready.max(now),
                        None => {
                            now + Duration::seconds(self.config.downloader.retry_seconds as i64)
                        }
                    };
                    let wait_reason = if quota_ready.is_some() {
                        "waiting for capacity"
                    } else {
                        "no enabled account with session"
                    };
                    // 首次等待让用户可见, 已处于同一等待原因时降为 debug 防止轮询刷屏.
                    let announce = job.row.error_summary.as_deref() != Some("waiting for capacity");
                    if announce {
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
                        .requeue_waiting_job(job.token, run_after, "waiting for capacity")
                        .await?;
                }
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
                    tracing::warn!(
                        job_id = job.row.id,
                        set_id = ?job.row.beatmapset_id,
                        attempt = job.row.attempts,
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        failure = job_failure_category(&error),
                        "job attempt failed"
                    );
                    let missing =
                        matches!(&error, JobsError::Api(rosu_v2::error::OsuError::NotFound));
                    let attempt_limit = if job.row.kind == JobKind::ResolveBeatmap
                        || matches!(&error, JobsError::QueryFailed)
                    {
                        self.config.osu_api.max_attempts
                    } else {
                        self.config.downloader.max_attempts
                    };
                    if (missing
                        || (job.row.kind == JobKind::CheckUpdate
                            && job.row.attempts >= attempt_limit as i32))
                        && let Some(set_id) = job.row.beatmapset_id
                    {
                        let set = self
                            .mirror
                            .db
                            .get_set(set_id)
                            .await?
                            .ok_or_else(|| JobsError::Invalid("set disappeared".into()))?;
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
                                    next_check_at: Some(
                                        Utc::now()
                                            + Duration::seconds(
                                                self.config.osu_api.not_found_seconds as i64,
                                            ),
                                    ),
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
                            self.finish_if_owned(job.token, JobFinish::Cancelled)
                                .await?;
                            continue;
                        }
                    }
                    if missing || job.row.attempts >= attempt_limit as i32 {
                        self.finish_if_owned(
                            job.token,
                            JobFinish::Failed {
                                error: if missing {
                                    "upstream item unavailable".into()
                                } else {
                                    "background operation failed".into()
                                },
                            },
                        )
                        .await?;
                    } else {
                        tracing::debug!(
                            retry_reason = "retrying background operation",
                            attempt = job.row.attempts,
                            "job attempt requeued"
                        );
                        self.mirror
                            .db
                            .requeue_job(
                                job.token,
                                Utc::now()
                                    + Duration::seconds(
                                        self.config
                                            .downloader
                                            .retry_seconds
                                            .saturating_mul(1u64 << job.row.attempts.clamp(0, 10))
                                            as i64,
                                    ),
                                "retrying background operation",
                            )
                            .await?;
                    }
                }
            }
        }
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
                    .requeue_waiting_job(job.token, Utc::now(), "interrupted by shutdown")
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
            let scanned = self
                .mirror
                .storage
                .reconcile(
                    &self.mirror.db,
                    Duration::seconds(self.config.cleanup.staging_seconds as i64),
                )
                .await?;
            let mut report = self
                .mirror
                .storage
                .collect(
                    &self.mirror.db,
                    Duration::seconds(self.config.cleanup.grace_seconds as i64),
                    self.config.cleanup.batch_size,
                )
                .await?;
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
            return Ok(summary);
        }
        let payload: JobPayload = serde_json::from_value(job.row.metadata.clone())?;
        if job.row.kind == JobKind::ResolveBeatmap {
            let value = self
                .query_value(job, ApiQueryKind::BeatmapResolve, "resolve", false, stop)
                .await?;
            let id = value["set_id"]
                .as_u64()
                .and_then(|id| u32::try_from(id).ok())
                .ok_or_else(|| JobsError::Invalid("invalid resolved set".into()))?;
            match self.mirror.request_set(id).await {
                Ok(_) | Err(MirrorError::Unavailable) => {}
                Err(error) => return Err(error.into()),
            }
            return Ok(value);
        }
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
        if job.row.kind == JobKind::PrepareSet {
            if set.ready {
                tracing::debug!(
                    job_id = job.row.id,
                    set_id = set.id,
                    generation = set.generation,
                    "set already ready before preparation"
                );
                return Ok(serde_json::json!({"ready":true,"generation":set.generation}));
            }
            if set.source == SetSource::Upload && !set.update_enabled {
                tracing::debug!(
                    job_id = job.row.id,
                    set_id = set.id,
                    "upload update disabled; official preparation skipped"
                );
                return Ok(serde_json::json!({"ready":false,"skipped":"upload update disabled"}));
            }
        }
        let suffix = format!("pre:{}", job.row.attempts);
        // 管理员豁免只作用于本次检查的首次尝试, 重试按普通后台请求计数.
        let admin_exempt =
            payload.admin && job.row.kind == JobKind::CheckUpdate && job.row.attempts <= 1;
        let upstream = self.query_set(job, &suffix, admin_exempt, stop).await?;
        if upstream.set_id != official_id {
            return Err(JobsError::Invalid("upstream returned different set".into()));
        }
        // 上传默认不进入更新池; 即使尚未 ready 也不能被官方包隐式覆盖.
        if job.row.kind == JobKind::CheckUpdate
            && set.source == SetSource::Upload
            && !set.update_enabled
        {
            self.persist_check(
                job,
                CheckOutcome {
                    set_id: set.id,
                    expected_generation: set.generation,
                    status: upstream.status.clone(),
                    last_updated: Some(upstream.last_updated),
                    next_check_at: upstream::next_check(
                        &upstream,
                        Utc::now(),
                        &self.config.scheduler,
                    ),
                    upstream_state: None,
                    metadata: None,
                },
            )
            .await?;
            return Ok(serde_json::json!({"changed":false,"skipped":"upload update disabled"}));
        }
        // force 跳过“上游内容未变化”的快速返回, 但仍走完整下载、导入和 CAS 发布;
        // 不在此处清空 ready 或删除旧索引.
        if job.row.kind == JobKind::CheckUpdate && set.ready && !payload.force {
            let old: Option<UpstreamSnapshot> = serde_json::from_value(set.metadata.clone()).ok();
            if old
                .as_ref()
                .is_some_and(|old| !upstream::content_changed(old, &upstream))
            {
                self.persist_check(
                    job,
                    CheckOutcome {
                        set_id: set.id,
                        expected_generation: set.generation,
                        status: upstream.status.clone(),
                        last_updated: Some(upstream.last_updated),
                        next_check_at: upstream::next_check(
                            &upstream,
                            Utc::now(),
                            &self.config.scheduler,
                        ),
                        upstream_state: None,
                        metadata: Some(serde_json::to_value(&upstream)?),
                    },
                )
                .await?;
                return Ok(serde_json::json!({"changed":false}));
            }
        }
        let retention = Duration::seconds(self.config.cleanup.staging_seconds as i64);
        let (package, source) = if let Some(relative) = payload.upload_path {
            (self.mirror.storage.path(&relative)?, SetSource::Upload)
        } else {
            (self.download(job, &set, stop).await?, SetSource::Official)
        };
        let imported = self
            .mirror
            .storage
            .import_package(&self.mirror.db, job.token, package, official_id, retention)
            .await?;
        let final_upstream = if source == SetSource::Official {
            let after = self
                .query_set(job, &format!("post:{}", job.row.attempts), false, stop)
                .await?;
            if upstream::content_changed(&upstream, &after) {
                return Err(JobsError::Invalid(
                    "upstream changed while downloading".into(),
                ));
            }
            upstream::validate_official(&imported, &after)?;
            after
        } else {
            upstream
        };
        let generation = self
            .mirror
            .publish(
                job.token,
                &set,
                &imported,
                &final_upstream,
                source,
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
            .is_some_and(|until| until > Utc::now())
        {
            return Err(JobsError::Deferred);
        }
        let _permit = tokio::select! {
            _ = stop.cancelled() => return Err(JobsError::Cancelled),
            permit = self.download_slots.acquire() => permit.map_err(|_| JobsError::Cancelled)?,
        };
        let Some(account) = self
            .mirror
            .db
            .acquire_download_slot(
                set.id,
                job.token,
                Duration::hours(24),
                Duration::seconds(self.config.downloader.timeout_seconds as i64 + 60),
            )
            .await?
        else {
            return Err(JobsError::Deferred);
        };
        let account_label = masked_account(account.account_id);
        let cookie = match OsuCookie::from_stored(account.session.expose()) {
            Ok(cookie) if cookie.has_session() => Arc::new(cookie),
            _ => {
                self.mirror
                    .db
                    .finish_download_event(account.event_id, DownloadState::NotSent, None)
                    .await?;
                self.invalidate_session(&account, &account_label, "session_unusable")
                    .await?;
                return Err(JobsError::Deferred);
            }
        };
        let downloader = match Downloader::with_cookie_store(
            DownloaderConfig {
                max_concurrent_files: 1,
                requests_per_file: self.config.downloader.requests_per_file,
                wait_timeout: None,
                download_timeout: Some(StdDuration::from_secs(
                    self.config.downloader.timeout_seconds,
                )),
            },
            cookie.clone(),
        ) {
            Ok(downloader) => downloader,
            Err(_) => {
                let _ = self
                    .mirror
                    .db
                    .finish_download_event(account.event_id, DownloadState::NotSent, None)
                    .await;
                return Err(JobsError::Invalid(
                    "downloader initialization failed".into(),
                ));
            }
        };
        let (record, path) = match self
            .mirror
            .storage
            .plan_file(
                &self.mirror.db,
                job.token,
                "package.osz",
                ManagedCategory::Download,
                Duration::seconds(self.config.cleanup.staging_seconds as i64),
            )
            .await
        {
            Ok(planned) => planned,
            Err(err) => {
                let _ = self
                    .mirror
                    .db
                    .finish_download_event(account.event_id, DownloadState::NotSent, None)
                    .await;
                return Err(err.into());
            }
        };
        let mut request = DownloadRequest::new(
            format!(
                "https://osu.ppy.sh/beatmapsets/{}/download",
                set.official_set_id
            ),
            path.clone(),
        );
        request.headers.insert(
            reqwest::header::REFERER,
            format!("https://osu.ppy.sh/beatmapsets/{}", set.official_set_id)
                .parse()
                .map_err(|_| JobsError::Invalid("invalid download referer".into()))?,
        );
        request.headers.insert(
            reqwest::header::CONTENT_TYPE,
            reqwest::header::HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        request.options.skip_range_probe = true;
        request.options.cancellation = stop.child_token();
        let cancellation = request.options.cancellation.clone();
        let progress = request.progress.clone();
        tracing::info!(
            account = %account_label,
            set_id = set.id,
            official_set_id = set.official_set_id,
            "official package download started"
        );
        let transfer = downloader.download(request);
        tokio::pin!(transfer);
        let mut interval = tokio::time::interval(StdDuration::from_millis(100));
        let mut oversized = false;
        let result = loop {
            tokio::select! {
                result = &mut transfer => break result,
                _ = interval.tick() => {
                    if progress.total().is_some_and(|size| size > self.config.storage.max_package_bytes) || progress.downloaded() > self.config.storage.max_package_bytes {
                        oversized = true; cancellation.cancel();
                    }
                }
            }
        };
        match result {
            Ok(result) if !oversized && result.bytes <= self.config.storage.max_package_bytes => {
                if result
                    .response
                    .headers
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.to_ascii_lowercase().contains("text/html"))
                {
                    self.mirror
                        .db
                        .finish_download_event(
                            account.event_id,
                            DownloadState::Failed,
                            Some(result.bytes as i64),
                        )
                        .await?;
                    self.mirror
                        .db
                        .mark_managed_error(record, "download returned login page")
                        .await?;
                    self.invalidate_session(&account, &account_label, "login_page")
                        .await?;
                    return Err(JobsError::Invalid("download returned login page".into()));
                }
                self.refresh_session(&account, &cookie, &account_label)
                    .await;
                self.mirror
                    .db
                    .finish_download_event(
                        account.event_id,
                        DownloadState::Succeeded,
                        Some(result.bytes as i64),
                    )
                    .await?;
                self.mirror
                    .db
                    .mark_managed_present(record, result.bytes as i64)
                    .await?;
                if account.is_probe {
                    self.mirror
                        .db
                        .complete_download_probe(account.event_id)
                        .await?;
                }
                tracing::info!(
                    account = %account_label,
                    set_id = set.id,
                    bytes = result.bytes,
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "official package downloaded"
                );
                Ok(path)
            }
            Err(failure) if !oversized => {
                self.mirror
                    .db
                    .finish_download_event(account.event_id, DownloadState::Failed, None)
                    .await?;
                self.mirror
                    .db
                    .mark_managed_error(record, "official package download failed")
                    .await?;
                self.handle_download_failure(&account, &account_label, &failure)
                    .await?;
                if matches!(&failure.reason, DownloadError::Cancelled) {
                    return Err(JobsError::Cancelled);
                }
                Err(failure.into())
            }
            _ => {
                self.mirror
                    .db
                    .finish_download_event(account.event_id, DownloadState::Failed, None)
                    .await?;
                self.mirror
                    .db
                    .mark_managed_error(record, "package size exceeds limit")
                    .await?;
                tracing::warn!(
                    account = %account_label,
                    set_id = set.id,
                    failure = "package_too_large",
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "official package rejected by size limit"
                );
                Err(JobsError::Invalid("package size exceeds limit".into()))
            }
        }
    }

    /// 失效凭据先用下载开始时的 session 序号 CAS 停用; 序号已变说明管理员已替换, 不再停用.
    async fn invalidate_session(
        &self,
        account: &AccountSlot,
        account_label: &str,
        failure: &'static str,
    ) -> Result<(), JobsError> {
        let disabled = self
            .mirror
            .db
            .invalidate_account_session(account.account_id, account.session_rev)
            .await?;
        if disabled {
            tracing::warn!(
                account = %account_label,
                failure,
                "download account session invalidated"
            );
        } else {
            tracing::debug!(
                account = %account_label,
                failure,
                "download account session already replaced"
            );
        }
        Ok(())
    }

    /// 成功下载后才回写响应 Cookie, 避免失效停用后又被旧 CAS 覆盖.
    async fn refresh_session(
        &self,
        account: &AccountSlot,
        cookie: &OsuCookie,
        account_label: &str,
    ) {
        let session = match cookie.to_bytea() {
            Ok(session) => session,
            Err(_) => {
                tracing::warn!(
                    account = %account_label,
                    failure = "session_serialize",
                    "download session refresh skipped"
                );
                return;
            }
        };
        match self
            .mirror
            .db
            .refresh_session_from_response(account.account_id, account.session_rev, &session)
            .await
        {
            Ok(true) => {}
            Ok(false) => tracing::debug!(
                account = %account_label,
                "download session refresh superseded by administrator update"
            ),
            Err(error) => tracing::warn!(
                account = %account_label,
                failure = db_failure_category(&error),
                "download session refresh failed"
            ),
        }
    }

    async fn handle_download_failure(
        &self,
        account: &AccountSlot,
        account_label: &str,
        failure: &DownloadFailure,
    ) -> Result<(), JobsError> {
        let status = failure
            .response
            .as_ref()
            .map(|response| response.status.as_u16());
        if matches!(status, Some(401 | 403)) {
            self.invalidate_session(account, account_label, "download_auth")
                .await?;
        }
        if matches!(status, Some(429 | 503)) {
            let now = Utc::now();
            let configured =
                now + Duration::seconds(self.config.downloader.account_cooldown_seconds as i64);
            let retry_after = failure
                .response
                .as_ref()
                .and_then(|response| response.headers.get(reqwest::header::RETRY_AFTER))
                .and_then(|value| value.to_str().ok())
                .and_then(parse_retry_after);
            let until = retry_after.map_or(configured, |time| time.max(configured));
            self.mirror
                .db
                .set_account_cooldown(account.account_id, Some(until), "upstream download limited")
                .await?;
            self.mirror
                .db
                .note_download_limit(
                    account.event_id,
                    Duration::minutes(5),
                    StdDuration::from_secs(self.config.downloader.shared_cooldown_seconds),
                    retry_after,
                )
                .await?;
            tracing::warn!(
                account = %account_label,
                status = status.unwrap_or_default(),
                cooldown_until = %until,
                failure = "download_limited",
                "download limited by upstream; account cooled down"
            );
        }
        tracing::warn!(
            account = %account_label,
            status = ?status,
            failure = download_failure_category(failure),
            "official download attempt failed"
        );
        Ok(())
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
        JobsError::Storage(_) => "storage",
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

fn db_failure_category(error: &DbError) -> &'static str {
    match error {
        DbError::LeaseLost { .. } => "lease_lost",
        DbError::SetDisabled(_) => "set_disabled",
        DbError::PublishConflict { .. } => "publish_conflict",
        DbError::QueueFull => "queue_full",
        DbError::DedupConflict(_) => "dedup_conflict",
        DbError::SetNotFound(_) => "set_not_found",
        DbError::AccountNotFound(_) => "account_not_found",
        _ => "database",
    }
}

fn download_failure_category(failure: &DownloadFailure) -> &'static str {
    if let Some(status) = failure
        .response
        .as_ref()
        .map(|response| response.status.as_u16())
    {
        return match status {
            401 | 403 => "download_auth",
            404 => "download_not_found",
            429 | 503 => "download_limited",
            _ => "download_http_status",
        };
    }
    match &failure.reason {
        DownloadError::Cancelled => "download_cancelled",
        DownloadError::WaitTimeout | DownloadError::DownloadTimeout => "download_timeout",
        DownloadError::Http(_) => "download_http",
        DownloadError::Io(_) => "download_io",
        DownloadError::InvalidConfig(_) => "download_configuration",
        DownloadError::DestinationExists(_)
        | DownloadError::ResumeMismatch
        | DownloadError::ResumeUnsupported
        | DownloadError::ResourceChanged
        | DownloadError::InvalidResponse(_) => "download_invalid_response",
    }
}

fn parse_retry_after(value: &str) -> Option<DateTime<Utc>> {
    let now = Utc::now();
    value
        .parse::<i64>()
        .ok()
        .filter(|seconds| *seconds >= 0)
        .and_then(Duration::try_seconds)
        .and_then(|duration| now.checked_add_signed(duration))
        .or_else(|| {
            DateTime::parse_from_rfc2822(value)
                .ok()
                .map(|time| time.with_timezone(&Utc))
        })
}

/// 日志账号标识仅保留末两位, 不输出完整账号 id 或 session.
fn masked_account(account_id: i64) -> String {
    format!("account:**{}", account_id.rem_euclid(100))
}

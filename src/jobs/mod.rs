mod actions;
mod api;
pub mod error;
pub mod model;
mod official_accounts;
mod worker;

use std::sync::{Arc, OnceLock};

use time::{Duration, OffsetDateTime};
use tokio_util::sync::CancellationToken;

use crate::{
    config::Config,
    db::*,
    http_client::{DownloaderConfig, HttpTransport, OfficialTransportCache},
    mirror::Mirror,
    osu_api::OsuApi,
};
use error::JobsError;

pub struct Jobs {
    pub mirror: Mirror,
    pub config: &'static Config,
    pub api: Arc<OsuApi>,
    download_slots: Arc<tokio::sync::Semaphore>,
    official_transports: Arc<OfficialTransportCache>,
    shared_transport: OnceLock<HttpTransport>,
}

impl Jobs {
    pub fn new(mirror: Mirror, config: &'static Config, api: OsuApi) -> Self {
        Self {
            download_slots: Arc::new(tokio::sync::Semaphore::new(config.downloader.concurrency)),
            official_transports: Arc::new(OfficialTransportCache::new()),
            shared_transport: OnceLock::new(),
            mirror,
            config,
            api: Arc::new(api),
        }
    }

    pub(super) fn shared_transport(&self) -> Result<HttpTransport, JobsError> {
        if let Some(transport) = self.shared_transport.get() {
            return Ok(transport.clone());
        }
        let transport = HttpTransport::new(DownloaderConfig::default())
            .map_err(|_| JobsError::Invalid("downloader initialization failed".into()))?;
        let _ = self.shared_transport.set(transport.clone());
        Ok(self.shared_transport.get().cloned().unwrap_or(transport))
    }

    pub async fn run(self: Arc<Self>, shutdown: CancellationToken) -> Result<(), JobsError> {
        self.mirror.db.settle_startup_reservations().await?;
        self.mirror.db.expire_jobs().await?;
        if self.config.cleanup.reconcile_on_startup {
            match self
                .mirror
                .storage
                .reconcile(
                    &self.mirror.db,
                    Duration::seconds(self.config.cleanup.staging_seconds as i64),
                    &shutdown,
                )
                .await
            {
                Ok(_) => {}
                Err(crate::storage::error::StorageError::Cancelled) => return Ok(()),
                Err(err) => return Err(err.into()),
            }
        }
        let mut tasks = tokio::task::JoinSet::new();
        for index in 0..self.config.downloader.concurrency {
            let jobs = self.clone();
            let stop = shutdown.child_token();
            tasks.spawn(async move {
                jobs.worker_loop(format!("worker-{index}"), stop, worker::WorkerMode::General)
                    .await
            });
        }
        let import_workers = self.config.downloader.concurrency.clamp(2, 4);
        for index in 0..import_workers {
            let jobs = self.clone();
            let stop = shutdown.child_token();
            tasks.spawn(async move {
                jobs.worker_loop(
                    format!("import-worker-{index}"),
                    stop,
                    worker::WorkerMode::Import,
                )
                .await
            });
        }
        let jobs = self.clone();
        let stop = shutdown.child_token();
        tasks.spawn(async move {
            jobs.worker_loop("admin-worker".into(), stop, worker::WorkerMode::Admin)
                .await
        });
        for _ in 0..self.config.osu_api.concurrency {
            let jobs = self.clone();
            let stop = shutdown.child_token();
            tasks.spawn(async move { jobs.api_loop(stop).await });
        }
        let jobs = self.clone();
        let stop = shutdown.child_token();
        tasks.spawn(async move { jobs.scheduler_loop(stop).await });
        let mut failure = None;
        while let Some(result) = tasks.join_next().await {
            match result {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    failure = Some(error);
                    shutdown.cancel();
                }
                Err(_) => {
                    failure = Some(JobsError::Invalid("worker task terminated".into()));
                    shutdown.cancel();
                }
            }
        }
        if let Some(error) = failure {
            Err(error)
        } else {
            Ok(())
        }
    }

    async fn scheduler_loop(&self, stop: CancellationToken) -> Result<(), JobsError> {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(
            self.config.scheduler.poll_seconds,
        ));
        let mut next_cleanup = OffsetDateTime::now_utc();
        loop {
            tokio::select! { _ = stop.cancelled() => return Ok(()), _ = interval.tick() => {} }
            self.mirror.db.expire_jobs().await?;
            self.mirror.db.wake_due_workers().await?;
            self.mirror
                .db
                .enqueue_due_check_jobs(OffsetDateTime::now_utc(), 100)
                .await?;
            if OffsetDateTime::now_utc() >= next_cleanup {
                self.mirror
                    .db
                    .enqueue_job(&JobSpec::new(JobKind::Cleanup, "cleanup", None))
                    .await?;
                next_cleanup = OffsetDateTime::now_utc()
                    + Duration::seconds(self.config.cleanup.interval_seconds as i64);
            }
        }
    }

    pub async fn check_now(&self, official_id: u32) -> Result<EnqueueOutcome, JobsError> {
        let set = self
            .mirror
            .db
            .get_set_by_official(official_id as i64)
            .await?
            .ok_or_else(|| JobsError::Invalid("set not collected".into()))?;
        if set.is_disabled() {
            return Err(JobsError::Invalid("set disabled".into()));
        }
        let mut spec = JobSpec::new(
            JobKind::CheckUpdate,
            format!("check:{official_id}"),
            Some(set.id),
        );
        spec.priority = 100;
        spec.metadata = serde_json::json!({"official_set_id":official_id,"admin":true});
        Ok(self.mirror.db.enqueue_job(&spec).await?)
    }

    pub async fn submit_upload(
        &self,
        official_id: u32,
        managed_path: &str,
    ) -> Result<EnqueueOutcome, JobsError> {
        let path = self.mirror.storage.path(managed_path)?;
        self.mirror.storage.ensure_safe(&path).await?;
        let file = self
            .mirror
            .db
            .get_managed_by_path(managed_path)
            .await?
            .ok_or_else(|| JobsError::Invalid("upload is not registered".into()))?;
        if file.status != ManagedStatus::Present {
            return Err(JobsError::Invalid("upload not ready".into()));
        }
        let mut spec = JobSpec::new(JobKind::Import, format!("upload:{official_id}"), None);
        spec.metadata = serde_json::json!({"official_set_id":official_id,"upload_path":managed_path,"admin":false});
        let (set, outcome) = self
            .mirror
            .db
            .prepare_upload(official_id as i64, &spec, file.id)
            .await?;
        if set.is_disabled() {
            return Err(JobsError::Invalid("set disabled".into()));
        }
        if outcome.reused {
            return Err(JobsError::UploadConflict(official_id));
        }
        Ok(outcome)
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

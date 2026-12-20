mod accounts;
mod blobs;
mod error;
mod files;
mod index;
mod jobs;
mod model;

pub use error::DbError;
pub use model::*;

use std::{sync::Arc, time::Duration};
use tokio::sync::Notify;

use sqlx::postgres::PgPoolOptions;

#[derive(Default)]
pub(crate) struct JobSignals {
    pub general: Notify,
    pub import: Notify,
    pub admin: Notify,
}

impl JobSignals {
    pub(crate) fn wake(&self, kind: JobKind, priority: i16) {
        match kind {
            JobKind::Import => self.import.notify_one(),
            JobKind::Read => {}
            JobKind::CheckUpdate if priority >= 100 => {
                self.admin.notify_one();
                self.general.notify_one();
            }
            _ => self.general.notify_one(),
        }
    }

    fn enqueued(&self, spec: &JobSpec, reused: bool) {
        if (reused && spec.priority >= 100)
            || (!reused && spec.run_after <= time::OffsetDateTime::now_utc())
        {
            self.wake(spec.kind, spec.priority);
        }
    }
}

#[derive(Clone)]
pub struct Db {
    pub(crate) signals: Arc<JobSignals>,
    pub(crate) pool: sqlx::PgPool,
}

impl Db {
    pub async fn connect(
        url: &str,
        max_connections: u32,
        acquire_timeout: Duration,
    ) -> Result<Self, DbError> {
        let pool = PgPoolOptions::new()
            .max_connections(max_connections)
            .acquire_timeout(acquire_timeout)
            .connect(url)
            .await?;
        Ok(Self {
            pool,
            signals: Arc::default(),
        })
    }
}

/// 任务写操作前锁定任务行并核验 fencing 与租约有效期.
pub(crate) async fn assert_lease<'e, E>(executor: E, token: LeaseToken) -> Result<(), DbError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let fencing = sqlx::query_scalar::<_, i64>(
        "SELECT fencing FROM jobs
         WHERE id = $1 AND fencing = $2 AND state = 'running'
           AND lease_expires_at > now() AND NOT cancel_requested
         FOR UPDATE",
    )
    .bind(token.job_id)
    .bind(token.fencing)
    .fetch_optional(executor)
    .await?;

    match fencing {
        Some(_) => Ok(()),
        None => Err(DbError::LeaseLost {
            job_id: token.job_id,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;

    #[test]
    fn job_signals_route_to_eligible_workers() {
        let signals = JobSignals::default();
        let mut spec = JobSpec::new(JobKind::CheckUpdate, "check", None);
        signals.enqueued(&spec, true);
        assert!(signals.general.notified().now_or_never().is_none());
        signals.enqueued(&spec, false);
        assert!(signals.general.notified().now_or_never().is_some());
        assert!(signals.admin.notified().now_or_never().is_none());
        spec.priority = 100;
        signals.enqueued(&spec, true);
        assert!(signals.admin.notified().now_or_never().is_some());
        assert!(signals.general.notified().now_or_never().is_some());
        assert!(signals.import.notified().now_or_never().is_none());
    }

    #[tokio::test]
    #[ignore = "requires TEST_DATABASE_URL pointing to PostgreSQL"]
    async fn queued_jobs_wake_after_commit_and_when_due() -> anyhow::Result<()> {
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .after_connect(|conn, _| {
                Box::pin(async move {
                    use sqlx::Executor;
                    conn.execute(concat!(
                        "SET search_path TO pg_temp; ",
                        include_str!("../../db/schema.sql")
                    ))
                    .await?;
                    Ok(())
                })
            })
            .connect(&std::env::var("TEST_DATABASE_URL")?)
            .await?;
        let db = Db {
            pool,
            signals: Arc::default(),
        };
        let worker = db.clone();
        let spec = JobSpec::new(JobKind::PrepareSet, "prepare", None);
        let (set, _) = db.prepare_set_stub_bounded(42, &spec, 10).await?;
        assert!(worker.signals.general.notified().now_or_never().is_some());
        let mut import = JobSpec::new(JobKind::Import, "import", Some(set.id));
        import.run_after += time::Duration::hours(1);
        let queued = db.enqueue_job(&import).await?;
        db.wake_due_workers().await?;
        assert!(worker.signals.import.notified().now_or_never().is_none());
        sqlx::query("UPDATE jobs SET run_after = now() WHERE id = $1")
            .bind(queued.job_id)
            .execute(&db.pool)
            .await?;
        db.wake_due_workers().await?;
        assert!(worker.signals.import.notified().now_or_never().is_some());
        let lease = time::Duration::seconds(60);
        assert!(
            worker
                .claim_next_job(&[JobKind::Import], "import", lease)
                .await?
                .is_some()
        );
        assert!(
            worker
                .claim_next_job(&[JobKind::PrepareSet], "general", lease)
                .await?
                .is_none()
        );
        let cleanup = JobSpec::new(JobKind::Cleanup, "cleanup", None);
        db.enqueue_job(&cleanup).await?;
        let claimed = worker
            .claim_next_job(&[JobKind::PrepareSet, JobKind::Cleanup], "general", lease)
            .await?
            .unwrap();
        assert_eq!(claimed.row.kind, JobKind::Cleanup);
        assert_eq!(claimed.row.attempts, 1);
        assert_eq!(claimed.token.fencing, 1);
        Ok(())
    }
}

mod accounts;
mod blobs;
mod error;
mod files;
mod index;
mod jobs;
mod model;

pub use error::DbError;
pub use model::*;

use std::time::Duration;

use sqlx::postgres::PgPoolOptions;

#[derive(Clone)]
pub struct Db {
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
        Ok(Self { pool })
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

use serde_json::Value as JsonValue;
use sqlx::PgPool;
use time::OffsetDateTime;

use crate::{
    db::{JobKind, ManagedFileRow as DbManagedFileRow},
    entity::history::{AdminEventRow, CleanupHistoryRow, JobHistoryRow, ManagedFileRow},
};

const ADMIN_EVENTS_SQL: &str = r#"
SELECT e.id, e.action, e.object_type, e.object_id, e.result, e.detail, e.at
FROM admin_events e
WHERE ($1::bigint IS NULL OR e.id < $1)
  AND ($2::text IS NULL OR e.action = $2)
  AND ($3::text IS NULL OR e.object_type = $3)
  AND ($4::bigint IS NULL OR e.object_id = $4)
  AND ($5::text IS NULL OR e.result = $5)
  AND ($6::timestamptz IS NULL OR e.at >= $6)
  AND ($7::timestamptz IS NULL OR e.at < $7)
  AND ($8::bigint IS NULL OR (
        e.object_type = 'beatmapset'
        AND (
            ((e.action = 'upload' OR e.result = 'failed') AND e.object_id = $8)
            OR (e.action <> 'upload' AND e.result <> 'failed'
                AND e.object_id = (
                    SELECT b.id FROM beatmapsets b WHERE b.official_set_id = $8
                ))
        )
      ))
ORDER BY e.id DESC
LIMIT $9
"#;

const ADMIN_EVENT_DETAIL_SQL: &str = r#"
SELECT id, action, object_type, object_id, result, detail, at
FROM admin_events
WHERE id = $1
"#;

const JOBS_SELECT: &str = r#"
SELECT j.id, j.kind::text AS kind, j.dedup_key, j.beatmapset_id, b.official_set_id,
       j.state::text AS state, j.priority, j.run_after, j.attempts, j.lease_owner,
       j.lease_expires_at, j.fencing, j.cancel_requested, j.error_summary,
       NULL::jsonb AS metadata, j.created_at, j.started_at, j.finished_at
"#;

const JOBS_FILTER: &str = r#"
FROM jobs j
LEFT JOIN beatmapsets b ON b.id = j.beatmapset_id
WHERE ($1::bigint IS NULL OR j.id < $1)
  AND ($2::text IS NULL OR j.kind = $2)
  AND ($3::text IS NULL OR j.state = $3)
  AND ($4::bigint IS NULL OR b.official_set_id = $4)
  AND ($5::timestamptz IS NULL OR j.created_at >= $5)
  AND ($6::timestamptz IS NULL OR j.created_at < $6)
"#;

const JOB_DETAIL_SQL: &str = r#"
SELECT j.id, j.kind::text AS kind, j.dedup_key, j.beatmapset_id, b.official_set_id,
       j.state::text AS state, j.priority, j.run_after, j.attempts, j.lease_owner,
       j.lease_expires_at, j.fencing, j.cancel_requested, j.error_summary, j.metadata,
       j.created_at, j.started_at, j.finished_at
FROM jobs j
LEFT JOIN beatmapsets b ON b.id = j.beatmapset_id
WHERE j.id = $1
"#;

const JOB_FILES_SQL: &str = r#"
SELECT id, rel_path, category::text AS category, owner_job_id, status::text AS status,
       size, created_at, expires_at, deleted_at, last_error
FROM managed_files
WHERE owner_job_id = $1
  AND ($2::bigint IS NULL OR id < $2)
  AND ($3::text IS NULL OR category = $3)
  AND ($4::text IS NULL OR status = $4)
ORDER BY id DESC
LIMIT $5
"#;

const JOB_FILES_RECENT_SQL: &str = r#"
SELECT id, rel_path, category::text AS category, owner_job_id,
       status::text AS status, size, created_at, expires_at, deleted_at, last_error
FROM managed_files
WHERE owner_job_id = $1
ORDER BY id DESC
LIMIT $2
"#;

const CLEANUP_HISTORY_SQL: &str = r#"
SELECT j.id, j.state::text AS state, j.error_summary, j.created_at, j.started_at,
       j.finished_at, j.metadata -> 'cleanup_report' AS report
FROM jobs j
WHERE j.kind = 'cleanup'
  AND ($1::bigint IS NULL OR j.id < $1)
  AND ($2::text IS NULL OR j.state = $2)
  AND ($3::timestamptz IS NULL OR j.created_at >= $3)
  AND ($4::timestamptz IS NULL OR j.created_at < $4)
ORDER BY j.id DESC
LIMIT $5
"#;

pub struct AdminEventFilter<'a> {
    pub cursor: Option<i64>,
    pub action: Option<&'a str>,
    pub object_type: Option<&'a str>,
    pub object_id: Option<i64>,
    pub result: Option<&'a str>,
    pub from: Option<OffsetDateTime>,
    pub to: Option<OffsetDateTime>,
    pub set_id: Option<i64>,
}

pub struct JobHistoryFilter<'a> {
    pub cursor: Option<i64>,
    pub kind: Option<&'a str>,
    pub state: Option<&'a str>,
    pub set_id: Option<i64>,
    pub from: Option<OffsetDateTime>,
    pub to: Option<OffsetDateTime>,
}

pub struct JobFileFilter<'a> {
    pub cursor: Option<i64>,
    pub category: Option<&'a str>,
    pub status: Option<&'a str>,
}

pub struct CleanupHistoryFilter<'a> {
    pub cursor: Option<i64>,
    pub state: Option<&'a str>,
    pub from: Option<OffsetDateTime>,
    pub to: Option<OffsetDateTime>,
}

pub struct JobBatchFilter<'a> {
    pub cursor: Option<i64>,
    pub kind: Option<&'a str>,
    pub state: &'a str,
    pub set_id: Option<i64>,
    pub from: Option<OffsetDateTime>,
    pub to: Option<OffsetDateTime>,
    pub as_of: OffsetDateTime,
}

pub struct RetryJobTxParams<'a> {
    pub source_job_id: i64,
    pub kind: JobKind,
    pub dedup_key: &'a str,
    pub beatmapset_id: Option<i64>,
    pub priority: i16,
    pub retry_metadata: &'a JsonValue,
    pub upload_path: Option<&'a str>,
    pub upload_expires_at: Option<OffsetDateTime>,
    pub batch: bool,
}

pub enum RetryJobTxOutcome {
    Enqueued { new_job_id: i64 },
    NotFound,
    InvalidState,
    Superseded,
    UploadMissing,
    ActiveConflict,
}

pub async fn list_admin_events(
    pool: &PgPool,
    filter: &AdminEventFilter<'_>,
    fetch_limit: i64,
) -> sqlx::Result<Vec<AdminEventRow>> {
    sqlx::query_as::<_, AdminEventRow>(ADMIN_EVENTS_SQL)
        .bind(filter.cursor)
        .bind(filter.action)
        .bind(filter.object_type)
        .bind(filter.object_id)
        .bind(filter.result)
        .bind(filter.from)
        .bind(filter.to)
        .bind(filter.set_id)
        .bind(fetch_limit)
        .fetch_all(pool)
        .await
}

pub async fn find_admin_event(pool: &PgPool, id: i64) -> sqlx::Result<Option<AdminEventRow>> {
    sqlx::query_as::<_, AdminEventRow>(ADMIN_EVENT_DETAIL_SQL)
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn list_jobs(
    pool: &PgPool,
    filter: &JobHistoryFilter<'_>,
    fetch_limit: i64,
) -> sqlx::Result<Vec<JobHistoryRow>> {
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!("{JOBS_SELECT} {JOBS_FILTER} ORDER BY j.id DESC LIMIT $7")
    });
    sqlx::query_as::<_, JobHistoryRow>(sqlx::AssertSqlSafe(SQL.as_str()))
        .bind(filter.cursor)
        .bind(filter.kind)
        .bind(filter.state)
        .bind(filter.set_id)
        .bind(filter.from)
        .bind(filter.to)
        .bind(fetch_limit)
        .fetch_all(pool)
        .await
}

pub async fn find_job_detail(pool: &PgPool, id: i64) -> sqlx::Result<Option<JobHistoryRow>> {
    sqlx::query_as::<_, JobHistoryRow>(JOB_DETAIL_SQL)
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn list_job_files_recent(
    pool: &PgPool,
    job_id: i64,
    limit: i64,
) -> sqlx::Result<Vec<ManagedFileRow>> {
    sqlx::query_as::<_, ManagedFileRow>(JOB_FILES_RECENT_SQL)
        .bind(job_id)
        .bind(limit)
        .fetch_all(pool)
        .await
}

pub async fn job_exists(pool: &PgPool, id: i64) -> sqlx::Result<bool> {
    sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM jobs WHERE id = $1)")
        .bind(id)
        .fetch_one(pool)
        .await
}

pub async fn list_job_files(
    pool: &PgPool,
    job_id: i64,
    filter: &JobFileFilter<'_>,
    fetch_limit: i64,
) -> sqlx::Result<Vec<ManagedFileRow>> {
    sqlx::query_as::<_, ManagedFileRow>(JOB_FILES_SQL)
        .bind(job_id)
        .bind(filter.cursor)
        .bind(filter.category)
        .bind(filter.status)
        .bind(fetch_limit)
        .fetch_all(pool)
        .await
}

pub async fn retry_job_tx(
    pool: &PgPool,
    params: &RetryJobTxParams<'_>,
) -> sqlx::Result<RetryJobTxOutcome> {
    let mut tx = pool.begin().await?;
    let locked = sqlx::query_scalar::<_, String>("SELECT state FROM jobs WHERE id = $1 FOR UPDATE")
        .bind(params.source_job_id)
        .fetch_optional(&mut *tx)
        .await?;
    match locked.as_deref() {
        Some("failed") => {}
        Some("cancelled") if !params.batch => {}
        Some(_) => {
            tx.rollback().await?;
            return Ok(RetryJobTxOutcome::InvalidState);
        }
        None => {
            tx.rollback().await?;
            return Ok(RetryJobTxOutcome::NotFound);
        }
    }

    if params.batch
        && let Some(set_id) = params.beatmapset_id
    {
        let superseded = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM jobs WHERE beatmapset_id = $1 AND id > $2 AND dedup_key = $3)",
        )
        .bind(set_id)
        .bind(params.source_job_id)
        .bind(params.dedup_key)
        .fetch_one(&mut *tx)
        .await?;
        if superseded {
            tx.rollback().await?;
            return Ok(RetryJobTxOutcome::Superseded);
        }
    }

    let upload_file_id = if let Some(path) = params.upload_path {
        let file_id = sqlx::query_scalar::<_, i64>(
            "SELECT id FROM managed_files
             WHERE rel_path = $1 AND owner_job_id = $2 AND status = 'present' AND category = 'staging'
             ORDER BY id DESC
             LIMIT 1
             FOR UPDATE",
        )
        .bind(path)
        .bind(params.source_job_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(file_id) = file_id else {
            tx.rollback().await?;
            return Ok(RetryJobTxOutcome::UploadMissing);
        };
        Some(file_id)
    } else {
        None
    };

    let inserted = sqlx::query_as::<_, (i64,)>(
        "INSERT INTO jobs (kind, dedup_key, beatmapset_id, priority, metadata, run_after)
         VALUES ($1, $2, $3, GREATEST($4, 100::smallint), $5, now())
         ON CONFLICT (dedup_key) WHERE state IN ('queued', 'running') DO NOTHING
         RETURNING id",
    )
    .bind(params.kind)
    .bind(params.dedup_key)
    .bind(params.beatmapset_id)
    .bind(params.priority)
    .bind(params.retry_metadata)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((new_job_id,)) = inserted else {
        tx.rollback().await?;
        return Ok(RetryJobTxOutcome::ActiveConflict);
    };

    if let Some(file_id) = upload_file_id {
        let updated = sqlx::query(
            "UPDATE managed_files
             SET owner_job_id = $1, expires_at = $2
             WHERE id = $3 AND owner_job_id = $4 AND status = 'present'",
        )
        .bind(new_job_id)
        .bind(params.upload_expires_at)
        .bind(file_id)
        .bind(params.source_job_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if updated != 1 {
            tx.rollback().await?;
            return Ok(RetryJobTxOutcome::UploadMissing);
        }
    }

    // 解除旧任务的外键引用后删除原任务, 与新建任务在同一事务内原子提交.
    sqlx::query("UPDATE api_queries SET job_id = NULL WHERE job_id = $1")
        .bind(params.source_job_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE managed_files SET owner_job_id = NULL, expires_at = now()
         WHERE owner_job_id = $1",
    )
    .bind(params.source_job_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM job_blob_refs WHERE job_id = $1")
        .bind(params.source_job_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM jobs WHERE id = $1")
        .bind(params.source_job_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(RetryJobTxOutcome::Enqueued { new_job_id })
}

pub async fn count_batch_jobs(pool: &PgPool, filter: &JobBatchFilter<'_>) -> sqlx::Result<i64> {
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!("SELECT COUNT(*) {JOBS_FILTER} AND j.finished_at <= $7")
    });
    sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(SQL.as_str()))
        .bind(filter.cursor)
        .bind(filter.kind)
        .bind(filter.state)
        .bind(filter.set_id)
        .bind(filter.from)
        .bind(filter.to)
        .bind(filter.as_of)
        .fetch_one(pool)
        .await
}

pub async fn list_batch_job_ids(
    pool: &PgPool,
    filter: &JobBatchFilter<'_>,
    limit: i64,
) -> sqlx::Result<Vec<i64>> {
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!("SELECT j.id {JOBS_FILTER} AND j.finished_at <= $7 ORDER BY j.id DESC LIMIT $8")
    });
    sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(SQL.as_str()))
        .bind(filter.cursor)
        .bind(filter.kind)
        .bind(filter.state)
        .bind(filter.set_id)
        .bind(filter.from)
        .bind(filter.to)
        .bind(filter.as_of)
        .bind(limit)
        .fetch_all(pool)
        .await
}

pub async fn claim_failed_job_staging_files(
    pool: &PgPool,
    job_id: i64,
) -> sqlx::Result<Vec<DbManagedFileRow>> {
    let mut tx = pool.begin().await?;
    // 与重试按相同顺序锁定任务和文件. 提交后 deleting 文件不能再被转交给重试任务.
    let failed = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM jobs WHERE id = $1 AND state = 'failed' FOR UPDATE",
    )
    .bind(job_id)
    .fetch_optional(&mut *tx)
    .await?;
    if failed.is_none() {
        return Ok(Vec::new());
    }
    let claimed = sqlx::query_as::<_, DbManagedFileRow>(
        "UPDATE managed_files f
         SET status = 'deleting', expires_at = now() + interval '5 minutes'
         WHERE f.owner_job_id = $1 AND f.rel_path LIKE 'staging/%'
           AND f.status IN ('planned', 'present', 'error')
           AND NOT EXISTS (
               SELECT 1 FROM managed_files other
               WHERE other.rel_path = f.rel_path AND other.id <> f.id
                 AND other.status IN ('planned', 'present', 'deleting'))
         RETURNING f.*",
    )
    .bind(job_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(claimed)
}

pub async fn list_cleanup_history(
    pool: &PgPool,
    filter: &CleanupHistoryFilter<'_>,
    fetch_limit: i64,
) -> sqlx::Result<Vec<CleanupHistoryRow>> {
    sqlx::query_as::<_, CleanupHistoryRow>(CLEANUP_HISTORY_SQL)
        .bind(filter.cursor)
        .bind(filter.state)
        .bind(filter.from)
        .bind(filter.to)
        .bind(fetch_limit)
        .fetch_all(pool)
        .await
}

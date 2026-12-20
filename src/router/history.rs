use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use time::{Duration, OffsetDateTime};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};

use super::{
    AppState,
    error::WebError,
    model::{CleanupReport, ErrorBody, MissingReason, job_state_str},
};
use crate::db::{JobKind, JobState};

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 200;
const DETAIL_FILES_LIMIT: i64 = 100;

const JOB_KINDS: &[&str] = &[
    "prepare_set",
    "check_update",
    "import",
    "cleanup",
    "resolve_beatmap",
    "read",
];
const JOB_STATES: &[&str] = &["queued", "running", "succeeded", "failed", "cancelled"];
const FILE_CATEGORIES: &[&str] = &["staging", "download", "extract", "orphan", "other"];
const FILE_STATUSES: &[&str] = &["planned", "present", "deleting", "deleted", "error"];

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

#[derive(Debug, sqlx::FromRow)]
struct AdminEventRow {
    id: i64,
    action: String,
    object_type: String,
    object_id: Option<i64>,
    result: String,
    detail: Option<String>,
    at: OffsetDateTime,
}

#[derive(Debug, sqlx::FromRow)]
struct JobHistoryRow {
    id: i64,
    kind: String,
    dedup_key: String,
    beatmapset_id: Option<i64>,
    official_set_id: Option<i64>,
    state: String,
    priority: i16,
    run_after: OffsetDateTime,
    attempts: i32,
    lease_owner: Option<String>,
    lease_expires_at: Option<OffsetDateTime>,
    fencing: i64,
    cancel_requested: bool,
    error_summary: Option<String>,
    metadata: Option<JsonValue>,
    created_at: OffsetDateTime,
    started_at: Option<OffsetDateTime>,
    finished_at: Option<OffsetDateTime>,
}

#[derive(Debug, sqlx::FromRow)]
struct ManagedFileRow {
    id: i64,
    rel_path: String,
    category: String,
    owner_job_id: Option<i64>,
    status: String,
    size: Option<i64>,
    created_at: OffsetDateTime,
    expires_at: Option<OffsetDateTime>,
    deleted_at: Option<OffsetDateTime>,
    last_error: Option<String>,
}

#[derive(Debug, sqlx::FromRow)]
struct CleanupHistoryRow {
    id: i64,
    state: String,
    error_summary: Option<String>,
    created_at: OffsetDateTime,
    started_at: Option<OffsetDateTime>,
    finished_at: Option<OffsetDateTime>,
    report: Option<JsonValue>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct HistoryPagination {
    pub limit: u32,
    pub has_more: bool,
    pub next_cursor: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AdminEventItem {
    pub id: i64,
    pub action: String,
    pub object_type: String,
    pub object_id: Option<i64>,
    pub result: String,
    pub detail: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
}

impl From<AdminEventRow> for AdminEventItem {
    fn from(row: AdminEventRow) -> Self {
        Self {
            id: row.id,
            action: row.action,
            object_type: row.object_type,
            object_id: row.object_id,
            result: row.result,
            detail: row.detail,
            at: row.at,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AdminEventPage {
    pub items: Vec<AdminEventItem>,
    pub pagination: HistoryPagination,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct JobHistoryItem {
    pub id: i64,
    pub kind: String,
    pub state: String,
    pub set_id: Option<u32>,
    pub beatmapset_id: Option<i64>,
    pub dedup_key: String,
    pub priority: i16,
    pub attempts: i32,
    pub cancel_requested: bool,
    pub error_summary: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub run_after: OffsetDateTime,
    pub lease_owner: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub lease_expires_at: Option<OffsetDateTime>,
    pub fencing: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
}

impl From<JobHistoryRow> for JobHistoryItem {
    fn from(row: JobHistoryRow) -> Self {
        Self {
            id: row.id,
            kind: row.kind,
            state: row.state,
            set_id: row.official_set_id.and_then(|id| u32::try_from(id).ok()),
            beatmapset_id: row.beatmapset_id,
            dedup_key: row.dedup_key,
            priority: row.priority,
            attempts: row.attempts,
            cancel_requested: row.cancel_requested,
            error_summary: row.error_summary,
            run_after: row.run_after,
            lease_owner: row.lease_owner,
            lease_expires_at: row.lease_expires_at,
            fencing: row.fencing,
            created_at: row.created_at,
            started_at: row.started_at,
            finished_at: row.finished_at,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct JobHistoryPage {
    pub items: Vec<JobHistoryItem>,
    pub pagination: HistoryPagination,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct HistoryManagedFileItem {
    pub id: i64,
    pub rel_path: String,
    pub category: String,
    pub owner_job_id: Option<i64>,
    pub status: String,
    pub size: Option<i64>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub deleted_at: Option<OffsetDateTime>,
    pub last_error: Option<String>,
}

impl From<ManagedFileRow> for HistoryManagedFileItem {
    fn from(row: ManagedFileRow) -> Self {
        Self {
            id: row.id,
            rel_path: row.rel_path,
            category: row.category,
            owner_job_id: row.owner_job_id,
            status: row.status,
            size: row.size,
            created_at: row.created_at,
            expires_at: row.expires_at,
            deleted_at: row.deleted_at,
            last_error: row.last_error,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct JobHistoryDetail {
    pub job: JobHistoryItem,
    #[schema(value_type = Object)]
    pub metadata: JsonValue,
    pub managed_files: Vec<HistoryManagedFileItem>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct HistoryManagedFilePage {
    pub items: Vec<HistoryManagedFileItem>,
    pub pagination: HistoryPagination,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct JobCancelResult {
    pub job_id: i64,
    pub state: String,
    pub cancel_requested: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct JobRetryAccepted {
    pub job_id: i64,
    pub source_job_id: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CleanupHistoryItem {
    pub job_id: i64,
    pub state: String,
    pub error_summary: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
    pub report: Option<CleanupReport>,
}

impl From<CleanupHistoryRow> for CleanupHistoryItem {
    fn from(row: CleanupHistoryRow) -> Self {
        Self {
            job_id: row.id,
            state: row.state,
            error_summary: row.error_summary,
            created_at: row.created_at,
            started_at: row.started_at,
            finished_at: row.finished_at,
            report: row
                .report
                .and_then(|report| serde_json::from_value::<CleanupReport>(report).ok()),
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CleanupHistoryPage {
    pub items: Vec<CleanupHistoryItem>,
    pub pagination: HistoryPagination,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AdminEventQuery {
    pub cursor: Option<i64>,
    pub limit: Option<u32>,
    pub action: Option<String>,
    pub object_type: Option<String>,
    pub object_id: Option<i64>,
    #[serde(alias = "status")]
    pub result: Option<String>,
    pub set_id: Option<u32>,
    #[serde(alias = "since")]
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub from: Option<OffsetDateTime>,
    #[serde(alias = "until")]
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub to: Option<OffsetDateTime>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct JobHistoryQuery {
    pub cursor: Option<i64>,
    pub limit: Option<u32>,
    pub set_id: Option<u32>,
    #[serde(alias = "action")]
    pub kind: Option<String>,
    #[serde(alias = "status")]
    pub state: Option<String>,
    #[serde(alias = "since")]
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub from: Option<OffsetDateTime>,
    #[serde(alias = "until")]
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub to: Option<OffsetDateTime>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct JobFileQuery {
    pub cursor: Option<i64>,
    pub limit: Option<u32>,
    pub category: Option<String>,
    pub status: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CleanupHistoryQuery {
    pub cursor: Option<i64>,
    pub limit: Option<u32>,
    #[serde(alias = "status")]
    pub state: Option<String>,
    #[serde(alias = "since")]
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub from: Option<OffsetDateTime>,
    #[serde(alias = "until")]
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub to: Option<OffsetDateTime>,
}

/// 分页查询审计事件.
#[utoipa::path(
    get,
    path = "/api/admin/admin-events",
    tag = "admin",
    params(AdminEventQuery),
    responses(
        (status = 200, body = AdminEventPage),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn list_admin_events(
    State(state): State<AppState>,
    Query(query): Query<AdminEventQuery>,
) -> Result<Json<AdminEventPage>, WebError> {
    validate_range(query.from, query.to)?;
    let (limit, fetch) = page_params(query.limit)?;
    let rows = sqlx::query_as::<_, AdminEventRow>(ADMIN_EVENTS_SQL)
        .bind(query.cursor)
        .bind(query.action.as_deref())
        .bind(query.object_type.as_deref())
        .bind(query.object_id)
        .bind(query.result.as_deref())
        .bind(query.from)
        .bind(query.to)
        .bind(query.set_id.map(|id| id as i64))
        .bind(fetch)
        .fetch_all(&state.jobs.mirror.db.pool)
        .await?;
    let (rows, pagination) = into_page(rows, limit, |row| row.id);
    Ok(Json(AdminEventPage {
        items: rows.into_iter().map(AdminEventItem::from).collect(),
        pagination,
    }))
}

/// 查看单条现有 admin_events 审计记录.
#[utoipa::path(
    get,
    path = "/api/admin/admin-events/{id}",
    tag = "admin",
    params(("id" = i64, Path, description = "admin event id")),
    responses(
        (status = 200, body = AdminEventItem),
        (status = 404, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn get_admin_event(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<AdminEventItem>, WebError> {
    let row = sqlx::query_as::<_, AdminEventRow>(ADMIN_EVENT_DETAIL_SQL)
        .bind(id)
        .fetch_optional(&state.jobs.mirror.db.pool)
        .await?
        .ok_or_else(|| WebError::not_found(MissingReason::Missing))?;
    Ok(Json(AdminEventItem::from(row)))
}

/// 列出任务历史, 支持官方 set_id, 任务类型, 状态和创建时间筛选.
#[utoipa::path(
    get,
    path = "/api/admin/jobs",
    tag = "admin",
    params(JobHistoryQuery),
    responses(
        (status = 200, body = JobHistoryPage),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn list_jobs(
    State(state): State<AppState>,
    Query(query): Query<JobHistoryQuery>,
) -> Result<Json<JobHistoryPage>, WebError> {
    validate_choice("kind", query.kind.as_deref(), JOB_KINDS)?;
    validate_choice("state", query.state.as_deref(), JOB_STATES)?;
    validate_range(query.from, query.to)?;
    let (limit, fetch) = page_params(query.limit)?;
    let sql = format!("{JOBS_SELECT} {JOBS_FILTER} ORDER BY j.id DESC LIMIT $7");
    let rows = sqlx::query_as::<_, JobHistoryRow>(&sql)
        .bind(query.cursor)
        .bind(query.kind.as_deref())
        .bind(query.state.as_deref())
        .bind(query.set_id.map(|id| id as i64))
        .bind(query.from)
        .bind(query.to)
        .bind(fetch)
        .fetch_all(&state.jobs.mirror.db.pool)
        .await?;
    let (rows, pagination) = into_page(rows, limit, |row| row.id);
    Ok(Json(JobHistoryPage {
        items: rows.into_iter().map(JobHistoryItem::from).collect(),
        pagination,
    }))
}

/// 查看任务详情及其关联的临时托管文件.
#[utoipa::path(
    get,
    path = "/api/admin/jobs/{id}",
    tag = "admin",
    params(("id" = i64, Path, description = "job id")),
    responses(
        (status = 200, body = JobHistoryDetail),
        (status = 404, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn get_job(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<JobHistoryDetail>, WebError> {
    let pool = &state.jobs.mirror.db.pool;
    let mut row = sqlx::query_as::<_, JobHistoryRow>(JOB_DETAIL_SQL)
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| WebError::not_found(MissingReason::Missing))?;
    let metadata = row.metadata.take().unwrap_or(JsonValue::Null);
    let managed_files = fetch_job_files(pool, id, DETAIL_FILES_LIMIT).await?;
    Ok(Json(JobHistoryDetail {
        job: JobHistoryItem::from(row),
        metadata,
        managed_files: managed_files
            .into_iter()
            .map(HistoryManagedFileItem::from)
            .collect(),
    }))
}

/// 分页列出任务关联的临时托管文件 (含已删除历史).
#[utoipa::path(
    get,
    path = "/api/admin/jobs/{id}/files",
    tag = "admin",
    params(
        ("id" = i64, Path, description = "job id"),
        JobFileQuery
    ),
    responses(
        (status = 200, body = HistoryManagedFilePage),
        (status = 400, body = ErrorBody),
        (status = 404, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn list_job_files(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<JobFileQuery>,
) -> Result<Json<HistoryManagedFilePage>, WebError> {
    validate_choice("category", query.category.as_deref(), FILE_CATEGORIES)?;
    validate_choice("status", query.status.as_deref(), FILE_STATUSES)?;
    let (limit, fetch) = page_params(query.limit)?;
    let pool = &state.jobs.mirror.db.pool;
    let exists = sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM jobs WHERE id = $1)")
        .bind(id)
        .fetch_one(pool)
        .await?;
    if !exists {
        return Err(WebError::not_found(MissingReason::Missing));
    }
    let rows = sqlx::query_as::<_, ManagedFileRow>(JOB_FILES_SQL)
        .bind(id)
        .bind(query.cursor)
        .bind(query.category.as_deref())
        .bind(query.status.as_deref())
        .bind(fetch)
        .fetch_all(pool)
        .await?;
    let (rows, pagination) = into_page(rows, limit, |row| row.id);
    Ok(Json(HistoryManagedFilePage {
        items: rows.into_iter().map(HistoryManagedFileItem::from).collect(),
        pagination,
    }))
}

/// 取消指定任务.
#[utoipa::path(
    post,
    path = "/api/admin/jobs/{id}/cancel",
    tag = "admin",
    params(("id" = i64, Path, description = "job id")),
    responses(
        (status = 200, body = JobCancelResult),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn cancel_job(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<JobCancelResult>, WebError> {
    let db = &state.jobs.mirror.db;
    let Some(job) = db.job(id).await? else {
        return Err(WebError::not_found(MissingReason::Missing));
    };
    if !matches!(job.state, JobState::Queued | JobState::Running) {
        return Err(WebError::Conflict("job is already finished".into()));
    }
    if !db.cancel_job(id).await? {
        return Err(WebError::Conflict("job is not cancellable".into()));
    }
    let row = db
        .job(id)
        .await?
        .ok_or_else(|| WebError::not_found(MissingReason::Missing))?;
    super::admin::audit(&state, "cancel_job", "job", Some(id)).await;
    Ok(Json(JobCancelResult {
        job_id: row.id,
        state: job_state_str(row.state).into(),
        cancel_requested: row.cancel_requested,
    }))
}

/// 重试已失败或已取消的任务.
#[utoipa::path(
    post,
    path = "/api/admin/jobs/{id}/retry",
    tag = "admin",
    params(("id" = i64, Path, description = "job id")),
    responses(
        (status = 202, body = JobRetryAccepted),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn retry_job(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(StatusCode, Json<JobRetryAccepted>), WebError> {
    let accepted = enqueue_retry(&state, id, false).await?;
    Ok((StatusCode::ACCEPTED, Json(accepted)))
}

async fn enqueue_retry(
    state: &AppState,
    id: i64,
    batch: bool,
) -> Result<JobRetryAccepted, WebError> {
    let db = &state.jobs.mirror.db;
    let Some(job) = db.job(id).await? else {
        return Err(WebError::not_found(MissingReason::Missing));
    };
    if job.state != JobState::Failed && (batch || job.state != JobState::Cancelled) {
        return Err(WebError::Conflict(
            "job can only be retried after it failed or was cancelled".into(),
        ));
    }
    // read 租约无 worker 领取, 不能重试.
    if job.kind == JobKind::Read {
        return Err(WebError::Conflict("read leases cannot be retried".into()));
    }

    let upload_path = if job.kind == JobKind::Import {
        job.metadata
            .get("upload_path")
            .and_then(JsonValue::as_str)
            .map(str::to_owned)
    } else {
        None
    };
    let mut retry_metadata = job.metadata;
    if job.kind == JobKind::Cleanup
        && let Some(object) = retry_metadata.as_object_mut()
    {
        object.remove("cleanup_report");
    }
    if job.kind == JobKind::Import && upload_path.is_none() {
        return Err(WebError::Conflict(
            "import job has no staged upload package".into(),
        ));
    }

    let mut tx = db.pool.begin().await?;
    let locked = sqlx::query_scalar::<_, String>("SELECT state FROM jobs WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    match locked.as_deref() {
        Some("failed") => {}
        Some("cancelled") if !batch => {}
        Some(_) => {
            tx.rollback().await?;
            return Err(WebError::Conflict(
                "job can only be retried after it failed or was cancelled".into(),
            ));
        }
        None => {
            tx.rollback().await?;
            return Err(WebError::not_found(MissingReason::Missing));
        }
    }

    if batch && let Some(set_id) = job.beatmapset_id {
        let superseded = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM jobs WHERE beatmapset_id = $1 AND id > $2 AND dedup_key = $3)",
        )
        .bind(set_id)
        .bind(id)
        .bind(&job.dedup_key)
        .fetch_one(&mut *tx)
        .await?;
        if superseded {
            return Err(WebError::Conflict("a newer job exists for this key".into()));
        }
    }

    let upload_file_id = if let Some(path) = upload_path.as_deref() {
        let file_id = sqlx::query_scalar::<_, i64>(
            "SELECT id FROM managed_files
             WHERE rel_path = $1 AND owner_job_id = $2 AND status = 'present' AND category = 'staging'
             ORDER BY id DESC
             LIMIT 1
             FOR UPDATE",
        )
        .bind(path)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(file_id) = file_id else {
            tx.rollback().await?;
            return Err(WebError::Conflict(
                "staged upload package is no longer available".into(),
            ));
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
    .bind(job.kind)
    .bind(&job.dedup_key)
    .bind(job.beatmapset_id)
    .bind(job.priority)
    .bind(&retry_metadata)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((new_id,)) = inserted else {
        tx.rollback().await?;
        return Err(WebError::Conflict(
            "an active job already exists for this deduplication key".into(),
        ));
    };

    if let Some(file_id) = upload_file_id {
        let expires_at = OffsetDateTime::now_utc()
            + Duration::seconds(state.jobs.config.cleanup.staging_seconds as i64);
        let updated = sqlx::query(
            "UPDATE managed_files
             SET owner_job_id = $1, expires_at = $2
             WHERE id = $3 AND owner_job_id = $4 AND status = 'present'",
        )
        .bind(new_id)
        .bind(expires_at)
        .bind(file_id)
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if updated != 1 {
            tx.rollback().await?;
            return Err(WebError::Conflict(
                "staged upload package is no longer available".into(),
            ));
        }
    }

    // 解除旧任务的外键引用后删除原任务, 与新建任务在同一事务内原子提交.
    sqlx::query("UPDATE api_queries SET job_id = NULL WHERE job_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE managed_files SET owner_job_id = NULL, expires_at = now()
         WHERE owner_job_id = $1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM job_blob_refs WHERE job_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM jobs WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    db.signals.wake(job.kind, job.priority.max(100));
    super::admin::audit(state, "retry_job", "job", Some(id)).await;
    Ok(JobRetryAccepted {
        job_id: new_id,
        source_job_id: id,
    })
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobBatchAction {
    Retry,
    Cleanup,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct JobBatchRequest {
    pub action: JobBatchAction,
    pub preview: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub as_of: OffsetDateTime,
    pub state: String,
    pub kind: Option<String>,
    pub set_id: Option<u32>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub from: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub to: Option<OffsetDateTime>,
    pub cursor: Option<i64>,
}

#[derive(Default, Serialize, ToSchema)]
pub struct JobBatchResult {
    pub matched: i64,
    pub processed: i64,
    pub skipped: i64,
    pub failed: i64,
    pub files: i64,
    pub next_cursor: Option<i64>,
}

/// 预览统计全部匹配任务, 执行按 id 倒序分批. 清理包含原上传包, 不删除任务历史.
#[utoipa::path(
    post,
    path = "/api/admin/jobs/batch",
    tag = "admin",
    request_body = JobBatchRequest,
    responses(
        (status = 200, body = JobBatchResult),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn batch_jobs(
    State(state): State<AppState>,
    Json(body): Json<JobBatchRequest>,
) -> Result<Json<JobBatchResult>, WebError> {
    const BATCH: u32 = 100;
    validate_choice("state", Some(&body.state), &["failed"])?;
    validate_choice("kind", body.kind.as_deref(), JOB_KINDS)?;
    validate_range(body.from, body.to)?;
    let filter = format!("{JOBS_FILTER} AND j.finished_at <= $7");
    let sql = if body.preview {
        format!("SELECT COUNT(*) {filter}")
    } else {
        format!(
            "SELECT j.id {filter} ORDER BY j.id DESC LIMIT {}",
            BATCH + 1
        )
    };
    let query = sqlx::query_scalar::<_, i64>(&sql)
        .bind(body.cursor)
        .bind(body.kind.as_deref())
        .bind(&body.state)
        .bind(body.set_id.map(i64::from))
        .bind(body.from)
        .bind(body.to)
        .bind(body.as_of);
    let pool = &state.jobs.mirror.db.pool;
    let mut result = JobBatchResult::default();
    if body.preview {
        result.matched = query.fetch_one(pool).await?;
        return Ok(Json(result));
    }
    let (ids, page) = into_page(query.fetch_all(pool).await?, BATCH, |id| *id);
    result.matched = ids.len() as i64;
    result.next_cursor = page.next_cursor;
    for id in ids {
        let outcome = match body.action {
            JobBatchAction::Retry => enqueue_retry(&state, id, true).await.map(|_| true),
            JobBatchAction::Cleanup => cleanup_failed_job(&state, id, &mut result.files).await,
        };
        match outcome {
            Ok(true) => result.processed += 1,
            Ok(false) | Err(WebError::Conflict(_) | WebError::NotFound { .. }) => {
                result.skipped += 1
            }
            Err(error) => {
                tracing::warn!(job_id = id, %error, "batch job action failed");
                result.failed += 1;
            }
        }
    }
    Ok(Json(result))
}

async fn cleanup_failed_job(state: &AppState, id: i64, files: &mut i64) -> Result<bool, WebError> {
    let mirror = &state.jobs.mirror;
    let mut tx = mirror.db.pool.begin().await?;
    // 与重试按相同顺序锁定任务和文件. 提交后 deleting 文件不能再被转交给重试任务.
    let failed = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM jobs WHERE id = $1 AND state = 'failed' FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    if failed.is_none() {
        return Ok(false);
    }
    let claimed = sqlx::query_as::<_, crate::db::ManagedFileRow>(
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
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    if claimed.is_empty() {
        return Ok(false);
    }
    super::admin::audit(state, "cleanup_job_files", "job", Some(id)).await;
    let mut failed = false;
    for file in claimed {
        match mirror.storage.remove_managed(&mirror.db, &file).await {
            Ok(()) => *files += 1,
            Err(error) => {
                failed = true;
                tracing::warn!(
                    job_id = id,
                    file_id = file.id,
                    failure = error.error_code(),
                    "job file cleanup failed"
                );
            }
        }
    }
    if failed {
        return Err(WebError::Internal);
    }
    Ok(true)
}

/// 清理历史: 列出 cleanup 任务及持久化的清理报告, 按 id 倒序游标分页.
#[utoipa::path(
    get,
    path = "/api/admin/cleanup/history",
    tag = "admin",
    params(CleanupHistoryQuery),
    responses(
        (status = 200, body = CleanupHistoryPage),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn list_cleanup_history(
    State(state): State<AppState>,
    Query(query): Query<CleanupHistoryQuery>,
) -> Result<Json<CleanupHistoryPage>, WebError> {
    validate_choice("state", query.state.as_deref(), JOB_STATES)?;
    validate_range(query.from, query.to)?;
    let (limit, fetch) = page_params(query.limit)?;
    let rows = sqlx::query_as::<_, CleanupHistoryRow>(CLEANUP_HISTORY_SQL)
        .bind(query.cursor)
        .bind(query.state.as_deref())
        .bind(query.from)
        .bind(query.to)
        .bind(fetch)
        .fetch_all(&state.jobs.mirror.db.pool)
        .await?;
    let (rows, pagination) = into_page(rows, limit, |row| row.id);
    Ok(Json(CleanupHistoryPage {
        items: rows.into_iter().map(CleanupHistoryItem::from).collect(),
        pagination,
    }))
}

async fn fetch_job_files(
    pool: &sqlx::PgPool,
    job_id: i64,
    limit: i64,
) -> Result<Vec<ManagedFileRow>, WebError> {
    let rows = sqlx::query_as::<_, ManagedFileRow>(
        "SELECT id, rel_path, category::text AS category, owner_job_id,
                status::text AS status, size, created_at, expires_at, deleted_at, last_error
         FROM managed_files
         WHERE owner_job_id = $1
         ORDER BY id DESC
         LIMIT $2",
    )
    .bind(job_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

fn page_params(limit: Option<u32>) -> Result<(u32, i64), WebError> {
    let limit = limit.unwrap_or(DEFAULT_LIMIT);
    if limit == 0 {
        return Err(WebError::BadRequest(
            "limit must be between 1 and 200".into(),
        ));
    }
    let limit = limit.min(MAX_LIMIT);
    Ok((limit, i64::from(limit) + 1))
}

fn into_page<T>(
    mut rows: Vec<T>,
    limit: u32,
    id: impl Fn(&T) -> i64,
) -> (Vec<T>, HistoryPagination) {
    let has_more = rows.len() > limit as usize;
    if has_more {
        rows.truncate(limit as usize);
    }
    let next_cursor = if has_more { rows.last().map(id) } else { None };
    (
        rows,
        HistoryPagination {
            limit,
            has_more,
            next_cursor,
        },
    )
}

fn validate_choice(field: &str, value: Option<&str>, allowed: &[&str]) -> Result<(), WebError> {
    if let Some(value) = value
        && !allowed.contains(&value)
    {
        return Err(WebError::BadRequest(format!("invalid {field}")));
    }
    Ok(())
}

fn validate_range(
    from: Option<OffsetDateTime>,
    to: Option<OffsetDateTime>,
) -> Result<(), WebError> {
    if let (Some(from), Some(to)) = (from, to)
        && from >= to
    {
        return Err(WebError::BadRequest("from must be earlier than to".into()));
    }
    Ok(())
}

pub(super) fn router() -> utoipa_axum::router::OpenApiRouter<super::AppState> {
    let router = OpenApiRouter::new();
    let router = router.routes(routes!(list_admin_events));
    let router = router.routes(routes!(get_admin_event));
    let router = router.routes(routes!(list_jobs));
    let router = router.routes(routes!(batch_jobs));
    let router = router.routes(routes!(get_job));
    let router = router.routes(routes!(list_job_files));
    let router = router.routes(routes!(cancel_job));
    let router = router.routes(routes!(retry_job));
    router.routes(routes!(list_cleanup_history))
}

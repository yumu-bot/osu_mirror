use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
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

const JOBS_SQL: &str = r#"
SELECT j.id, j.kind::text AS kind, j.dedup_key, j.beatmapset_id, b.official_set_id,
       j.state::text AS state, j.priority, j.run_after, j.attempts, j.lease_owner,
       j.lease_expires_at, j.fencing, j.cancel_requested, j.error_summary,
       NULL::jsonb AS metadata, j.created_at, j.started_at, j.finished_at
FROM jobs j
LEFT JOIN beatmapsets b ON b.id = j.beatmapset_id
WHERE ($1::bigint IS NULL OR j.id < $1)
  AND ($2::text IS NULL OR j.kind = $2)
  AND ($3::text IS NULL OR j.state = $3)
  AND ($4::bigint IS NULL OR b.official_set_id = $4)
  AND ($5::timestamptz IS NULL OR j.created_at >= $5)
  AND ($6::timestamptz IS NULL OR j.created_at < $6)
ORDER BY j.id DESC
LIMIT $7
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
    at: DateTime<Utc>,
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
    run_after: DateTime<Utc>,
    attempts: i32,
    lease_owner: Option<String>,
    lease_expires_at: Option<DateTime<Utc>>,
    fencing: i64,
    cancel_requested: bool,
    error_summary: Option<String>,
    metadata: Option<JsonValue>,
    created_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, sqlx::FromRow)]
struct ManagedFileRow {
    id: i64,
    rel_path: String,
    category: String,
    owner_job_id: Option<i64>,
    status: String,
    size: Option<i64>,
    created_at: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
    deleted_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
}

#[derive(Debug, sqlx::FromRow)]
struct CleanupHistoryRow {
    id: i64,
    state: String,
    error_summary: Option<String>,
    created_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    report: Option<JsonValue>,
}

/// 列表分页信息; next_cursor 为本次返回的最后一条 id, 下一页按 id 继续倒序.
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
    pub at: DateTime<Utc>,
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

/// 任务历史列表项; set_id 是官方谱面集 id, beatmapset_id 是内部 id.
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
    pub run_after: DateTime<Utc>,
    pub lease_owner: Option<String>,
    pub lease_expires_at: Option<DateTime<Utc>>,
    pub fencing: i64,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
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
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub deleted_at: Option<DateTime<Utc>>,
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
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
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
pub struct AdminEventQuery {
    /// 上一页最后一条 id; 不传时从最新记录开始
    pub cursor: Option<i64>,
    /// 每页条数, 默认 50, 最大 200
    pub limit: Option<u32>,
    pub action: Option<String>,
    pub object_type: Option<String>,
    pub object_id: Option<i64>,
    #[serde(alias = "status")]
    pub result: Option<String>,
    /// 官方谱面集 id; upload 审计按官方 id, 其余谱面 action 按内部 id 兼容匹配
    pub set_id: Option<u32>,
    /// 起始时间 (含)
    #[serde(alias = "since")]
    pub from: Option<DateTime<Utc>>,
    /// 结束时间 (不含)
    #[serde(alias = "until")]
    pub to: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct JobHistoryQuery {
    /// 上一页最后一条 id; 不传时从最新记录开始
    pub cursor: Option<i64>,
    /// 每页条数, 默认 50, 最大 200
    pub limit: Option<u32>,
    /// 官方谱面集 id
    pub set_id: Option<u32>,
    /// prepare_set, check_update, import, cleanup, resolve_beatmap, read
    #[serde(alias = "action")]
    pub kind: Option<String>,
    /// queued, running, succeeded, failed, cancelled
    #[serde(alias = "status")]
    pub state: Option<String>,
    /// 创建时间起始 (含)
    #[serde(alias = "since")]
    pub from: Option<DateTime<Utc>>,
    /// 创建时间结束 (不含)
    #[serde(alias = "until")]
    pub to: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct JobFileQuery {
    /// 上一页最后一条 id; 不传时从最新记录开始
    pub cursor: Option<i64>,
    /// 每页条数, 默认 50, 最大 200
    pub limit: Option<u32>,
    /// staging, download, extract, orphan, other
    pub category: Option<String>,
    /// planned, present, deleting, deleted, error
    pub status: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct CleanupHistoryQuery {
    /// 上一页最后一条 id; 不传时从最新记录开始
    pub cursor: Option<i64>,
    /// 每页条数, 默认 50, 最大 200
    pub limit: Option<u32>,
    /// queued, running, succeeded, failed, cancelled
    #[serde(alias = "status")]
    pub state: Option<String>,
    /// 创建时间起始 (含)
    #[serde(alias = "since")]
    pub from: Option<DateTime<Utc>>,
    /// 创建时间结束 (不含)
    #[serde(alias = "until")]
    pub to: Option<DateTime<Utc>>,
}

/// 读取现有 admin_events 审计记录, 按 id 倒序游标分页.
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
    let rows = sqlx::query_as::<_, JobHistoryRow>(JOBS_SQL)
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

/// 安全取消任务: 排队任务立即取消, 运行任务只标记取消请求, 由执行者在安全检查点结算.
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
    // cancel_job 只改 queued/running; 先读后写的竞态由该条件更新兜底.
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

/// 安全重试已失败或已取消的任务: 保留原去重键但只在该键无活跃任务时新建,
/// 导入任务还会确认上传包仍在并重新挂到新任务名下.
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
    let db = &state.jobs.mirror.db;
    let Some(job) = db.job(id).await? else {
        return Err(WebError::not_found(MissingReason::Missing));
    };
    if !matches!(job.state, JobState::Failed | JobState::Cancelled) {
        return Err(WebError::Conflict(
            "job can only be retried after it failed or was cancelled".into(),
        ));
    }
    // read 租约由持有者续约和释放, 没有 worker 会领取, 重试只会留下永不执行的任务.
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
    // 清理报告的旧内容只属于源任务, 新任务应从空报告开始.
    let mut retry_metadata = job.metadata.clone();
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
        Some("failed" | "cancelled") => {}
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

    let upload_file_id = if let Some(path) = upload_path.as_deref() {
        let file_id = sqlx::query_scalar::<_, i64>(
            "SELECT id FROM managed_files
             WHERE rel_path = $1 AND status IN ('planned', 'present')
             ORDER BY id DESC
             LIMIT 1
             FOR UPDATE",
        )
        .bind(path)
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
        let expires_at =
            Utc::now() + Duration::seconds(state.jobs.config.cleanup.staging_seconds as i64);
        let updated = sqlx::query(
            "UPDATE managed_files
             SET owner_job_id = $1, expires_at = $2
             WHERE id = $3 AND status IN ('planned', 'present')",
        )
        .bind(new_id)
        .bind(expires_at)
        .bind(file_id)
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

    tx.commit().await?;
    super::admin::audit(&state, "retry_job", "job", Some(id)).await;
    Ok((
        StatusCode::ACCEPTED,
        Json(JobRetryAccepted {
            job_id: new_id,
            source_job_id: id,
        }),
    ))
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
    let next_cursor = if has_more {
        rows.last().map(|row| id(row))
    } else {
        None
    };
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

fn validate_range(from: Option<DateTime<Utc>>, to: Option<DateTime<Utc>>) -> Result<(), WebError> {
    if let (Some(from), Some(to)) = (from, to)
        && from >= to
    {
        return Err(WebError::BadRequest("from must be earlier than to".into()));
    }
    Ok(())
}

/// 本模块完整 /api/admin 路由; 鉴权由上层 admin router 的 guard 统一挂载.
pub(super) fn router() -> utoipa_axum::router::OpenApiRouter<super::AppState> {
    let router = OpenApiRouter::new();
    let router = router.routes(routes!(list_admin_events));
    let router = router.routes(routes!(get_admin_event));
    let router = router.routes(routes!(list_jobs));
    let router = router.routes(routes!(get_job));
    let router = router.routes(routes!(list_job_files));
    let router = router.routes(routes!(cancel_job));
    let router = router.routes(routes!(retry_job));
    router.routes(routes!(list_cleanup_history))
}

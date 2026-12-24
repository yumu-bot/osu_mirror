use std::collections::HashSet;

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

use crate::{
    db::{JobKind, JobState},
    entity::history::{AdminEventRow, CleanupHistoryRow, JobHistoryRow, ManagedFileRow},
    mapper::history::{
        self as history_mapper, AdminEventFilter, CleanupHistoryFilter, DeleteJobTxOutcome,
        DeletedJobPlan, JobBatchFilter, JobFileFilter, JobHistoryFilter, RetryJobTxOutcome,
        RetryJobTxParams,
    },
};

use super::{
    AppState,
    error::WebError,
    model::{CleanupReport, ErrorBody, MissingReason, job_state_str},
};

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
pub struct JobDeleteResult {
    pub job_id: i64,
    pub deleted_jobs: i64,
    pub purged_set: bool,
    pub deleted_files: i64,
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
    let filter = AdminEventFilter {
        cursor: query.cursor,
        action: query.action.as_deref(),
        object_type: query.object_type.as_deref(),
        object_id: query.object_id,
        result: query.result.as_deref(),
        from: query.from,
        to: query.to,
        set_id: query.set_id.map(i64::from),
    };
    let rows =
        history_mapper::list_admin_events(&state.jobs.mirror.db.pool, &filter, fetch).await?;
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
    let row = history_mapper::find_admin_event(&state.jobs.mirror.db.pool, id)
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
    let filter = JobHistoryFilter {
        cursor: query.cursor,
        kind: query.kind.as_deref(),
        state: query.state.as_deref(),
        set_id: query.set_id.map(i64::from),
        from: query.from,
        to: query.to,
    };
    let rows = history_mapper::list_jobs(&state.jobs.mirror.db.pool, &filter, fetch).await?;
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
    let (row, managed_files) = tokio::try_join!(
        history_mapper::find_job_detail(pool, id),
        history_mapper::list_job_files_recent(pool, id, DETAIL_FILES_LIMIT),
    )?;
    let mut row = row.ok_or_else(|| WebError::not_found(MissingReason::Missing))?;
    let metadata = row.metadata.take().unwrap_or(JsonValue::Null);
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
    let filter = JobFileFilter {
        cursor: query.cursor,
        category: query.category.as_deref(),
        status: query.status.as_deref(),
    };
    let (exists, rows) = tokio::try_join!(
        history_mapper::job_exists(pool, id),
        history_mapper::list_job_files(pool, id, &filter, fetch),
    )?;
    if !exists {
        return Err(WebError::not_found(MissingReason::Missing));
    }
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

    let upload_expires_at = upload_path.as_ref().map(|_| {
        OffsetDateTime::now_utc()
            + Duration::seconds(state.jobs.config.cleanup.staging_seconds as i64)
    });
    let params = RetryJobTxParams {
        source_job_id: id,
        kind: job.kind,
        dedup_key: &job.dedup_key,
        beatmapset_id: job.beatmapset_id,
        priority: job.priority,
        retry_metadata: &retry_metadata,
        upload_path: upload_path.as_deref(),
        upload_expires_at,
        batch,
    };
    let new_id = match history_mapper::retry_job_tx(&db.pool, &params).await? {
        RetryJobTxOutcome::Enqueued { new_job_id } => new_job_id,
        RetryJobTxOutcome::NotFound => return Err(WebError::not_found(MissingReason::Missing)),
        RetryJobTxOutcome::InvalidState => {
            return Err(WebError::Conflict(
                "job can only be retried after it failed or was cancelled".into(),
            ));
        }
        RetryJobTxOutcome::Superseded => {
            return Err(WebError::Conflict("a newer job exists for this key".into()));
        }
        RetryJobTxOutcome::UploadMissing => {
            return Err(WebError::Conflict(
                "staged upload package is no longer available".into(),
            ));
        }
        RetryJobTxOutcome::ActiveConflict => {
            return Err(WebError::Conflict(
                "an active job already exists for this deduplication key".into(),
            ));
        }
    };

    db.signals.wake(job.kind, job.priority.max(100));
    super::admin::audit(state, "retry_job", "job", Some(id)).await;
    Ok(JobRetryAccepted {
        job_id: new_id,
        source_job_id: id,
    })
}

/// 删除单个非运行中的任务记录; 若为未就绪的失败导入任务, 连带清理相关失败任务、索引与文件.
#[utoipa::path(
    delete,
    path = "/api/admin/jobs/{id}",
    tag = "admin",
    params(("id" = i64, Path, description = "job id")),
    responses(
        (status = 200, body = JobDeleteResult),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn delete_job(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<JobDeleteResult>, WebError> {
    let (plan, files_deleted, files_failed) = execute_delete_job(&state, id).await?;
    if files_failed > 0 {
        tracing::warn!(
            job_id = id,
            deleted = files_deleted,
            failed = files_failed,
            "some files deferred to gc during delete_job"
        );
    }
    Ok(Json(JobDeleteResult {
        job_id: id,
        deleted_jobs: plan.deleted_job_ids.len() as i64,
        purged_set: plan.purged_set_id.is_some(),
        deleted_files: files_deleted as i64,
    }))
}

async fn execute_delete_job(
    state: &AppState,
    id: i64,
) -> Result<(DeletedJobPlan, u64, u64), WebError> {
    let mirror = &state.jobs.mirror;
    let plan = match history_mapper::delete_job_tx(&mirror.db.pool, id).await? {
        DeleteJobTxOutcome::Deleted(plan) => plan,
        DeleteJobTxOutcome::NotFound => return Err(WebError::not_found(MissingReason::Missing)),
        DeleteJobTxOutcome::Running => {
            return Err(WebError::Conflict(
                "running job cannot be deleted; cancel it first".into(),
            ));
        }
    };
    super::admin::audit(state, "delete_job", "job", Some(id)).await;
    if let Some(set_id) = plan.purged_set_id {
        super::admin::audit(state, "purge_set", "beatmapset", Some(set_id)).await;
    }
    let outcome = mirror
        .storage
        .delete_claimed(
            &mirror.db,
            &plan.blobs,
            &plan.staging_files,
            &plan.deleted_job_ids,
        )
        .await;
    Ok((plan, outcome.deleted, outcome.failed))
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobBatchAction {
    Retry,
    Cleanup,
    Delete,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct JobBatchRequest {
    pub action: JobBatchAction,
    pub preview: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub as_of: OffsetDateTime,
    #[serde(default)]
    pub state: Option<String>,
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
    pub related_jobs: i64,
    pub sets: i64,
    pub skipped: i64,
    pub failed: i64,
    pub files: i64,
    pub next_cursor: Option<i64>,
}

/// 预览统计全部匹配任务, 执行按 id 倒序分批.
/// retry / cleanup 仅作用于失败任务; delete 作用于全部非运行中任务, 且仅未就绪失败导入会连带删索引与文件.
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
    let state_filter = body.state.as_deref().filter(|s| !s.is_empty());
    match body.action {
        JobBatchAction::Retry | JobBatchAction::Cleanup => {
            if state_filter != Some("failed") {
                return Err(WebError::BadRequest("invalid state".into()));
            }
        }
        JobBatchAction::Delete => {
            validate_choice("state", state_filter, JOB_STATES)?;
            if state_filter == Some("running") {
                return Err(WebError::BadRequest(
                    "running jobs cannot be batch deleted; cancel them first".into(),
                ));
            }
        }
    }
    validate_choice("kind", body.kind.as_deref(), JOB_KINDS)?;
    validate_range(body.from, body.to)?;
    let filter = JobBatchFilter {
        cursor: body.cursor,
        kind: body.kind.as_deref(),
        state: state_filter,
        set_id: body.set_id.map(i64::from),
        from: body.from,
        to: body.to,
        as_of: body.as_of,
        exclude_running: body.action == JobBatchAction::Delete,
    };
    let pool = &state.jobs.mirror.db.pool;
    let mut result = JobBatchResult::default();
    if body.preview {
        result.matched = history_mapper::count_batch_jobs(pool, &filter).await?;
        return Ok(Json(result));
    }
    let raw_ids = history_mapper::list_batch_job_ids(pool, &filter, i64::from(BATCH + 1)).await?;
    let (ids, page) = into_page(raw_ids, BATCH, |id| *id);
    result.matched = ids.len() as i64;
    result.next_cursor = page.next_cursor;
    let batch_id_set: HashSet<i64> = ids.iter().copied().collect();
    let mut deleted_in_batch: HashSet<i64> = HashSet::new();
    for id in ids {
        if body.action == JobBatchAction::Delete && deleted_in_batch.contains(&id) {
            result.processed += 1;
            continue;
        }
        let outcome = match body.action {
            JobBatchAction::Retry => enqueue_retry(&state, id, true).await.map(|_| true),
            JobBatchAction::Cleanup => cleanup_failed_job(&state, id, &mut result.files).await,
            JobBatchAction::Delete => match execute_delete_job(&state, id).await {
                Ok((plan, files_deleted, files_failed)) => {
                    result.files += files_deleted as i64;
                    if plan.purged_set_id.is_some() {
                        result.sets += 1;
                    }
                    let mut extra = 0i64;
                    for deleted_id in plan.deleted_job_ids {
                        deleted_in_batch.insert(deleted_id);
                        if deleted_id != id && !batch_id_set.contains(&deleted_id) {
                            extra += 1;
                        }
                    }
                    result.related_jobs += extra;
                    if files_failed > 0 {
                        Err(WebError::Internal)
                    } else {
                        Ok(true)
                    }
                }
                Err(err) => Err(err),
            },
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
    let claimed = history_mapper::claim_failed_job_staging_files(&mirror.db.pool, id).await?;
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
    let filter = CleanupHistoryFilter {
        cursor: query.cursor,
        state: query.state.as_deref(),
        from: query.from,
        to: query.to,
    };
    let rows =
        history_mapper::list_cleanup_history(&state.jobs.mirror.db.pool, &filter, fetch).await?;
    let (rows, pagination) = into_page(rows, limit, |row| row.id);
    Ok(Json(CleanupHistoryPage {
        items: rows.into_iter().map(CleanupHistoryItem::from).collect(),
        pagination,
    }))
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
    let router = router.routes(routes!(get_job, delete_job));
    let router = router.routes(routes!(list_job_files));
    let router = router.routes(routes!(cancel_job));
    let router = router.routes(routes!(retry_job));
    router.routes(routes!(list_cleanup_history))
}

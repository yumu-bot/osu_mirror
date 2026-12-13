//! 管理后台的主动缓存, 强制重新下载与批量操作.
//!
//! 所有操作仅复用现有任务去重与租约机制, 不直接改写 beatmapsets 的索引或文件.

use std::collections::HashSet;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    db::{DbError, PatchSet, SetSource},
    jobs::{error::JobsError, model::CacheState},
};

use super::{
    AppState,
    admin::audit,
    error::WebError,
    model::{ErrorBody, MissingReason},
};

/// 单次批量操作最多处理的谱面集数量.
const BATCH_LIMIT: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BatchAction {
    Cache,
    Disable,
    Restore,
    UpdateEnabled,
}

impl BatchAction {
    fn as_str(self) -> &'static str {
        match self {
            Self::Cache => "cache",
            Self::Disable => "disable",
            Self::Restore => "restore",
            Self::UpdateEnabled => "update_enabled",
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct BatchSetRequest {
    /// 批量动作: cache / disable / restore / update_enabled.
    pub action: BatchAction,
    /// 官方谱面集 ID, 单次最多 100 个.
    pub set_ids: Vec<u32>,
    /// `update_enabled` 动作必填; 其余动作忽略.
    #[serde(default)]
    pub update_enabled: Option<bool>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ActionItem {
    /// 官方谱面集 ID.
    pub set_id: u32,
    /// 该条操作是否成功.
    pub ok: bool,
    /// queued / running / ready / queued_after_running / disabled /
    /// already_disabled / restored / already_enabled / updated / skipped / failed
    pub status: String,
    /// 关联的后台任务; 已缓存或直接修改元数据时省略.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_id: Option<i64>,
    /// 是否复用了已有任务或已有状态.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reused: Option<bool>,
    /// 单条失败原因.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BatchResult {
    pub action: String,
    /// 请求中的谱面集数量.
    pub requested: u64,
    pub succeeded: u64,
    pub failed: u64,
    /// 与请求顺序一致, 每个 set_id 一条结果.
    pub results: Vec<ActionItem>,
}

fn ok_item(set_id: u32, status: &str) -> ActionItem {
    ActionItem {
        set_id,
        ok: true,
        status: status.into(),
        job_id: None,
        reused: None,
        error: None,
    }
}

fn job_item(set_id: u32, status: &str, job_id: i64, reused: bool) -> ActionItem {
    ActionItem {
        set_id,
        ok: true,
        status: status.into(),
        job_id: Some(job_id),
        reused: Some(reused),
        error: None,
    }
}

fn failed_item(set_id: u32, status: &str, error: String) -> ActionItem {
    ActionItem {
        set_id,
        ok: false,
        status: status.into(),
        job_id: None,
        reused: None,
        error: Some(error),
    }
}

/// 单条失败也写入现有 admin_events, 便于操作历史排查批量中的部分失败.
async fn audit_failure(state: &AppState, action: &str, set_id: u32, detail: &str) {
    if let Err(error) = state
        .jobs
        .mirror
        .db
        .record_admin_event(
            action,
            "beatmapset",
            Some(set_id as i64),
            "failed",
            Some(detail),
        )
        .await
    {
        tracing::warn!(%error, "admin action audit failed");
    }
}

fn job_item_error(error: &JobsError) -> String {
    match error {
        JobsError::Invalid(message) => message.clone(),
        JobsError::Db(DbError::SetDisabled(_)) => "beatmapset is disabled".into(),
        JobsError::Db(DbError::SetNotFound(_)) => "beatmapset not found".into(),
        JobsError::Db(DbError::QueueFull) => "job queue is full".into(),
        other => {
            tracing::warn!(error = %other, "admin batch action failed");
            "action failed".into()
        }
    }
}

fn db_item_error(error: &DbError) -> String {
    match error {
        DbError::SetDisabled(_) => "beatmapset is disabled".into(),
        DbError::SetNotFound(_) => "beatmapset not found".into(),
        other => {
            tracing::warn!(error = %other, "admin batch action failed");
            "database error".into()
        }
    }
}

fn action_error(error: JobsError) -> WebError {
    match error {
        JobsError::Invalid(message) if message.contains("disabled") => WebError::Conflict(message),
        JobsError::Invalid(message) if message.contains("not collected") => {
            WebError::not_found(MissingReason::Missing)
        }
        JobsError::Invalid(message) => WebError::BadRequest(message),
        other => other.into(),
    }
}

/// 主动缓存指定谱面集; 已就绪时直接返回, 不重复投递.
#[utoipa::path(
    post,
    path = "/api/admin/beatmapsets/{id}/cache",
    tag = "admin",
    params(("id" = u32, Path, description = "beatmapset id")),
    responses(
        (status = 200, description = "已缓存, 未创建新任务", body = ActionItem),
        (status = 202, description = "已提交缓存任务", body = ActionItem),
        (status = 400, body = ErrorBody),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 503, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn cache_beatmapset(
    State(state): State<AppState>,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<ActionItem>), WebError> {
    if id == 0 {
        return Err(WebError::BadRequest("invalid set id".into()));
    }
    if let Some(set) = state.jobs.mirror.db.get_set_by_official(id as i64).await? {
        if set.is_disabled() {
            return Err(WebError::Conflict("beatmapset is disabled".into()));
        }
        // 已就绪时缓存是幂等 no-op, 不应被 upload 的官方覆盖保护拦截.
        if !set.ready && set.source == SetSource::Upload && !set.update_enabled {
            return Err(WebError::Conflict("upload update disabled".into()));
        }
    }

    let outcome = state.jobs.cache_set(id).await.map_err(action_error)?;
    audit(&state, "cache_set", "beatmapset", Some(outcome.set_id)).await;
    let queued = outcome.job_id.is_some();
    let status = match outcome.state {
        CacheState::Queued => "queued",
        CacheState::Ready => "ready",
    };
    let item = match outcome.job_id {
        Some(job_id) => job_item(id, status, job_id, outcome.reused),
        None => ActionItem {
            reused: Some(outcome.reused),
            ..ok_item(id, status)
        },
    };
    let code = if queued {
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    };
    Ok((code, Json(item)))
}

/// 强制重新下载指定谱面集; 不清空 ready, 不提前删除旧文件, 并保留 upload 发布保护.
#[utoipa::path(
    post,
    path = "/api/admin/beatmapsets/{id}/redownload",
    tag = "admin",
    params(("id" = u32, Path, description = "beatmapset id")),
    responses(
        (status = 202, description = "已提交强制重新下载任务", body = ActionItem),
        (status = 400, body = ErrorBody),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 503, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn redownload_beatmapset(
    State(state): State<AppState>,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<ActionItem>), WebError> {
    let set = state
        .jobs
        .mirror
        .db
        .get_set_by_official(id as i64)
        .await?
        .ok_or_else(|| WebError::not_found(MissingReason::Missing))?;
    if set.is_disabled() {
        return Err(WebError::Conflict("beatmapset is disabled".into()));
    }
    if set.source == SetSource::Upload && !set.update_enabled {
        return Err(WebError::Conflict("upload update disabled".into()));
    }

    let outcome = state
        .jobs
        .force_redownload(id)
        .await
        .map_err(action_error)?;
    audit(&state, "redownload_set", "beatmapset", Some(outcome.set_id)).await;
    Ok((
        StatusCode::ACCEPTED,
        Json(job_item(
            id,
            &outcome.status,
            outcome.job_id,
            outcome.reused,
        )),
    ))
}

/// 批量缓存, 禁用, 恢复或开关自动更新; 单次最多 100 个并逐条返回结果.
#[utoipa::path(
    post,
    path = "/api/admin/beatmapsets/batch",
    tag = "admin",
    request_body = BatchSetRequest,
    responses(
        (status = 200, description = "逐条返回处理结果", body = BatchResult),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn batch_beatmapsets(
    State(state): State<AppState>,
    Json(body): Json<BatchSetRequest>,
) -> Result<Json<BatchResult>, WebError> {
    Ok(Json(run_batch(&state, body).await?))
}

async fn run_batch(state: &AppState, body: BatchSetRequest) -> Result<BatchResult, WebError> {
    if body.set_ids.is_empty() {
        return Err(WebError::BadRequest("set_ids must not be empty".into()));
    }
    if body.set_ids.len() > BATCH_LIMIT {
        return Err(WebError::BadRequest(format!(
            "at most {BATCH_LIMIT} set ids per request"
        )));
    }
    let action = body.action;
    let update_enabled = match (action, body.update_enabled) {
        (BatchAction::UpdateEnabled, None) => {
            return Err(WebError::BadRequest(
                "update_enabled is required for update_enabled action".into(),
            ));
        }
        (_, value) => value.unwrap_or(false),
    };

    let requested = body.set_ids.len() as u64;
    let mut seen = HashSet::with_capacity(body.set_ids.len());
    let mut results = Vec::with_capacity(body.set_ids.len());
    for set_id in body.set_ids {
        if set_id == 0 {
            results.push(failed_item(set_id, "failed", "invalid set id".into()));
            continue;
        }
        if !seen.insert(set_id) {
            results.push(failed_item(
                set_id,
                "skipped",
                "duplicate set id in request".into(),
            ));
            continue;
        }
        let item = match action {
            BatchAction::Cache => cache_item(state, set_id).await,
            BatchAction::Disable => disable_item(state, set_id).await,
            BatchAction::Restore => restore_item(state, set_id).await,
            BatchAction::UpdateEnabled => update_item(state, set_id, update_enabled).await,
        };
        results.push(item);
    }
    let succeeded = results.iter().filter(|item| item.ok).count() as u64;
    Ok(BatchResult {
        action: action.as_str().into(),
        requested,
        succeeded,
        failed: requested - succeeded,
        results,
    })
}

async fn cache_item(state: &AppState, set_id: u32) -> ActionItem {
    match state.jobs.cache_set(set_id).await {
        Ok(outcome) => {
            audit(state, "cache_set", "beatmapset", Some(outcome.set_id)).await;
            let status = outcome.state.as_str();
            match outcome.job_id {
                Some(job_id) => job_item(set_id, status, job_id, outcome.reused),
                None => ActionItem {
                    reused: Some(outcome.reused),
                    ..ok_item(set_id, status)
                },
            }
        }
        Err(error) => {
            let detail = job_item_error(&error);
            audit_failure(state, "cache_set", set_id, &detail).await;
            failed_item(set_id, "failed", detail)
        }
    }
}

async fn disable_item(state: &AppState, set_id: u32) -> ActionItem {
    let db = &state.jobs.mirror.db;
    let row = match db.get_set_by_official(set_id as i64).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            audit_failure(state, "delete_set", set_id, "beatmapset not found").await;
            return failed_item(set_id, "failed", "beatmapset not found".into());
        }
        Err(error) => {
            let detail = db_item_error(&error);
            audit_failure(state, "delete_set", set_id, &detail).await;
            return failed_item(set_id, "failed", detail);
        }
    };
    let was_disabled = row.is_disabled();
    match db.disable_set(row.id, "admin batch disable").await {
        Ok(_) => {
            audit(state, "delete_set", "beatmapset", Some(row.id)).await;
            ok_item(
                set_id,
                if was_disabled {
                    "already_disabled"
                } else {
                    "disabled"
                },
            )
        }
        Err(error) => {
            let detail = db_item_error(&error);
            audit_failure(state, "delete_set", set_id, &detail).await;
            failed_item(set_id, "failed", detail)
        }
    }
}

async fn restore_item(state: &AppState, set_id: u32) -> ActionItem {
    let db = &state.jobs.mirror.db;
    let row = match db.get_set_by_official(set_id as i64).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            audit_failure(state, "restore_set", set_id, "beatmapset not found").await;
            return failed_item(set_id, "failed", "beatmapset not found".into());
        }
        Err(error) => {
            let detail = db_item_error(&error);
            audit_failure(state, "restore_set", set_id, &detail).await;
            return failed_item(set_id, "failed", detail);
        }
    };
    let was_disabled = row.is_disabled();
    match db.restore_set(row.id).await {
        Ok(_) => {
            audit(state, "restore_set", "beatmapset", Some(row.id)).await;
            ok_item(
                set_id,
                if was_disabled {
                    "restored"
                } else {
                    "already_enabled"
                },
            )
        }
        Err(error) => {
            let detail = db_item_error(&error);
            audit_failure(state, "restore_set", set_id, &detail).await;
            failed_item(set_id, "failed", detail)
        }
    }
}

async fn update_item(state: &AppState, set_id: u32, update_enabled: bool) -> ActionItem {
    let db = &state.jobs.mirror.db;
    let row = match db.get_set_by_official(set_id as i64).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            audit_failure(state, "patch_set", set_id, "beatmapset not found").await;
            return failed_item(set_id, "failed", "beatmapset not found".into());
        }
        Err(error) => {
            let detail = db_item_error(&error);
            audit_failure(state, "patch_set", set_id, &detail).await;
            return failed_item(set_id, "failed", detail);
        }
    };
    let unchanged = row.update_enabled == update_enabled;
    let patch = PatchSet {
        update_enabled: Some(update_enabled),
        ..Default::default()
    };
    match db.patch_set(row.id, &patch).await {
        Ok(_) => {
            audit(state, "patch_set", "beatmapset", Some(row.id)).await;
            ok_item(set_id, if unchanged { "unchanged" } else { "updated" })
        }
        Err(error) => {
            let detail = db_item_error(&error);
            audit_failure(state, "patch_set", set_id, &detail).await;
            failed_item(set_id, "failed", detail)
        }
    }
}

pub(super) fn router() -> OpenApiRouter<super::AppState> {
    OpenApiRouter::new()
        .routes(routes!(cache_beatmapset))
        .routes(routes!(redownload_beatmapset))
        .routes(routes!(batch_beatmapsets))
}

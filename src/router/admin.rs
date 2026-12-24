use std::{
    net::SocketAddr,
    sync::atomic::{AtomicU64, Ordering},
};

use axum::{
    Json,
    extract::{ConnectInfo, Path, Query, Request, State},
    http::StatusCode,
    middleware::Next,
    response::Response,
};
use futures::StreamExt;
use time::{Duration as LeaseDuration, OffsetDateTime};
use tokio::io::AsyncWriteExt;

use crate::{
    db::{JobKind, JobSpec, ManagedCategory, PatchSet},
    http_client::OsuCookie,
    jobs::error::JobsError,
    mapper::public as public_mapper,
};

use super::{
    AppState, RequestId, auth_blocked, authenticate, client_ip, error::WebError, model::*,
};

static UPLOAD_SEQ: AtomicU64 = AtomicU64::new(0);

pub async fn guard(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Result<Response, WebError> {
    let ip = client_ip(request.headers(), peer);
    let ok = match authenticate(&state, ip, request.headers()) {
        Ok(ok) => ok,
        Err(wait) => return Ok(auth_blocked(wait)),
    };
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let request_id = request
        .extensions()
        .get::<RequestId>()
        .map_or_else(|| "unknown".to_owned(), |id| id.0.clone());
    if !ok {
        tracing::warn!(
            request_id = %request_id,
            method = %method,
            path = %path,
            "admin authorization failed"
        );
        let detail = format!("unauthorized request_id={request_id}");
        audit_with(
            &state,
            "auth",
            "admin",
            None,
            "failed",
            Some(detail.as_str()),
        )
        .await;
        return Err(WebError::Unauthorized);
    }
    let response = next.run(request).await;
    let status = response.status();
    if status.is_client_error() || status.is_server_error() {
        tracing::warn!(
            request_id = %request_id,
            method = %method,
            path = %path,
            status = status.as_u16(),
            "admin request failed"
        );
        let action = format!("{method} {path}");
        let detail = format!("status={} request_id={request_id}", status.as_u16());
        audit_with(
            &state,
            &action,
            "admin_request",
            None,
            "failed",
            Some(detail.as_str()),
        )
        .await;
    }
    Ok(response)
}

async fn audit_with(
    state: &AppState,
    action: &str,
    object_type: &str,
    object_id: Option<i64>,
    result: &str,
    detail: Option<&str>,
) {
    if let Err(error) = state
        .jobs
        .mirror
        .db
        .record_admin_event(action, object_type, object_id, result, detail)
        .await
    {
        tracing::warn!(%error, "admin event record failed");
    }
}

pub(super) async fn audit(
    state: &AppState,
    action: &str,
    object_type: &str,
    object_id: Option<i64>,
) {
    audit_with(state, action, object_type, object_id, "ok", None).await;
}

/// 修改谱面集的元数据覆盖值和更新设置.
#[utoipa::path(
    patch,
    path = "/api/admin/beatmapsets/{id}",
    tag = "admin",
    params(("id" = u32, Path, description = "beatmapset id")),
    request_body = PatchBeatmapset,
    responses(
        (status = 200, body = AdminBeatmapsetInfo),
        (status = 404, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn patch_beatmapset(
    State(state): State<AppState>,
    Path(id): Path<u32>,
    Json(body): Json<PatchBeatmapset>,
) -> Result<Json<AdminBeatmapsetInfo>, WebError> {
    let db = &state.jobs.mirror.db;
    let Some(row) = db.get_set_by_official(id as i64).await? else {
        return Err(WebError::not_found(MissingReason::Missing));
    };
    let patched = db
        .patch_set(
            row.id,
            &PatchSet {
                title_override: body.title_override,
                artist_override: body.artist_override,
                creator_override: body.creator_override,
                update_enabled: body.update_enabled,
            },
        )
        .await?;
    let ((), beatmaps) = tokio::join!(
        audit(&state, "patch_set", "beatmapset", Some(row.id)),
        public_mapper::set_beatmaps_with_stars(&db.pool, row.id, super::stars::ALGORITHM)
    );
    let beatmaps = beatmaps?;
    Ok(Json(AdminBeatmapsetInfo::from_rows(patched, beatmaps)))
}

/// 禁用或永久删除指定谱面集.
#[utoipa::path(
    delete,
    path = "/api/admin/beatmapsets/{id}",
    tag = "admin",
    params(DeleteSetQuery, ("id" = u32, Path, description = "beatmapset id")),
    responses(
        (status = 204),
        (status = 404, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn delete_beatmapset(
    State(state): State<AppState>,
    Path(id): Path<u32>,
    Query(query): Query<DeleteSetQuery>,
) -> Result<StatusCode, WebError> {
    let mirror = &state.jobs.mirror;
    let Some(row) = mirror.db.get_set_by_official(id as i64).await? else {
        return Err(WebError::not_found(MissingReason::Missing));
    };
    let action = if query.hard == Some(true) {
        mirror.purge_set(row.id).await?;
        "purge_set"
    } else {
        mirror.disable_set(row.id, "admin delete").await?;
        "delete_set"
    };
    audit(&state, action, "beatmapset", Some(row.id)).await;
    Ok(StatusCode::NO_CONTENT)
}

/// 恢复已禁用的谱面集.
#[utoipa::path(
    post,
    path = "/api/admin/beatmapsets/{id}/restore",
    tag = "admin",
    params(("id" = u32, Path, description = "beatmapset id")),
    responses(
        (status = 200, body = AdminBeatmapsetInfo),
        (status = 404, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn restore_beatmapset(
    State(state): State<AppState>,
    Path(id): Path<u32>,
) -> Result<Json<AdminBeatmapsetInfo>, WebError> {
    let db = &state.jobs.mirror.db;
    let Some(row) = db.get_set_by_official(id as i64).await? else {
        return Err(WebError::not_found(MissingReason::Missing));
    };
    let restored = db.restore_set(row.id).await?;
    let ((), beatmaps) = tokio::join!(
        audit(&state, "restore_set", "beatmapset", Some(row.id)),
        public_mapper::set_beatmaps_with_stars(&db.pool, row.id, super::stars::ALGORITHM)
    );
    let beatmaps = beatmaps?;
    Ok(Json(AdminBeatmapsetInfo::from_rows(restored, beatmaps)))
}

/// 提交指定谱面集的更新检查任务.
#[utoipa::path(
    post,
    path = "/api/admin/beatmapsets/{id}/check",
    tag = "admin",
    params(("id" = u32, Path, description = "beatmapset id")),
    responses(
        (status = 202, body = CheckAccepted),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn check_beatmapset(
    State(state): State<AppState>,
    Path(id): Path<u32>,
) -> Result<(StatusCode, Json<CheckAccepted>), WebError> {
    let Some(row) = state.jobs.mirror.db.get_set_by_official(id as i64).await? else {
        return Err(WebError::not_found(MissingReason::Missing));
    };
    if row.is_disabled() {
        return Err(WebError::Conflict("beatmapset is disabled".into()));
    }
    let outcome = state.jobs.check_now(id).await?;
    audit(&state, "check_set", "beatmapset", Some(row.id)).await;
    Ok((
        StatusCode::ACCEPTED,
        Json(CheckAccepted {
            job_id: outcome.job_id,
            reused: outcome.reused,
        }),
    ))
}

/// 上传 .osz 文件并提交谱面集导入任务.
#[utoipa::path(
    post,
    path = "/api/admin/uploads",
    tag = "admin",
    params(UploadQuery),
    request_body(content_type = "application/octet-stream", description = ".osz bytes"),
    responses(
        (status = 202, body = UploadAccepted),
        (status = 400, body = ErrorBody),
        (status = 409, body = ErrorBody),
        (status = 413, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn upload_package(
    State(state): State<AppState>,
    Query(query): Query<UploadQuery>,
    request: Request,
) -> Result<(StatusCode, Json<UploadAccepted>), WebError> {
    let jobs = &state.jobs;
    let db = &jobs.mirror.db;
    let set_id = query.set_id;
    if set_id == 0 {
        return Err(WebError::BadRequest("invalid set id".into()));
    }
    if let Some(row) = db.get_set_by_official(set_id as i64).await?
        && row.is_disabled()
    {
        return Err(WebError::Conflict("beatmapset is disabled".into()));
    }

    let limit = jobs
        .config
        .web
        .body_limit
        .min(jobs.config.storage.max_package_bytes);
    let retention = LeaseDuration::seconds(jobs.config.cleanup.staging_seconds as i64);
    let seq = UPLOAD_SEQ.fetch_add(1, Ordering::Relaxed);
    let rel_path = format!(
        "staging/upload/{set_id}-{}-{seq}.osz",
        OffsetDateTime::now_utc().unix_timestamp_nanos(),
    );
    let record = db
        .plan_managed_file(
            &rel_path,
            ManagedCategory::Staging,
            None,
            Some(OffsetDateTime::now_utc() + retention),
        )
        .await?;
    let path = jobs.mirror.storage.path(&rel_path)?;
    jobs.mirror.storage.ensure_safe(&path).await?;

    let written = match write_upload(&path, request, limit).await {
        Ok(written) => written,
        Err((err, reason)) => {
            // create_new 失败时路径可能已有文件, 保留登记记录交由对账处理.
            tracing::warn!(record_id = record.id, reason, "upload write failed");
            return Err(err);
        }
    };
    db.mark_managed_present(record.id, written as i64).await?;
    match jobs.submit_upload(set_id, &rel_path).await {
        Ok(outcome) => {
            audit(&state, "upload", "beatmapset", Some(set_id as i64)).await;
            Ok((
                StatusCode::ACCEPTED,
                Json(UploadAccepted {
                    job_id: outcome.job_id,
                    set_id,
                    reused: outcome.reused,
                }),
            ))
        }
        Err(err) => {
            if matches!(&err, JobsError::UploadConflict(_)) {
                discard_upload(&state, record.id, &path).await;
            } else {
                // 保留 present 状态和到期时间供清理任务回收, 避免影响可能已登记的任务.
                tracing::warn!(record_id = record.id, error = %err, "upload submission failed");
            }
            Err(err.into())
        }
    }
}

async fn discard_upload(state: &AppState, record_id: i64, path: &std::path::Path) {
    match tokio::fs::remove_file(path).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(%error, record_id, "upload cleanup deferred");
            return;
        }
    }
    if let Err(error) = state.jobs.mirror.db.mark_managed_deleted(record_id).await {
        tracing::warn!(%error, record_id, "upload cleanup status update failed");
    }
}

async fn write_upload(
    path: &std::path::Path,
    request: Request,
    limit: u64,
) -> Result<u64, (WebError, &'static str)> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(|err| {
            tracing::error!(%err, "upload directory creation failed");
            (WebError::Internal, "upload directory creation failed")
        })?;
    }
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .await
        .map_err(|err| {
            tracing::error!(%err, "upload file creation failed");
            (WebError::Internal, "upload file creation failed")
        })?;
    let mut body = request.into_body().into_data_stream();
    let mut written: u64 = 0;
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|_| {
            (
                WebError::BadRequest("upload stream failed".into()),
                "upload stream failed",
            )
        })?;
        if chunk.is_empty() {
            continue;
        }
        written = written.saturating_add(chunk.len() as u64);
        if written > limit {
            return Err((WebError::PayloadTooLarge, "upload exceeds size limit"));
        }
        file.write_all(&chunk).await.map_err(|err| {
            tracing::error!(%err, "upload write failed");
            (WebError::Internal, "upload write failed")
        })?;
    }
    if written == 0 {
        return Err((WebError::BadRequest("empty upload".into()), "empty upload"));
    }
    file.flush().await.map_err(|err| {
        tracing::error!(%err, "upload flush failed");
        (WebError::Internal, "upload flush failed")
    })?;
    file.sync_data().await.map_err(|err| {
        tracing::error!(%err, "upload sync failed");
        (WebError::Internal, "upload sync failed")
    })?;
    Ok(written)
}

/// 添加下载账号并设置每日下载限额.
#[utoipa::path(
    post,
    path = "/api/admin/accounts",
    tag = "admin",
    request_body = AccountCreate,
    responses(
        (status = 201, body = AccountInfo),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn create_account(
    State(state): State<AppState>,
    Json(body): Json<AccountCreate>,
) -> Result<(StatusCode, Json<AccountInfo>), WebError> {
    if body.name.trim().is_empty() || body.name.len() > 128 {
        return Err(WebError::BadRequest("invalid account name".into()));
    }
    if body.session.is_empty() {
        return Err(WebError::BadRequest("session is required".into()));
    }
    OsuCookie::from_session(body.session.as_bytes())
        .map_err(|_| WebError::BadRequest("invalid session".into()))?;
    if body.daily_limit <= 0 {
        return Err(WebError::BadRequest("invalid daily limit".into()));
    }
    let row = state
        .jobs
        .mirror
        .db
        .create_account(&body.name, body.session.as_bytes(), body.daily_limit)
        .await?;
    audit(&state, "account_create", "account", Some(row.id)).await;
    Ok((StatusCode::CREATED, Json(AccountInfo::from_row(row))))
}

/// 修改下载账号的会话凭据, 每日下载限额或启用状态.
#[utoipa::path(
    patch,
    path = "/api/admin/accounts/{id}",
    tag = "admin",
    params(("id" = i64, Path, description = "account id")),
    request_body = AccountUpdate,
    responses(
        (status = 200, body = AccountInfo),
        (status = 400, body = ErrorBody),
        (status = 404, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn update_account(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<AccountUpdate>,
) -> Result<Json<AccountInfo>, WebError> {
    let db = &state.jobs.mirror.db;
    if body.session.as_deref().is_some_and(str::is_empty) {
        return Err(WebError::BadRequest("session is required".into()));
    }
    if let Some(session) = body.session.as_deref() {
        OsuCookie::from_session(session.as_bytes())
            .map_err(|_| WebError::BadRequest("invalid session".into()))?;
    }
    if body.daily_limit.is_some_and(|l| l <= 0) {
        return Err(WebError::BadRequest("invalid daily limit".into()));
    }
    if let Some(session) = body.session.as_deref() {
        db.set_account_session(id, session.as_bytes()).await?;
    }
    if body.daily_limit.is_some() || body.enabled.is_some() {
        db.update_account(id, body.daily_limit, body.enabled)
            .await?;
    }
    let row = db
        .get_account(id)
        .await?
        .ok_or_else(|| WebError::not_found(MissingReason::Missing))?;
    audit(&state, "account_update", "account", Some(row.id)).await;
    Ok(Json(AccountInfo::from_row(row)))
}

/// 删除指定下载账号.
#[utoipa::path(
    delete,
    path = "/api/admin/accounts/{id}",
    tag = "admin",
    params(("id" = i64, Path, description = "account id")),
    responses(
        (status = 204),
        (status = 404, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn delete_account(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, WebError> {
    state.jobs.mirror.db.delete_account(id).await?;
    audit(&state, "account_delete", "account", Some(id)).await;
    Ok(StatusCode::NO_CONTENT)
}

/// 提交清理任务并返回任务 ID.
#[utoipa::path(
    post,
    path = "/api/admin/cleanup",
    tag = "admin",
    responses(
        (status = 202, body = CheckAccepted),
        (status = 503, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn start_cleanup(
    State(state): State<AppState>,
) -> Result<(StatusCode, Json<CheckAccepted>), WebError> {
    let outcome = state
        .jobs
        .mirror
        .db
        .enqueue_job(&JobSpec::new(JobKind::Cleanup, "cleanup", None))
        .await?;
    audit(&state, "cleanup", "job", Some(outcome.job_id)).await;
    Ok((
        StatusCode::ACCEPTED,
        Json(CheckAccepted {
            job_id: outcome.job_id,
            reused: outcome.reused,
        }),
    ))
}

/// 查询清理任务的状态和清理报告.
#[utoipa::path(
    get,
    path = "/api/admin/cleanup/{id}",
    tag = "admin",
    params(("id" = i64, Path, description = "cleanup job id")),
    responses(
        (status = 200, body = CleanupJobStatus),
        (status = 404, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn get_cleanup(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<CleanupJobStatus>, WebError> {
    let mut row = state
        .jobs
        .mirror
        .db
        .job(id)
        .await?
        .filter(|r| r.kind == JobKind::Cleanup)
        .ok_or_else(|| WebError::not_found(MissingReason::Missing))?;
    let report = row
        .metadata
        .as_object_mut()
        .and_then(|obj| obj.remove("cleanup_report"))
        .and_then(|v| serde_json::from_value::<CleanupReport>(v).ok());
    Ok(Json(CleanupJobStatus {
        job_id: row.id,
        state: job_state_str(row.state).into(),
        report,
    }))
}

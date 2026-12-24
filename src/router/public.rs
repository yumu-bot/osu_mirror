use std::sync::Arc;

use axum::{
    Extension, Json,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use sha2::{Digest, Sha256};
use time::{Duration as LeaseDuration, OffsetDateTime};

use crate::{
    db::{ApiQueryState, BeatmapsetRow, DbError, JobKind, JobRow, JobState},
    jobs::Jobs,
    mapper::public as public_mapper,
    mirror::{CacheAccess, error::MirrorError, model::ResourceKind},
    storage::archive::Archive,
};

use super::{
    AppState, PackEntry,
    download::{DownloadMeta, DownloadSource, ReadGuard, stream_response},
    error::WebError,
    model::*,
};

/// 获取指定谱面集的详细信息和谱面列表.
#[utoipa::path(
    get,
    path = "/api/beatmapsets/{id}",
    tag = "public",
    params(("id" = u32, Path, description = "beatmapset id")),
    responses(
        (status = 200, body = BeatmapsetInfo),
        (status = 400, description = "路径参数非法"),
        (status = 404, description = "未就绪时附带活跃任务的 job_id, 可通过 /api/jobs/{id} 查询", body = ErrorBody),
        (status = 429, description = "请求过于频繁, 按 Retry-After 重试", body = ErrorBody),
        (status = 503, body = ErrorBody),
    )
)]
pub async fn get_beatmapset(
    State(state): State<AppState>,
    Extension(access): Extension<CacheAccess>,
    Path(id): Path<u32>,
) -> Result<Json<BeatmapsetInfo>, WebError> {
    let mirror = &state.jobs.mirror;
    let row = match mirror.request_set(id, access).await {
        Ok(set) => set,
        Err(MirrorError::Unavailable) => {
            return Err(classify_set_unavailable(&state.jobs, id).await);
        }
        Err(err) => return Err(err.into()),
    };
    let beatmaps =
        public_mapper::set_beatmaps_with_stars(&mirror.db.pool, row.id, super::stars::ALGORITHM)
            .await?;
    Ok(Json(BeatmapsetInfo::from_rows(row, beatmaps)))
}

/// 按谱面集 ID 下载 .osz 文件, 可选择是否包含视频.
#[utoipa::path(
    get,
    path = "/api/beatmapsets/{id}/download",
    tag = "public",
    params(("id" = u32, Path, description = "beatmapset id"), VideoQuery),
    responses(
        (status = 200, description = "完整 .osz 流; HEAD 返回相同头部且无正文"),
        (status = 206, description = "单 Range 部分内容, 带 Content-Range"),
        (status = 304, description = "If-None-Match 命中, 无正文"),
        (status = 400, description = "video 参数非法"),
        (status = 404, description = "未就绪时附带活跃任务的 job_id, 可通过 /api/jobs/{id} 查询", body = ErrorBody),
        (status = 416, description = "Range 不可满足, 带 Content-Range: bytes */总大小"),
        (status = 429, description = "请求过于频繁, 按 Retry-After 重试", body = ErrorBody),
        (status = 503, body = ErrorBody),
    )
)]
pub async fn download_set(
    State(state): State<AppState>,
    Extension(access): Extension<CacheAccess>,
    Path(id): Path<u32>,
    Query(query): Query<VideoQuery>,
    request: Request,
) -> Result<Response, WebError> {
    let head_only = *request.method() == Method::HEAD;
    let video = query.video.unwrap_or(true);
    let mirror = &state.jobs.mirror;
    let set = match mirror.request_set(id, access).await {
        Ok(set) => set,
        Err(MirrorError::Unavailable) => {
            return Err(classify_set_unavailable(&state.jobs, id).await);
        }
        Err(err) => return Err(err.into()),
    };
    let ttl = lease_ttl(&state.jobs);
    let guard =
        ReadGuard::begin(mirror, ttl, state.shutdown.clone(), state.cleanup.clone()).await?;
    let archive = match mirror.archive(guard.token(), id, video, ttl).await {
        Ok(archive) => archive,
        Err(MirrorError::Unavailable) => {
            guard.finish().await;
            return Err(classify_set_unavailable(&state.jobs, id).await);
        }
        Err(err) => {
            guard.finish().await;
            return Err(err.into());
        }
    };
    serve_archive(
        archive,
        &set_filename(&set),
        head_only,
        request.headers(),
        guard,
        &state,
    )
    .await
}

/// 按谱面 ID 下载其所属谱面集的 .osz 文件, 可选择是否包含视频.
#[utoipa::path(
    get,
    path = "/api/beatmaps/{id}/download",
    tag = "public",
    params(("id" = u32, Path, description = "beatmap id"), VideoQuery),
    responses(
        (status = 200, description = "完整 .osz 流; HEAD 返回相同头部且无正文"),
        (status = 206, description = "单 Range 部分内容, 带 Content-Range"),
        (status = 304, description = "If-None-Match 命中, 无正文"),
        (status = 400, description = "video 参数非法"),
        (status = 404, description = "未就绪时附带活跃任务的 job_id, 可通过 /api/jobs/{id} 查询", body = ErrorBody),
        (status = 416, description = "Range 不可满足, 带 Content-Range: bytes */总大小"),
        (status = 429, description = "请求过于频繁, 按 Retry-After 重试", body = ErrorBody),
        (status = 503, body = ErrorBody),
    )
)]
pub async fn download_beatmap(
    State(state): State<AppState>,
    Extension(access): Extension<CacheAccess>,
    Path(id): Path<u32>,
    Query(query): Query<VideoQuery>,
    request: Request,
) -> Result<Response, WebError> {
    let head_only = *request.method() == Method::HEAD;
    let video = query.video.unwrap_or(true);
    let mirror = &state.jobs.mirror;
    let set = match mirror.request_beatmap(id, access).await {
        Ok(set) => set,
        Err(MirrorError::Unavailable) => {
            return Err(classify_beatmap_unavailable(&state.jobs, id, ResourceLookup::Any).await);
        }
        Err(err) => return Err(err.into()),
    };
    let official_id = u32::try_from(set.official_set_id).map_err(|_| WebError::Internal)?;
    let ttl = lease_ttl(&state.jobs);
    let guard =
        ReadGuard::begin(mirror, ttl, state.shutdown.clone(), state.cleanup.clone()).await?;
    let archive = match mirror.archive(guard.token(), official_id, video, ttl).await {
        Ok(archive) => archive,
        Err(MirrorError::Unavailable) => {
            guard.finish().await;
            return Err(classify_beatmap_unavailable(&state.jobs, id, ResourceLookup::Any).await);
        }
        Err(err) => {
            guard.finish().await;
            return Err(err.into());
        }
    };
    serve_archive(
        archive,
        &set_filename(&set),
        head_only,
        request.headers(),
        guard,
        &state,
    )
    .await
}

/// 将指定的谱面集组合成下载包并返回下载地址.
#[utoipa::path(
    post,
    path = "/api/packs",
    tag = "public",
    request_body = PackRequest,
    responses(
        (status = 200, body = PackDescription),
        (status = 400, body = ErrorBody),
        (status = 404, description = "未就绪时附带活跃任务的 job_id, 可通过 /api/jobs/{id} 查询", body = ErrorBody),
        (status = 429, description = "请求过于频繁, 按 Retry-After 重试", body = ErrorBody),
        (status = 503, body = ErrorBody),
    )
)]
pub async fn create_pack(
    State(state): State<AppState>,
    Extension(access): Extension<CacheAccess>,
    Json(body): Json<PackRequest>,
) -> Result<Json<PackDescription>, WebError> {
    let mirror = &state.jobs.mirror;
    let video = body.video.unwrap_or(true);
    let mut ids = body.set_ids;
    if ids.is_empty() || ids.len() > mirror.storage.limits.batch_count {
        return Err(WebError::BadRequest("invalid pack member count".into()));
    }
    if ids.contains(&0) {
        return Err(WebError::BadRequest("invalid pack member id".into()));
    }
    ids.sort_unstable();
    if ids.windows(2).any(|w| w[0] == w[1]) {
        return Err(WebError::BadRequest("duplicate pack member".into()));
    }
    let ready = public_mapper::ready_official_set_ids(&mirror.db.pool, &ids).await?;
    let mut missing = Vec::new();
    for &id in &ids {
        if ready.contains(&id) {
            continue;
        }
        if access == CacheAccess::ReadOnly {
            missing.push(id);
            continue;
        }
        match mirror.request_set(id, access).await {
            Ok(_) => {}
            Err(MirrorError::Unavailable) => missing.push(id),
            Err(err) => return Err(err.into()),
        }
    }
    if !missing.is_empty() {
        let (reason, job_id) = match set_missing(&state.jobs, missing[0]).await {
            Ok(Some(found)) => found,
            Ok(None) => (MissingReason::Missing, None),
            Err(err) => return Err(err.into()),
        };
        return Err(WebError::NotFound {
            reason,
            job_id,
            missing_ids: Some(missing),
        });
    }
    let id = pack_id(&ids, video);
    let download_path = format!("/api/packs/{id}/download");
    state
        .packs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            id.clone(),
            PackEntry {
                ids: Arc::from(ids.as_slice()),
                video,
                created: std::time::Instant::now(),
            },
        );
    Ok(Json(PackDescription {
        id,
        set_ids: ids,
        video,
        download_path,
    }))
}

/// 按下载包 ID 下载包含多个谱面集的 ZIP 文件.
#[utoipa::path(
    get,
    path = "/api/packs/{id}/download",
    tag = "public",
    params(("id" = String, Path, description = "pack id")),
    responses(
        (status = 200, description = "完整 .zip 流; HEAD 返回相同头部且无正文"),
        (status = 206, description = "单 Range 部分内容, 带 Content-Range"),
        (status = 304, description = "If-None-Match 命中, 无正文"),
        (status = 404, description = "未就绪时附带活跃任务的 job_id, 可通过 /api/jobs/{id} 查询", body = ErrorBody),
        (status = 416, description = "Range 不可满足, 带 Content-Range: bytes */总大小"),
        (status = 429, description = "请求过于频繁, 按 Retry-After 重试", body = ErrorBody),
        (status = 503, body = ErrorBody),
    )
)]
pub async fn download_pack(
    State(state): State<AppState>,
    Extension(access): Extension<CacheAccess>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, WebError> {
    let head_only = *request.method() == Method::HEAD;
    let Some((ids, video)) = state
        .packs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
    else {
        return Err(WebError::not_found(MissingReason::Missing));
    };
    let mirror = &state.jobs.mirror;
    let ttl = lease_ttl(&state.jobs);
    let guard =
        ReadGuard::begin(mirror, ttl, state.shutdown.clone(), state.cleanup.clone()).await?;
    let archive = match mirror.pack(guard.token(), &ids, access, video, ttl).await {
        Ok(archive) => archive,
        Err(MirrorError::Unavailable) => {
            guard.finish().await;
            return Err(match missing_members(&state.jobs, &ids).await {
                Ok(Some(error)) => error,
                Ok(None) => WebError::Unavailable,
                Err(err) => err.into(),
            });
        }
        Err(err) => {
            guard.finish().await;
            return Err(err.into());
        }
    };
    let filename = format!("osu-pack-{id}.zip");
    serve_archive(
        archive,
        &filename,
        head_only,
        request.headers(),
        guard,
        &state,
    )
    .await
}

/// 下载指定谱面的背景图片.
#[utoipa::path(
    get,
    path = "/api/beatmaps/{id}/background",
    tag = "public",
    params(("id" = u32, Path, description = "beatmap id")),
    responses(
        (status = 200, description = "背景图片; HEAD 返回相同头部且无正文"),
        (status = 206, description = "单 Range 部分内容, 带 Content-Range"),
        (status = 304, description = "If-None-Match 命中, 无正文"),
        (status = 400, description = "路径参数非法"),
        (status = 404, description = "未就绪时附带活跃任务的 job_id, 可通过 /api/jobs/{id} 查询", body = ErrorBody),
        (status = 416, description = "Range 不可满足, 带 Content-Range: bytes */总大小"),
        (status = 429, description = "请求过于频繁, 按 Retry-After 重试", body = ErrorBody),
        (status = 503, body = ErrorBody),
    )
)]
pub async fn download_background(
    State(state): State<AppState>,
    Extension(access): Extension<CacheAccess>,
    Path(id): Path<u32>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, WebError> {
    resource_download(
        &state,
        access,
        id,
        ResourceKind::Background,
        method == Method::HEAD,
        &headers,
    )
    .await
}

/// 下载指定谱面的背景视频.
#[utoipa::path(
    get,
    path = "/api/beatmaps/{id}/video",
    tag = "public",
    params(("id" = u32, Path, description = "beatmap id")),
    responses(
        (status = 200, description = "视频流; HEAD 返回相同头部且无正文"),
        (status = 206, description = "单 Range 部分内容, 带 Content-Range"),
        (status = 304, description = "If-None-Match 命中, 无正文"),
        (status = 400, description = "路径参数非法"),
        (status = 404, description = "未就绪时附带活跃任务的 job_id, 可通过 /api/jobs/{id} 查询", body = ErrorBody),
        (status = 416, description = "Range 不可满足, 带 Content-Range: bytes */总大小"),
        (status = 429, description = "请求过于频繁, 按 Retry-After 重试", body = ErrorBody),
        (status = 503, body = ErrorBody),
    )
)]
pub async fn download_video(
    State(state): State<AppState>,
    Extension(access): Extension<CacheAccess>,
    Path(id): Path<u32>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, WebError> {
    resource_download(
        &state,
        access,
        id,
        ResourceKind::Video,
        method == Method::HEAD,
        &headers,
    )
    .await
}

/// 下载指定谱面的 .osu 文件.
#[utoipa::path(
    get,
    path = "/api/beatmaps/{id}/osu",
    tag = "public",
    params(("id" = u32, Path, description = "beatmap id")),
    responses(
        (status = 200, description = "原始 .osu 字节; HEAD 返回相同头部且无正文"),
        (status = 206, description = "单 Range 部分内容, 带 Content-Range"),
        (status = 304, description = "If-None-Match 命中, 无正文"),
        (status = 400, description = "路径参数非法"),
        (status = 404, description = "未就绪时附带活跃任务的 job_id, 可通过 /api/jobs/{id} 查询", body = ErrorBody),
        (status = 416, description = "Range 不可满足, 带 Content-Range: bytes */总大小"),
        (status = 429, description = "请求过于频繁, 按 Retry-After 重试", body = ErrorBody),
        (status = 503, body = ErrorBody),
    )
)]
pub async fn download_osu(
    State(state): State<AppState>,
    Extension(access): Extension<CacheAccess>,
    Path(id): Path<u32>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, WebError> {
    resource_download(
        &state,
        access,
        id,
        ResourceKind::Osu,
        method == Method::HEAD,
        &headers,
    )
    .await
}

/// 下载指定谱面的音频文件.
#[utoipa::path(
    get,
    path = "/api/beatmaps/{id}/audio",
    tag = "public",
    params(("id" = u32, Path, description = "beatmap id")),
    responses(
        (status = 200, description = "音频文件; HEAD 返回相同头部且无正文"),
        (status = 206, description = "单 Range 部分内容, 带 Content-Range"),
        (status = 304, description = "If-None-Match 命中, 无正文"),
        (status = 400, description = "路径参数非法"),
        (status = 404, description = "未就绪时附带活跃任务的 job_id, 可通过 /api/jobs/{id} 查询", body = ErrorBody),
        (status = 416, description = "Range 不可满足, 带 Content-Range: bytes */总大小"),
        (status = 429, description = "请求过于频繁, 按 Retry-After 重试", body = ErrorBody),
        (status = 503, body = ErrorBody),
    )
)]
pub async fn download_audio(
    State(state): State<AppState>,
    Extension(access): Extension<CacheAccess>,
    Path(id): Path<u32>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, WebError> {
    resource_download(
        &state,
        access,
        id,
        ResourceKind::Audio,
        method == Method::HEAD,
        &headers,
    )
    .await
}

/// 下载指定谱面所属谱面集中的任意文件.
#[utoipa::path(
    get,
    path = "/api/beatmaps/{id}/file/{*name}",
    tag = "public",
    params(
        ("id" = u32, Path, description = "beatmap id"),
        ("*name" = String, Path, description = "谱面集内的相对文件路径 (大小写不敏感)"),
    ),
    responses(
        (status = 200, description = "目标文件; HEAD 返回相同头部且无正文"),
        (status = 206, description = "单 Range 部分内容, 带 Content-Range"),
        (status = 304, description = "If-None-Match 命中, 无正文"),
        (status = 400, description = "路径参数非法"),
        (status = 404, description = "未就绪时附带活跃任务的 job_id, 可通过 /api/jobs/{id} 查询", body = ErrorBody),
        (status = 416, description = "Range 不可满足, 带 Content-Range: bytes */总大小"),
        (status = 429, description = "请求过于频繁, 按 Retry-After 重试", body = ErrorBody),
        (status = 503, body = ErrorBody),
    )
)]
pub async fn download_file(
    State(state): State<AppState>,
    Extension(access): Extension<CacheAccess>,
    Path((id, name)): Path<(u32, String)>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, WebError> {
    let normalized = crate::storage::normalize_path(&name)
        .map_err(|_| WebError::BadRequest("invalid file path".into()))?;
    file_download(
        &state,
        access,
        id,
        &normalized,
        method == Method::HEAD,
        &headers,
    )
    .await
}

/// 查询谱面集准备任务或谱面解析任务的状态.
#[utoipa::path(
    get,
    path = "/api/jobs/{id}",
    tag = "public",
    params(("id" = i64, Path, description = "job id")),
    responses(
        (status = 200, body = JobStatus),
        (status = 400, description = "路径参数非法"),
        (status = 404, body = ErrorBody),
        (status = 429, description = "请求过于频繁, 按 Retry-After 重试", body = ErrorBody),
        (status = 503, body = ErrorBody),
    )
)]
pub async fn get_job(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<JobStatus>, WebError> {
    let row = state
        .jobs
        .mirror
        .db
        .job(id)
        .await?
        .filter(|r| matches!(r.kind, JobKind::PrepareSet | JobKind::ResolveBeatmap))
        .ok_or_else(|| WebError::not_found(MissingReason::Missing))?;
    Ok(Json(JobStatus::from_row(&row)))
}

/// 检查服务是否存活.
#[utoipa::path(
    get,
    path = "/api/health/live",
    tag = "health",
    responses((status = 200, body = HealthStatus))
)]
pub async fn health_live() -> Json<HealthStatus> {
    Json(HealthStatus {
        status: "live".into(),
        database: None,
        storage: None,
    })
}

/// 检查数据库和存储目录是否可用以判断服务是否就绪.
#[utoipa::path(
    get,
    path = "/api/health/ready",
    tag = "health",
    responses(
        (status = 200, body = HealthStatus),
        (status = 503, body = HealthStatus),
    )
)]
pub async fn health_ready(State(state): State<AppState>) -> (StatusCode, Json<HealthStatus>) {
    let (db_res, storage_res) = tokio::join!(
        state.jobs.mirror.db.queued_job_count(),
        tokio::fs::metadata(state.jobs.mirror.storage.root()),
    );
    let database = db_res.is_ok();
    let storage = storage_res.is_ok_and(|m| m.is_dir());
    let ok = database && storage;
    (
        if ok {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        Json(HealthStatus {
            status: if ok { "ready" } else { "not_ready" }.into(),
            database: Some(database),
            storage: Some(storage),
        }),
    )
}

async fn serve_archive(
    archive: Arc<Archive>,
    filename: &str,
    head_only: bool,
    headers: &HeaderMap,
    guard: ReadGuard,
    state: &AppState,
) -> Result<Response, WebError> {
    stream_response(
        Arc::new(DownloadSource::Archive(archive)),
        DownloadMeta {
            filename,
            content_type: if filename.ends_with(".osz") {
                "application/octet-stream"
            } else {
                "application/zip"
            },
        },
        head_only,
        headers,
        guard,
        state.shutdown.clone(),
    )
    .await
}

async fn resource_download(
    state: &AppState,
    access: CacheAccess,
    beatmap_id: u32,
    kind: ResourceKind,
    head_only: bool,
    headers: &HeaderMap,
) -> Result<Response, WebError> {
    let mirror = &state.jobs.mirror;
    if let Err(err) = mirror.request_beatmap(beatmap_id, access).await {
        return Err(match err {
            MirrorError::Unavailable => {
                classify_beatmap_unavailable(&state.jobs, beatmap_id, ResourceLookup::Kind(kind))
                    .await
            }
            other => other.into(),
        });
    }
    let ttl = lease_ttl(&state.jobs);
    let guard =
        ReadGuard::begin(mirror, ttl, state.shutdown.clone(), state.cleanup.clone()).await?;
    let file = match mirror.resource(guard.token(), beatmap_id, kind, ttl).await {
        Ok(file) => file,
        Err(MirrorError::Unavailable) => {
            guard.finish().await;
            return Err(classify_beatmap_unavailable(
                &state.jobs,
                beatmap_id,
                ResourceLookup::Kind(kind),
            )
            .await);
        }
        Err(err) => {
            guard.finish().await;
            return Err(err.into());
        }
    };
    let name = file.name.rsplit('/').next().unwrap_or("file").to_string();
    let content_type = resource_content_type(&name);
    stream_response(
        Arc::new(DownloadSource::Resource(file)),
        DownloadMeta {
            filename: &name,
            content_type,
        },
        head_only,
        headers,
        guard,
        state.shutdown.clone(),
    )
    .await
}

async fn file_download(
    state: &AppState,
    access: CacheAccess,
    beatmap_id: u32,
    name: &str,
    head_only: bool,
    headers: &HeaderMap,
) -> Result<Response, WebError> {
    let mirror = &state.jobs.mirror;
    if let Err(err) = mirror.request_beatmap(beatmap_id, access).await {
        return Err(match err {
            MirrorError::Unavailable => {
                classify_beatmap_unavailable(&state.jobs, beatmap_id, ResourceLookup::File(name))
                    .await
            }
            other => other.into(),
        });
    }
    let ttl = lease_ttl(&state.jobs);
    let guard =
        ReadGuard::begin(mirror, ttl, state.shutdown.clone(), state.cleanup.clone()).await?;
    let file = match mirror
        .beatmap_file(guard.token(), beatmap_id, name, ttl)
        .await
    {
        Ok(file) => file,
        Err(MirrorError::Unavailable) => {
            guard.finish().await;
            return Err(classify_beatmap_unavailable(
                &state.jobs,
                beatmap_id,
                ResourceLookup::File(name),
            )
            .await);
        }
        Err(err) => {
            guard.finish().await;
            return Err(err.into());
        }
    };
    let filename = file.name.rsplit('/').next().unwrap_or("file").to_string();
    let content_type = resource_content_type(&filename);
    stream_response(
        Arc::new(DownloadSource::Resource(file)),
        DownloadMeta {
            filename: &filename,
            content_type,
        },
        head_only,
        headers,
        guard,
        state.shutdown.clone(),
    )
    .await
}

fn lease_ttl(jobs: &Jobs) -> LeaseDuration {
    LeaseDuration::seconds(jobs.config.scheduler.lease_seconds as i64)
}

fn set_filename(set: &BeatmapsetRow) -> String {
    format!(
        "{} - {} ({}).osz",
        set.artist_override.as_deref().unwrap_or(&set.artist),
        set.title_override.as_deref().unwrap_or(&set.title),
        set.creator_override.as_deref().unwrap_or(&set.creator),
    )
}

fn resource_content_type(name: &str) -> &'static str {
    if let Some((_, ext)) = name.rsplit_once('.')
        && (ext.eq_ignore_ascii_case("osu") || ext.eq_ignore_ascii_case("osb"))
    {
        return "text/plain; charset=utf-8";
    }
    mime_guess::from_path(name)
        .first_raw()
        .unwrap_or("application/octet-stream")
}

fn pack_id(ids: &[u32], video: bool) -> String {
    let mut digest = Sha256::new();
    digest.update(b"pack:v1|");
    for id in ids {
        digest.update(id.to_le_bytes());
    }
    digest.update([video as u8]);
    format!("{:x}", digest.finalize())[..32].to_string()
}

async fn set_missing(
    jobs: &Jobs,
    official_id: u32,
) -> Result<Option<(MissingReason, Option<i64>)>, DbError> {
    let db = &jobs.mirror.db;
    let Some(set) = db.get_set_by_official(official_id as i64).await? else {
        return Ok(Some((MissingReason::Missing, None)));
    };
    if set.is_disabled() {
        return Ok(Some((MissingReason::Disabled, None)));
    }
    if set.ready {
        return Ok(None);
    }
    let job = db
        .active_public_job(&format!("prepare:{official_id}"))
        .await?;
    Ok(Some(match job {
        Some(job) => match active_job_reason(&job) {
            Some(reason) => (reason, Some(job.id)),
            None => (MissingReason::Missing, None),
        },
        None => (MissingReason::Missing, None),
    }))
}

async fn classify_set_unavailable(jobs: &Jobs, official_id: u32) -> WebError {
    match set_missing(jobs, official_id).await {
        Ok(Some((reason, Some(job_id)))) => WebError::not_found_job(reason, job_id),
        Ok(Some((reason, None))) => WebError::not_found(reason),
        Ok(None) => WebError::Unavailable,
        Err(err) => err.into(),
    }
}

enum ResourceLookup<'a> {
    Any,
    Kind(ResourceKind),
    File(&'a str),
}

async fn classify_beatmap_unavailable(
    jobs: &Jobs,
    beatmap_id: u32,
    lookup: ResourceLookup<'_>,
) -> WebError {
    let db = &jobs.mirror.db;
    let map = match db.resolve_beatmap(beatmap_id as i64).await {
        Ok(map) => map,
        Err(err) => return err.into(),
    };
    if let Some(map) = &map
        && map.active
    {
        let set = match db.get_set(map.set_id).await {
            Ok(Some(set)) => set,
            Ok(None) => return WebError::not_found(MissingReason::Missing),
            Err(err) => return err.into(),
        };
        if set.is_disabled() {
            return WebError::not_found(MissingReason::Disabled);
        }
        if !set.ready {
            let Ok(official_id) = u32::try_from(set.official_set_id) else {
                return WebError::Internal;
            };
            return classify_set_unavailable(jobs, official_id).await;
        }
        let has_ref = match lookup {
            ResourceLookup::Kind(ResourceKind::Osu) => map.osu_blob_hash.is_some(),
            ResourceLookup::Kind(ResourceKind::Audio) => map.audio_path.is_some(),
            ResourceLookup::Kind(ResourceKind::Background) => map.background_path.is_some(),
            ResourceLookup::Kind(ResourceKind::Video) => map.video_path.is_some(),
            ResourceLookup::File(name) => {
                let target = name.to_lowercase();
                match db.set_files(set.id).await {
                    Ok(files) => files.iter().any(|file| file.path.to_lowercase() == target),
                    Err(err) => return err.into(),
                }
            }
            ResourceLookup::Any => true,
        };
        return if has_ref {
            WebError::Unavailable
        } else {
            WebError::not_found(MissingReason::Missing)
        };
    }
    match db.active_public_job(&format!("resolve:{beatmap_id}")).await {
        Ok(Some(job)) => return job_not_found(&job),
        Ok(None) => {}
        Err(err) => return err.into(),
    }
    let query = match db.find_api_query(&format!("resolve:{beatmap_id}")).await {
        Ok(query) => query,
        Err(err) => return err.into(),
    };
    if let Some(query) = query {
        if query
            .known_missing_until
            .is_some_and(|until| until > OffsetDateTime::now_utc())
        {
            return WebError::not_found(MissingReason::Missing);
        }
        if map.is_none()
            && query.state == ApiQueryState::Done
            && query.known_missing_until.is_none()
            && let Some(set_id) = query
                .result_summary
                .as_deref()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
                .and_then(|value| value["set_id"].as_u64())
                .and_then(|id| u32::try_from(id).ok())
        {
            return match set_missing(jobs, set_id).await {
                Ok(Some((reason, Some(job_id)))) => WebError::not_found_job(reason, job_id),
                Ok(Some((reason, None))) => WebError::not_found(reason),
                Ok(None) => WebError::not_found(MissingReason::Missing),
                Err(err) => err.into(),
            };
        }
    }
    WebError::not_found(MissingReason::Missing)
}

async fn missing_members(jobs: &Jobs, ids: &[u32]) -> Result<Option<WebError>, DbError> {
    let ready = public_mapper::ready_official_set_ids(&jobs.mirror.db.pool, ids).await?;
    let missing: Vec<u32> = ids
        .iter()
        .copied()
        .filter(|id| !ready.contains(id))
        .collect();
    let Some(&first_id) = missing.first() else {
        return Ok(None);
    };
    let (reason, job_id) = match set_missing(jobs, first_id).await? {
        Some(found) => found,
        None => (MissingReason::Missing, None),
    };
    Ok(Some(WebError::NotFound {
        reason,
        job_id,
        missing_ids: Some(missing),
    }))
}

fn active_job_reason(job: &JobRow) -> Option<MissingReason> {
    match job.state {
        JobState::Queued => Some(MissingReason::Queued),
        JobState::Running => Some(MissingReason::Downloading),
        _ => None,
    }
}

fn job_not_found(job: &JobRow) -> WebError {
    match active_job_reason(job) {
        Some(reason) => WebError::not_found_job(reason, job.id),
        None => WebError::not_found(MissingReason::Missing),
    }
}

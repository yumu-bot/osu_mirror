use std::{
    collections::HashMap,
    io::{Cursor, Read},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
};

use axum::{
    body::{Body, Bytes},
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::Response,
};
use image::{
    DynamicImage, GenericImageView, ImageFormat, ImageReader, Limits, Rgb, RgbImage,
    imageops::FilterType,
};
use serde::Deserialize;
use time::Duration as LeaseDuration;
use tokio::sync::{Semaphore, watch};
use utoipa::{IntoParams, ToSchema};

use crate::mirror::{CacheAccess, error::MirrorError, model::ResourceKind};

use super::{
    AppState,
    download::ReadGuard,
    error::WebError,
    model::{ErrorBody, MissingReason},
};

const ENCODE_VERSION: u32 = 1;
const MAX_INPUT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_IMAGE_DIM: u32 = 8192;
const MAX_IMAGE_PIXELS: u64 = 32_000_000;
const MAX_DECODE_ALLOC: u64 = 128 * 1024 * 1024;
const MAX_CONCURRENT_JOBS: usize = 4;
const CACHE_MAX_ENTRIES: usize = 512;
const CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ThumbnailSize {
    Card,
    Cover,
}

impl ThumbnailSize {
    fn dimensions(self) -> (u32, u32) {
        match self {
            Self::Card => (480, 270),
            Self::Cover => (960, 540),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Card => "card",
            Self::Cover => "cover",
        }
    }
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ThumbnailQuery {
    /// 缩略图尺寸档位, 仅支持 card (480x270) 和 cover (960x540), 默认 card.
    pub size: Option<ThumbnailSize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    hash: String,
    size: ThumbnailSize,
    version: u32,
}

struct CacheEntry {
    bytes: Bytes,
    last_used: u64,
}

#[derive(Default)]
struct CacheState {
    entries: HashMap<CacheKey, CacheEntry>,
    in_flight: HashMap<CacheKey, watch::Receiver<Option<Bytes>>>,
    total_bytes: usize,
    tick: u64,
}

impl CacheState {
    fn get(&mut self, key: &CacheKey) -> Option<Bytes> {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        let entry = self.entries.get_mut(key)?;
        entry.last_used = tick;
        Some(entry.bytes.clone())
    }

    fn insert(&mut self, key: CacheKey, bytes: Bytes) {
        let len = bytes.len();
        if len > CACHE_MAX_BYTES {
            return;
        }
        if let Some(old) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes.len());
        }
        while self.entries.len() >= CACHE_MAX_ENTRIES || self.total_bytes + len > CACHE_MAX_BYTES {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes.len());
            }
        }
        self.tick = self.tick.wrapping_add(1);
        self.total_bytes += len;
        self.entries.insert(
            key,
            CacheEntry {
                bytes,
                last_used: self.tick,
            },
        );
    }
}

struct ThumbnailCache {
    state: Mutex<CacheState>,
    semaphore: Arc<Semaphore>,
}

impl ThumbnailCache {
    fn global() -> &'static Self {
        static CACHE: OnceLock<ThumbnailCache> = OnceLock::new();
        CACHE.get_or_init(|| Self {
            state: Mutex::new(CacheState::default()),
            semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_JOBS)),
        })
    }
}

struct InFlightGuard {
    cache: &'static ThumbnailCache,
    key: Option<CacheKey>,
    tx: Option<watch::Sender<Option<Bytes>>>,
    size: ThumbnailSize,
}

impl InFlightGuard {
    fn finish(mut self, bytes: Bytes, store: bool) {
        if let Some(key) = self.key.take() {
            let mut state = self.cache.state.lock().unwrap_or_else(|e| e.into_inner());
            state.in_flight.remove(&key);
            if store {
                state.insert(key, bytes.clone());
            }
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(bytes));
        }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            if let Some(key) = self.key.take() {
                let mut state = self.cache.state.lock().unwrap_or_else(|e| e.into_inner());
                state.in_flight.remove(&key);
            }
            let _ = tx.send(Some(placeholder_webp(self.size)));
        }
    }
}

pub(super) async fn prepare_placeholders() -> Result<(), tokio::task::JoinError> {
    tokio::task::spawn_blocking(|| {
        placeholder_webp(ThumbnailSize::Card);
        placeholder_webp(ThumbnailSize::Cover);
    })
    .await
}

fn placeholder_webp(size: ThumbnailSize) -> Bytes {
    static CARD: OnceLock<Bytes> = OnceLock::new();
    static COVER: OnceLock<Bytes> = OnceLock::new();
    let slot = match size {
        ThumbnailSize::Card => &CARD,
        ThumbnailSize::Cover => &COVER,
    };
    slot.get_or_init(|| {
        let (w, h) = size.dimensions();
        let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(w, h, Rgb([36, 36, 40])));
        let mut out = Vec::new();
        if img
            .write_to(&mut Cursor::new(&mut out), ImageFormat::WebP)
            .is_ok()
        {
            Bytes::from(out)
        } else {
            Bytes::new()
        }
    })
    .clone()
}

fn encode_thumbnail(raw: Vec<u8>, size: ThumbnailSize) -> Option<Bytes> {
    let (src_w, src_h) = ImageReader::new(Cursor::new(&raw))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    if src_w == 0
        || src_h == 0
        || src_w > MAX_IMAGE_DIM
        || src_h > MAX_IMAGE_DIM
        || (src_w as u64) * (src_h as u64) > MAX_IMAGE_PIXELS
    {
        return None;
    }

    let mut reader = ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIM);
    limits.max_image_height = Some(MAX_IMAGE_DIM);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);

    let img = reader.decode().ok()?;
    let (dst_w, dst_h) = size.dimensions();
    // Crop first to bound intermediate allocations for extreme aspect ratios.
    let w = src_w.min((src_h * dst_w / dst_h).max(1));
    let h = src_h.min((src_w * dst_h / dst_w).max(1));
    let x = (src_w - w) / 2;
    let y = (src_h - h) / 2;
    let rgb_buf = match img {
        DynamicImage::ImageRgb8(buf) => {
            let view = buf.view(x, y, w, h);
            image::imageops::resize(&*view, dst_w, dst_h, FilterType::Triangle)
        }
        other => {
            let cropped = if w == src_w && h == src_h {
                other
            } else {
                other.crop_imm(x, y, w, h)
            };
            cropped
                .resize_exact(dst_w, dst_h, FilterType::Triangle)
                .into_rgb8()
        }
    };
    let rgb = DynamicImage::ImageRgb8(rgb_buf);
    let mut out = Vec::new();
    rgb.write_to(&mut Cursor::new(&mut out), ImageFormat::WebP)
        .ok()?;
    Some(Bytes::from(out))
}

async fn load_or_generate(path: PathBuf, file_size: u64, key: CacheKey) -> Bytes {
    let cache = ThumbnailCache::global();
    let size = key.size;
    let mut rx = None;
    let mut tx = None;

    {
        let mut state = cache.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = state.get(&key) {
            return hit;
        }
        if let Some(existing) = state.in_flight.get(&key) {
            rx = Some(existing.clone());
        } else {
            let (sender, receiver) = watch::channel(None);
            state.in_flight.insert(key.clone(), receiver);
            tx = Some(sender);
        }
    }

    if let Some(mut receiver) = rx {
        return match receiver.wait_for(|v| v.is_some()).await {
            Ok(val) => val.clone().unwrap_or_else(|| placeholder_webp(size)),
            Err(_) => placeholder_webp(size),
        };
    }

    let guard = InFlightGuard {
        cache,
        key: Some(key),
        tx,
        size,
    };

    if file_size == 0 || file_size > MAX_INPUT_BYTES {
        let fallback = placeholder_webp(size);
        guard.finish(fallback.clone(), false);
        return fallback;
    }

    let Ok(permit) = cache.semaphore.clone().acquire_owned().await else {
        let fallback = placeholder_webp(size);
        guard.finish(fallback.clone(), false);
        return fallback;
    };

    let encoded = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut raw = Vec::with_capacity(file_size as usize);
        std::fs::File::open(path)
            .ok()?
            .take(MAX_INPUT_BYTES + 1)
            .read_to_end(&mut raw)
            .ok()?;
        if raw.len() as u64 != file_size {
            return None;
        }
        encode_thumbnail(raw, size)
    })
    .await
    .ok()
    .flatten();

    match encoded {
        Some(bytes) => {
            guard.finish(bytes.clone(), true);
            bytes
        }
        None => {
            let fallback = placeholder_webp(size);
            guard.finish(fallback.clone(), false);
            fallback
        }
    }
}

fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    let Some(raw) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let target = etag.strip_prefix("W/").unwrap_or(etag);
    raw.split(',').map(str::trim).any(|item| {
        if item == "*" {
            return true;
        }
        item.strip_prefix("W/").unwrap_or(item) == target
    })
}

fn webp_response(bytes: Bytes, etag: &str, head_only: bool, headers: &HeaderMap) -> Response {
    if etag_matches(headers, etag) {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::NOT_MODIFIED;
        if let Ok(val) = HeaderValue::from_str(etag) {
            resp.headers_mut().insert(header::ETAG, val);
        }
        resp.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, no-cache"),
        );
        return resp;
    }

    let len = bytes.len();
    let body = if head_only {
        Body::empty()
    } else {
        Body::from(bytes)
    };
    let mut resp = Response::new(body);
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/webp"));
    resp.headers_mut()
        .insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    if let Ok(val) = HeaderValue::from_str(etag) {
        resp.headers_mut().insert(header::ETAG, val);
    }
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, no-cache"),
    );
    resp
}

/// 获取指定谱面的动态 WebP 缩略图, 缺图或损坏时返回统一占位图, 不触发补图.
#[utoipa::path(
    get,
    path = "/api/beatmaps/{id}/thumbnail",
    tag = "public",
    params(
        ("id" = u32, Path, description = "beatmap id"),
        ThumbnailQuery,
    ),
    responses(
        (status = 200, description = "WebP 缩略图; HEAD 返回相同头部且无正文"),
        (status = 304, description = "If-None-Match 命中, 无正文"),
        (status = 400, description = "路径或尺寸参数非法"),
        (status = 404, description = "谱面不可用或已禁用", body = ErrorBody),
        (status = 429, description = "请求过于频繁, 按 Retry-After 重试", body = ErrorBody),
        (status = 503, body = ErrorBody),
    )
)]
pub(super) async fn thumbnail(
    State(state): State<AppState>,
    Path(id): Path<u32>,
    Query(query): Query<ThumbnailQuery>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, WebError> {
    let size = query.size.unwrap_or(ThumbnailSize::Card);
    let head_only = method == Method::HEAD;
    let mirror = &state.jobs.mirror;

    // 缩略图请求始终只读, 不得触发整套谱面补图.
    if let Err(err) = mirror.request_beatmap(id, CacheAccess::ReadOnly).await {
        return Err(match err {
            MirrorError::Unavailable => WebError::not_found(MissingReason::Missing),
            other => other.into(),
        });
    }

    let ttl = LeaseDuration::seconds(state.jobs.config.scheduler.lease_seconds as i64);
    let guard =
        ReadGuard::begin(mirror, ttl, state.shutdown.clone(), state.cleanup.clone()).await?;
    let file = match mirror
        .resource(guard.token(), id, ResourceKind::Background, ttl)
        .await
    {
        Ok(file) => file,
        Err(MirrorError::Unavailable) => {
            guard.finish().await;
            let etag = format!("\"thumb-v{ENCODE_VERSION}-{}-placeholder\"", size.as_str());
            return Ok(webp_response(
                placeholder_webp(size),
                &etag,
                head_only,
                &headers,
            ));
        }
        Err(err) => {
            guard.finish().await;
            return Err(err.into());
        }
    };

    let etag = format!(
        "\"thumb-v{ENCODE_VERSION}-{}-{}\"",
        size.as_str(),
        file.hash
    );
    if etag_matches(&headers, &etag) {
        guard.finish().await;
        return Ok(webp_response(Bytes::new(), &etag, true, &headers));
    }

    let key = CacheKey {
        hash: file.hash,
        size,
        version: ENCODE_VERSION,
    };
    let bytes = load_or_generate(file.path, file.size, key).await;
    guard.finish().await;

    Ok(webp_response(bytes, &etag, head_only, &headers))
}

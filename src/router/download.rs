use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use axum::{
    body::Body,
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use futures::stream;
use time::Duration as LeaseDuration;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    db::{Db, JobFinish, LeaseToken},
    mirror::{Mirror, model::ResourceFile},
    storage::{archive::Archive, error::StorageError},
};

use super::error::WebError;

const MAX_CHUNK: usize = 1024 * 1024;

pub enum DownloadSource {
    Archive(Arc<Archive>),
    Resource(ResourceFile),
}

impl DownloadSource {
    pub fn size(&self) -> u64 {
        match self {
            Self::Archive(a) => a.size,
            Self::Resource(f) => f.size,
        }
    }

    pub fn etag(&self) -> String {
        match self {
            Self::Archive(a) => a.etag.clone(),
            Self::Resource(f) => format!("\"{}\"", f.hash),
        }
    }

    async fn read(
        &self,
        offset: u64,
        length: usize,
        file: &mut Option<tokio::fs::File>,
    ) -> Result<Vec<u8>, StorageError> {
        match self {
            Self::Archive(a) => a.read_range(offset, length).await,
            Self::Resource(f) => {
                let handle = match file {
                    Some(handle) => handle,
                    None => {
                        let mut opened = tokio::fs::File::open(&f.path).await?;
                        if offset > 0 {
                            opened.seek(std::io::SeekFrom::Start(offset)).await?;
                        }
                        file.insert(opened)
                    }
                };
                let mut buf = vec![0; length];
                handle.read_exact(&mut buf).await?;
                Ok(buf)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RangeOutcome {
    Full,
    Partial { start: u64, end: u64 },
    Unsatisfiable,
}

fn parse_range(value: &str, total: u64) -> RangeOutcome {
    let Some((unit, spec)) = value.split_once('=') else {
        return RangeOutcome::Full;
    };
    if !unit.trim().eq_ignore_ascii_case("bytes") || spec.contains(',') {
        return RangeOutcome::Full;
    }
    let Some((first, last)) = spec.trim().split_once('-') else {
        return RangeOutcome::Full;
    };
    let (first, last) = (first.trim(), last.trim());
    if first.is_empty() {
        let Ok(suffix) = last.parse::<u64>() else {
            return RangeOutcome::Full;
        };
        if suffix == 0 || total == 0 {
            return RangeOutcome::Unsatisfiable;
        }
        return RangeOutcome::Partial {
            start: total - suffix.min(total),
            end: total - 1,
        };
    }
    let Ok(start) = first.parse::<u64>() else {
        return RangeOutcome::Full;
    };
    if start >= total {
        return RangeOutcome::Unsatisfiable;
    }
    if last.is_empty() {
        return RangeOutcome::Partial {
            start,
            end: total - 1,
        };
    }
    match last.parse::<u64>() {
        Ok(end) if end >= start => RangeOutcome::Partial {
            start,
            end: end.min(total - 1),
        },
        _ => RangeOutcome::Full,
    }
}

fn etag_matches_weak(header: &str, etag: &str) -> bool {
    let target = etag.strip_prefix("W/").unwrap_or(etag);
    header
        .split(',')
        .map(str::trim)
        .any(|c| c == "*" || c.strip_prefix("W/").unwrap_or(c) == target)
}

fn etag_matches_strong(header: &str, etag: &str) -> bool {
    !etag.starts_with("W/") && header.trim() == etag
}

enum Serving {
    NotModified,
    Unsatisfiable,
    Full { head_only: bool },
    Partial { start: u64, end: u64 },
}

fn select_response(head_only: bool, headers: &HeaderMap, etag: &str, total: u64) -> Serving {
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| etag_matches_weak(v, etag))
    {
        return Serving::NotModified;
    }
    if head_only {
        return Serving::Full { head_only: true };
    }
    let Some(range) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) else {
        return Serving::Full { head_only: false };
    };
    if headers
        .get(header::IF_RANGE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| !etag_matches_strong(v, etag))
    {
        return Serving::Full { head_only: false };
    }
    match parse_range(range, total) {
        RangeOutcome::Full => Serving::Full { head_only: false },
        RangeOutcome::Partial { start, end } => Serving::Partial { start, end },
        RangeOutcome::Unsatisfiable => Serving::Unsatisfiable,
    }
}

pub struct DownloadMeta<'a> {
    pub filename: &'a str,
    pub content_type: &'static str,
}

pub(super) fn content_disposition(filename: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut safe = String::with_capacity(filename.len().min(150));
    for c in filename.chars() {
        let ch = if c.is_control() || matches!(c, '/' | '\\') {
            '_'
        } else {
            c
        };
        if safe.len() + ch.len_utf8() > 150 {
            break;
        }
        safe.push(ch);
    }
    let mut out = String::with_capacity(48 + safe.len() * 4);
    out.push_str("attachment; filename=\"");
    for c in safe.chars() {
        out.push(if c.is_ascii() && c != '"' { c } else { '_' });
    }
    out.push_str("\"; filename*=UTF-8''");
    for b in safe.bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
            )
        {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

pub struct ReadGuard {
    db: Db,
    token: LeaseToken,
    valid: Arc<AtomicBool>,
    renewal_stop: CancellationToken,
    cleanup: TaskTracker,
    finished: bool,
}

impl ReadGuard {
    pub async fn begin(
        mirror: &Mirror,
        ttl: LeaseDuration,
        shutdown: CancellationToken,
        cleanup: TaskTracker,
    ) -> Result<Self, crate::db::DbError> {
        let lease = mirror.db.begin_read_lease(ttl).await?;
        let valid = Arc::new(AtomicBool::new(true));
        let renewal_stop = CancellationToken::new();
        spawn_renewal(
            &cleanup,
            mirror.clone(),
            lease.token,
            ttl,
            valid.clone(),
            renewal_stop.clone(),
            shutdown,
        );
        Ok(Self {
            db: mirror.db.clone(),
            token: lease.token,
            valid,
            renewal_stop,
            cleanup,
            finished: false,
        })
    }

    pub fn token(&self) -> LeaseToken {
        self.token
    }

    pub fn valid(&self) -> bool {
        self.valid.load(Ordering::SeqCst)
    }

    /// 经 tracker 结算, 避免 future 取消时泄漏读租约.
    pub async fn finish(mut self) {
        self.finished = true;
        self.renewal_stop.cancel();
        let db = self.db.clone();
        let token = self.token;
        let _ = self
            .cleanup
            .spawn(async move { settle(&db, token).await })
            .await;
    }
}

impl Drop for ReadGuard {
    fn drop(&mut self) {
        self.renewal_stop.cancel();
        if !self.finished {
            let db = self.db.clone();
            let token = self.token;
            self.cleanup.spawn(async move { settle(&db, token).await });
        }
    }
}

async fn settle(db: &Db, token: LeaseToken) {
    if let Err(error) = db
        .finish_job(token, JobFinish::Succeeded { summary: None })
        .await
    {
        tracing::debug!(job_id = token.job_id, %error, "read lease settle failed");
    }
}

fn spawn_renewal(
    cleanup: &TaskTracker,
    mirror: Mirror,
    token: LeaseToken,
    ttl: LeaseDuration,
    valid: Arc<AtomicBool>,
    stop: CancellationToken,
    shutdown: CancellationToken,
) {
    cleanup.spawn(async move {
        let period =
            std::time::Duration::from_millis((ttl.whole_milliseconds() / 3).max(1_000) as u64);
        let mut timer = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = shutdown.cancelled() => {
                    valid.store(false, Ordering::SeqCst);
                    let _ = mirror.db.finish_job(token, JobFinish::Cancelled).await;
                    break;
                }
                _ = timer.tick() => {
                    if let Err(error) = mirror.renew_read(token, ttl).await {
                        tracing::warn!(job_id = token.job_id, %error, "read lease renewal failed");
                        valid.store(false, Ordering::SeqCst);
                        break;
                    }
                }
            }
        }
    });
}

struct StreamState {
    source: Arc<DownloadSource>,
    offset: u64,
    remaining: u64,
    file: Option<tokio::fs::File>,
    guard: Option<ReadGuard>,
    shutdown: CancellationToken,
}

fn stream_body(
    source: Arc<DownloadSource>,
    start: u64,
    len: u64,
    guard: ReadGuard,
    shutdown: CancellationToken,
) -> Body {
    let state = StreamState {
        source,
        offset: start,
        remaining: len,
        file: None,
        guard: Some(guard),
        shutdown,
    };
    Body::from_stream(stream::unfold(state, |mut state| async move {
        if state.remaining == 0 {
            if let Some(guard) = state.guard.take() {
                guard.finish().await;
            }
            return None;
        }
        if state.shutdown.is_cancelled() || !state.guard.as_ref().is_some_and(ReadGuard::valid) {
            state.remaining = 0;
            state.guard = None;
            return Some((Err(std::io::Error::other("download aborted")), state));
        }
        let chunk = state.remaining.min(MAX_CHUNK as u64) as usize;
        match state
            .source
            .read(state.offset, chunk, &mut state.file)
            .await
        {
            Ok(bytes) => {
                state.offset += chunk as u64;
                state.remaining -= chunk as u64;
                if state.remaining == 0
                    && let Some(guard) = state.guard.take()
                {
                    guard.finish().await;
                }
                Some((Ok(bytes), state))
            }
            Err(error) => {
                tracing::warn!(offset = state.offset, %error, "download read failed");
                state.remaining = 0;
                state.guard = None;
                Some((Err(std::io::Error::other(error)), state))
            }
        }
    }))
}

pub async fn stream_response(
    source: Arc<DownloadSource>,
    meta: DownloadMeta<'_>,
    head_only: bool,
    headers: &HeaderMap,
    guard: ReadGuard,
    shutdown: CancellationToken,
) -> Result<Response, WebError> {
    if !guard.valid() {
        guard.finish().await;
        return Err(WebError::Unavailable);
    }
    let total = source.size();
    let etag = source.etag();
    match select_response(head_only, headers, &etag, total) {
        Serving::NotModified => {
            guard.finish().await;
            Response::builder()
                .status(StatusCode::NOT_MODIFIED)
                .header(header::ETAG, etag)
                .body(Body::empty())
                .map_err(|_| WebError::Internal)
        }
        Serving::Unsatisfiable => {
            guard.finish().await;
            Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::ETAG, etag)
                .header(header::ACCEPT_RANGES, "bytes")
                .header(header::CONTENT_RANGE, format!("bytes */{total}"))
                .body(Body::empty())
                .map_err(|_| WebError::Internal)
        }
        Serving::Full { head_only } => {
            let body = if head_only {
                guard.finish().await;
                Body::empty()
            } else {
                stream_body(source, 0, total, guard, shutdown)
            };
            build_data(StatusCode::OK, &etag, total, None, meta, body)
        }
        Serving::Partial { start, end } => {
            let len = end - start + 1;
            let body = stream_body(source, start, len, guard, shutdown);
            build_data(
                StatusCode::PARTIAL_CONTENT,
                &etag,
                len,
                Some(format!("bytes {start}-{end}/{total}")),
                meta,
                body,
            )
        }
    }
}

fn build_data(
    status: StatusCode,
    etag: &str,
    content_length: u64,
    content_range: Option<String>,
    meta: DownloadMeta<'_>,
    body: Body,
) -> Result<Response, WebError> {
    let mut builder = Response::builder()
        .status(status)
        .header(header::ETAG, etag)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_TYPE, meta.content_type)
        .header(header::CONTENT_LENGTH, content_length)
        .header(
            header::CONTENT_DISPOSITION,
            content_disposition(meta.filename),
        );
    if let Some(range) = content_range {
        builder = builder.header(header::CONTENT_RANGE, range);
    }
    builder.body(body).map_err(|_| WebError::Internal)
}

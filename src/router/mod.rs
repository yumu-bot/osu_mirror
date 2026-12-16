mod actions;
mod admin;
mod catalog;
mod download;
mod error;
mod history;
mod model;
mod overview;
mod public;
mod usage;

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    Json,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use rust_embed::Embed;
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use tower_http::cors::{AllowOrigin, CorsLayer};
use tracing::Instrument;
use utoipa::openapi::security::{Http, HttpAuthScheme, SecurityScheme};
use utoipa_axum::{
    router::{OpenApiRouter, UtoipaMethodRouterExt},
    routes,
};
use utoipa_scalar::Scalar;

use self::model::ErrorBody;
use crate::jobs::Jobs;

const PACK_CACHE_MAX: usize = 1024;
const PACK_CACHE_TTL: Duration = Duration::from_secs(1800);
const JSON_BODY_LIMIT: usize = 64 * 1024;
const PUBLIC_RATE_LIMIT: u32 = 600;
const PUBLIC_RATE_WINDOW: Duration = Duration::from_secs(10);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(30);
const REQUEST_ID_HEADER: &str = "x-request-id";

#[derive(Embed)]
#[folder = "dist/"]
struct FrontendAssets;

async fn serve_frontend(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path == "api" || path.starts_with("api/") {
        return (StatusCode::NOT_FOUND, Json(ErrorBody::new("not_found"))).into_response();
    }

    if !path.is_empty()
        && let Some(content) = FrontendAssets::get(path)
    {
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        let cache = if path.starts_with("_app/immutable/") {
            "public, max-age=31536000, immutable"
        } else {
            "public, max-age=300"
        };
        return (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, mime.as_ref().to_owned()),
                (header::CACHE_CONTROL, cache.to_owned()),
            ],
            content.data,
        )
            .into_response();
    }

    match FrontendAssets::get("index.html") {
        Some(content) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            content.data,
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "frontend not built").into_response(),
    }
}

#[derive(Clone)]
struct AppState {
    jobs: Arc<Jobs>,
    packs: Arc<Mutex<PackCache>>,
    rate: Arc<Mutex<RateWindow>>,
    shutdown: CancellationToken,
    cleanup: TaskTracker,
}

#[derive(Default)]
struct PackCache {
    entries: HashMap<String, PackEntry>,
}

struct PackEntry {
    ids: Vec<u32>,
    video: bool,
    created: Instant,
}

impl PackCache {
    fn insert(&mut self, id: String, entry: PackEntry) {
        self.evict();
        if self.entries.len() >= PACK_CACHE_MAX
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.created)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(id, entry);
    }

    fn get(&mut self, id: &str) -> Option<(Vec<u32>, bool)> {
        self.evict();
        let entry = self.entries.get(id)?;
        Some((entry.ids.clone(), entry.video))
    }

    fn evict(&mut self) {
        let now = Instant::now();
        self.entries
            .retain(|_, e| now.duration_since(e.created) < PACK_CACHE_TTL);
    }
}

struct RateWindow {
    started: Instant,
    used: u32,
}

impl Default for RateWindow {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            used: 0,
        }
    }
}

impl RateWindow {
    fn acquire(&mut self, now: Instant) -> Result<(), Duration> {
        if now.duration_since(self.started) >= PUBLIC_RATE_WINDOW {
            self.started = now;
            self.used = 0;
        }
        if self.used >= PUBLIC_RATE_LIMIT {
            let retry_after = PUBLIC_RATE_WINDOW.saturating_sub(now.duration_since(self.started));
            return Err(retry_after);
        }
        self.used += 1;
        Ok(())
    }
}

#[derive(Clone)]
pub struct RequestId(pub String);

fn valid_request_id(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn incoming_request_id(request: &Request) -> Option<String> {
    let value = request.headers().get(REQUEST_ID_HEADER)?.to_str().ok()?;
    valid_request_id(value).then(|| value.to_owned())
}

fn generate_request_id() -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos() as u64);
    format!("{timestamp:016x}{sequence:016x}")
}

async fn request_context(mut request: Request, next: Next) -> Response {
    let request_id = incoming_request_id(&request).unwrap_or_else(generate_request_id);
    let _ = request
        .extensions_mut()
        .insert(RequestId(request_id.clone()));
    let method = request.method().clone();
    // 仅记录路径和状态, 不记录查询串, 请求头或请求体.
    let path = request.uri().path().to_owned();
    let span = tracing::info_span!(
        "http_request",
        request_id = %request_id,
        method = %method,
        path = %path
    );
    let started = Instant::now();
    let mut response = next.run(request).instrument(span.clone()).await;
    if let Ok(value) = HeaderValue::from_str(&request_id) {
        let _ = response
            .headers_mut()
            .insert(HeaderName::from_static(REQUEST_ID_HEADER), value);
    }
    let status = response.status();
    let elapsed_ms = started.elapsed().as_millis() as u64;
    if status.is_server_error() {
        tracing::error!(
            parent: &span,
            status = status.as_u16(),
            elapsed_ms,
            "request completed"
        );
    } else if status.is_client_error() {
        tracing::warn!(
            parent: &span,
            status = status.as_u16(),
            elapsed_ms,
            "request completed"
        );
    } else {
        tracing::info!(
            parent: &span,
            status = status.as_u16(),
            elapsed_ms,
            "request completed"
        );
    }
    response
}

pub(super) fn is_admin_authorized(headers: &HeaderMap, token: &str) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .is_some_and(|(scheme, supplied)| {
            scheme.eq_ignore_ascii_case("Bearer") && supplied == token
        })
}

async fn public_rate_limit(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    if is_admin_authorized(request.headers(), &state.jobs.config.web.admin_token) {
        return next.run(request).await;
    }
    let allowed = state
        .rate
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .acquire(Instant::now());
    match allowed {
        Ok(()) => next.run(request).await,
        Err(retry_after) => {
            let retry_after = retry_after.as_nanos().div_ceil(1_000_000_000).to_string();
            let mut response = (
                StatusCode::TOO_MANY_REQUESTS,
                Json(ErrorBody::new("too_many_requests")),
            )
                .into_response();
            if let Ok(value) = HeaderValue::from_str(&retry_after) {
                let _ = response.headers_mut().insert(header::RETRY_AFTER, value);
            }
            response
        }
    }
}

fn cors_layer(origins: &[String]) -> anyhow::Result<Option<CorsLayer>> {
    if origins.is_empty() {
        return Ok(None);
    }
    let values = origins
        .iter()
        .map(|o| o.parse::<HeaderValue>())
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some(
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(values))
            .allow_methods([
                Method::GET,
                Method::HEAD,
                Method::POST,
                Method::PATCH,
                Method::DELETE,
                Method::OPTIONS,
            ])
            .allow_headers([
                header::AUTHORIZATION,
                header::CONTENT_TYPE,
                header::RANGE,
                header::IF_RANGE,
                header::IF_NONE_MATCH,
                HeaderName::from_static(REQUEST_ID_HEADER),
            ])
            .expose_headers([
                header::ETAG,
                header::ACCEPT_RANGES,
                header::CONTENT_RANGE,
                header::CONTENT_DISPOSITION,
                header::CONTENT_LENGTH,
                header::RETRY_AFTER,
                HeaderName::from_static(REQUEST_ID_HEADER),
            ])
            .max_age(Duration::from_secs(600)),
    ))
}

pub async fn serve(jobs: Arc<Jobs>, shutdown: CancellationToken) -> anyhow::Result<()> {
    let config = jobs.config;
    let cleanup = TaskTracker::new();
    let state = AppState {
        jobs,
        packs: Arc::new(Mutex::new(PackCache::default())),
        rate: Arc::new(Mutex::new(RateWindow::default())),
        shutdown: shutdown.clone(),
        cleanup: cleanup.clone(),
    };

    let business = OpenApiRouter::new()
        .routes(routes!(public::get_beatmapset))
        .routes(routes!(public::download_set))
        .routes(routes!(public::download_beatmap))
        .routes(routes!(public::create_pack))
        .routes(routes!(public::download_pack))
        .routes(routes!(public::download_background))
        .routes(routes!(public::download_video))
        .routes(routes!(public::download_osu))
        .routes(routes!(public::download_audio))
        .routes(routes!(public::download_file))
        .routes(routes!(public::get_job))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            public_rate_limit,
        ));

    let health = OpenApiRouter::new()
        .routes(routes!(public::health_live))
        .routes(routes!(public::health_ready));

    let admin = OpenApiRouter::new()
        .merge(catalog::router())
        .merge(actions::router())
        .merge(history::router())
        .merge(usage::router())
        .merge(overview::router())
        .routes(routes!(admin::patch_beatmapset, admin::delete_beatmapset))
        .routes(routes!(admin::restore_beatmapset))
        .routes(routes!(admin::check_beatmapset))
        .routes(routes!(admin::create_account))
        .routes(routes!(admin::update_account, admin::delete_account))
        .routes(routes!(admin::start_cleanup))
        .routes(routes!(admin::get_cleanup))
        .routes(
            routes!(admin::upload_package)
                .layer(DefaultBodyLimit::max(config.web.body_limit as usize)),
        )
        .layer(middleware::from_fn_with_state(state.clone(), admin::guard));

    let (app, mut openapi) = OpenApiRouter::new()
        .merge(business)
        .merge(health)
        .merge(admin)
        .split_for_parts();
    openapi
        .components
        .get_or_insert_with(Default::default)
        .add_security_scheme(
            "bearer",
            SecurityScheme::Http(Http::new(HttpAuthScheme::Bearer)),
        );

    let docs_html = Scalar::new(openapi).to_html();
    let mut app = app
        .route(
            &config.web.docs_path,
            get(move || std::future::ready(Html(docs_html.clone()))),
        )
        .fallback(serve_frontend)
        .with_state(state)
        .layer(DefaultBodyLimit::max(
            config.web.body_limit.min(JSON_BODY_LIMIT as u64) as usize,
        ));

    if let Some(cors) = cors_layer(&config.web.cors_origins)? {
        app = app.layer(cors);
    }
    let app = app.layer(middleware::from_fn(request_context));

    let listener = tokio::net::TcpListener::bind(config.web.listen).await?;
    tracing::info!(addr = %config.web.listen, "web server listening");
    let server = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown.clone().cancelled_owned())
        .into_future();
    tokio::pin!(server);
    let result = tokio::select! {
        result = &mut server => result,
        _ = shutdown.cancelled() => {
            match tokio::time::timeout(SHUTDOWN_GRACE, &mut server).await {
                Ok(result) => result,
                Err(_) => {
                    tracing::warn!(
                        grace_seconds = SHUTDOWN_GRACE.as_secs(),
                        "web shutdown grace period expired"
                    );
                    Ok(())
                }
            }
        }
    };
    shutdown.cancel();
    cleanup.close();
    cleanup.wait().await;
    result?;
    Ok(())
}

mod actions;
mod admin;
mod catalog;
mod download;
mod error;
mod history;
mod model;
mod osu_export;
mod overview;
mod public;
mod search;
mod stars;
mod thumbnail;
mod usage;
mod users;

use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    num::NonZeroU32,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    Json,
    extract::{ConnectInfo, DefaultBodyLimit, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use governor::{
    DefaultDirectRateLimiter, DefaultKeyedRateLimiter, Quota, RateLimiter,
    clock::{Clock, DefaultClock},
};
use rust_embed::Embed;
use sha2::{Digest, Sha256};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use tower_http::cors::{AllowOrigin, CorsLayer};
use tracing::Instrument;
use utoipa_axum::{
    router::{OpenApiRouter, UtoipaMethodRouterExt},
    routes,
};

use self::model::ErrorBody;
use crate::{jobs::Jobs, mirror::CacheAccess};

const PACK_CACHE_MAX: usize = 1024;
const PACK_CACHE_TTL: Duration = Duration::from_secs(1800);
const JSON_BODY_LIMIT: usize = 64 * 1024;
const IP_QUOTA: Quota =
    Quota::per_second(NonZeroU32::new(10).unwrap()).allow_burst(NonZeroU32::new(60).unwrap());
const GLOBAL_QUOTA: Quota =
    Quota::per_second(NonZeroU32::new(60).unwrap()).allow_burst(NonZeroU32::new(600).unwrap());
const SHUTDOWN_GRACE: Duration = Duration::from_secs(30);
const REQUEST_ID_HEADER: &str = "x-request-id";
const AUTH_WINDOW: Duration = Duration::from_secs(60);
const AUTH_FAILURE_LIMIT: usize = 3;
const SCALAR_JS: &[u8] = include_bytes!("../../assets/scalar/scalar.min.js");
const SCALAR_HTML: &str = include_str!("../../assets/scalar/index.html");

#[derive(Embed)]
#[folder = "dist/"]
struct FrontendAssets;

fn html_csp(scripts: &str) -> anyhow::Result<HeaderValue> {
    Ok(HeaderValue::from_str(&format!(
        "default-src 'self'; script-src 'self'{scripts}; style-src 'self' 'unsafe-inline'; \
         img-src 'self' data: blob:; font-src 'self' data:; media-src 'self' blob:; \
         object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'"
    ))?)
}

fn frontend_csp() -> anyhow::Result<HeaderValue> {
    let mut scripts = String::from(" 'wasm-unsafe-eval'");
    if let Some(index) = FrontendAssets::get("index.html") {
        // SvelteKit embeds a build-specific bootstrap script in the static shell.
        let html = std::str::from_utf8(&index.data)?.replace("\r\n", "\n");
        for part in html.split("<script>").skip(1) {
            if let Some((script, _)) = part.split_once("</script>") {
                let hash = STANDARD.encode(Sha256::digest(script.as_bytes()));
                scripts.push_str(&format!(" 'sha256-{hash}'"));
            }
        }
    }
    html_csp(&scripts)
}

async fn serve_frontend(uri: Uri, csp: HeaderValue) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path == "api" || path.starts_with("api/") {
        return (StatusCode::NOT_FOUND, Json(ErrorBody::new("not_found"))).into_response();
    }

    if !path.is_empty()
        && path != "index.html"
        && let Some(content) = FrontendAssets::get(path)
    {
        let mime = mime_guess::from_path(path)
            .first_raw()
            .unwrap_or("application/octet-stream");
        let cache = if path.starts_with("_app/immutable/") {
            "public, max-age=31536000, immutable"
        } else {
            "public, max-age=300"
        };
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, cache)],
            content.data,
        )
            .into_response();
    }

    let mut response = match FrontendAssets::get("index.html") {
        Some(content) => (
            StatusCode::OK,
            [(header::CONTENT_SECURITY_POLICY, csp)],
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            content.data,
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "frontend not built").into_response(),
    };
    if path == "admin" || path.starts_with("admin/") {
        response
            .headers_mut()
            .insert("x-robots-tag", HeaderValue::from_static("noindex"));
    }
    response
}

#[derive(Clone)]
struct AppState {
    jobs: Arc<Jobs>,
    packs: Arc<Mutex<PackCache>>,
    user_download: Arc<users::UserDownloadState>,
    ip_rate: Arc<DefaultKeyedRateLimiter<IpAddr>>,
    global_rate: Arc<DefaultDirectRateLimiter>,
    auth_failures: Arc<Mutex<HashMap<IpAddr, Vec<Instant>>>>,
    shutdown: CancellationToken,
    cleanup: TaskTracker,
}

#[derive(Default)]
struct PackCache {
    entries: HashMap<String, PackEntry>,
}

struct PackEntry {
    ids: Arc<[u32]>,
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

    fn get(&mut self, id: &str) -> Option<(Arc<[u32]>, bool)> {
        let entry = self.entries.get(id)?;
        if entry.created.elapsed() >= PACK_CACHE_TTL {
            self.entries.remove(id);
            return None;
        }
        Some((entry.ids.clone(), entry.video))
    }

    fn evict(&mut self) {
        let now = Instant::now();
        self.entries
            .retain(|_, e| now.duration_since(e.created) < PACK_CACHE_TTL);
    }
}

fn client_ip(headers: &HeaderMap, peer: SocketAddr) -> IpAddr {
    let peer = peer.ip().to_canonical();
    // Only the last hop added by local Caddy is trusted, not the upstream proxy chain.
    if peer.is_loopback()
        && let Some(ip) = headers
            .get_all("x-forwarded-for")
            .iter()
            .next_back()
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.rsplit(',').next()?.trim().parse::<IpAddr>().ok())
    {
        return ip.to_canonical();
    }
    peer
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
    // 仅记录路径和状态, 不记录查询串, 请求头或请求体.
    let span = tracing::info_span!(
        "http_request",
        request_id = %request_id,
        method = %request.method(),
        path = %request.uri().path()
    );
    let started = Instant::now();
    let mut response = next.run(request).instrument(span.clone()).await;
    response
        .headers_mut()
        .entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(
            "default-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ));
    if let Ok(value) = HeaderValue::from_str(&request_id) {
        let _ = response
            .headers_mut()
            .insert(HeaderName::from_static(REQUEST_ID_HEADER), value);
    }
    if response.extensions().get::<AuthBlocked>().is_some() {
        return response;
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

#[derive(Clone)]
struct AuthBlocked;

fn authenticate(state: &AppState, ip: IpAddr, headers: &HeaderMap) -> Result<bool, Duration> {
    let mut failures = state
        .auth_failures
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if let Some(attempts) = failures.get_mut(&ip) {
        attempts.retain(|at| now.duration_since(*at) < AUTH_WINDOW);
        if attempts.len() >= AUTH_FAILURE_LIMIT {
            return Err(AUTH_WINDOW - now.duration_since(attempts[0]));
        }
    }
    let authorized = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .is_some_and(|(scheme, supplied)| {
            scheme.eq_ignore_ascii_case("Bearer") && supplied == state.jobs.config.web.admin_token
        });
    if !authorized {
        failures
            .entry(ip)
            .or_insert_with(|| Vec::with_capacity(AUTH_FAILURE_LIMIT))
            .push(now);
    }
    Ok(authorized)
}

fn too_many_requests(wait: Duration) -> Response {
    let seconds = wait.as_nanos().div_ceil(1_000_000_000).max(1);
    let mut response = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(ErrorBody::new("too_many_requests")),
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(seconds as u64));
    response
}

fn auth_blocked(wait: Duration) -> Response {
    let mut response = too_many_requests(wait);
    response.extensions_mut().insert(AuthBlocked);
    response
}

async fn public_rate_limit(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    mut request: Request,
    next: Next,
) -> Response {
    let ip = client_ip(request.headers(), peer);
    if request.headers().contains_key(header::AUTHORIZATION) {
        match authenticate(&state, ip, request.headers()) {
            Ok(true) => {
                request.extensions_mut().insert(CacheAccess::AllowQueue);
                return next.run(request).await;
            }
            Ok(false) => return error::WebError::Unauthorized.into_response(),
            Err(wait) => return auth_blocked(wait),
        }
    }
    request.extensions_mut().insert(CacheAccess::ReadOnly);
    let allowed = state
        .ip_rate
        .check_key(&ip)
        .and_then(|_| state.global_rate.check());
    match allowed {
        Ok(()) => next.run(request).await,
        Err(limit) => too_many_requests(limit.wait_time_from(DefaultClock::default().now())),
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
    thumbnail::prepare_placeholders().await?;
    let config = jobs.config;
    let cleanup = TaskTracker::new();
    let state = AppState {
        jobs,
        packs: Arc::new(Mutex::new(PackCache::default())),
        user_download: Arc::new(users::UserDownloadState::default()),
        ip_rate: Arc::new(RateLimiter::keyed(IP_QUOTA)),
        global_rate: Arc::new(RateLimiter::direct(GLOBAL_QUOTA)),
        auth_failures: Arc::default(),
        shutdown: shutdown.clone(),
        cleanup: cleanup.clone(),
    };

    cleanup.spawn(stars::background(state.clone()));
    let business = OpenApiRouter::new()
        .routes(routes!(stars::preview))
        .routes(routes!(search::search))
        .routes(routes!(thumbnail::thumbnail))
        .routes(routes!(users::resolve_user))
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
        .routes(routes!(stars::invalidate))
        .routes(routes!(stars::invalidate_all))
        .routes(routes!(osu_export::export_osu))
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

    let ip_rate = state.ip_rate.clone();
    let auth_failures = state.auth_failures.clone();
    let user_download = state.user_download.clone();
    let (app, openapi) = business.merge(health).split_for_parts();
    let app = app.merge(admin.split_for_parts().0);

    let spec = axum::body::Bytes::from(serde_json::to_vec(&openapi)?);
    let docs_csp = html_csp("")?;
    let frontend_csp = frontend_csp()?;
    let mut app = app
        .route(
            "/docs/openapi.json",
            get(move || {
                std::future::ready(([(header::CONTENT_TYPE, "application/json")], spec.clone()))
            }),
        )
        .route(
            "/docs/scalar.js",
            get(|| async {
                (
                    [
                        (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
                        (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
                    ],
                    SCALAR_JS,
                )
            }),
        )
        .route(
            &config.web.docs_path,
            get(move || {
                std::future::ready((
                    [(header::CONTENT_SECURITY_POLICY, docs_csp.clone())],
                    Html(SCALAR_HTML),
                ))
            }),
        )
        .fallback(move |uri: Uri| serve_frontend(uri, frontend_csp.clone()))
        .with_state(state)
        .layer(DefaultBodyLimit::max(
            config.web.body_limit.min(JSON_BODY_LIMIT as u64) as usize,
        ));

    if let Some(cors) = cors_layer(&config.web.cors_origins)? {
        app = app.layer(cors);
    }
    let app = app
        .layer(middleware::from_fn(request_context))
        .into_make_service_with_connect_info::<SocketAddr>();

    let listener = tokio::net::TcpListener::bind(config.web.listen).await?;
    let stop = shutdown.clone();
    cleanup.spawn(async move {
        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_secs(60)) => {
                    ip_rate.retain_recent();
                    auth_failures.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, attempts| {
                        attempts.last().is_some_and(|at| at.elapsed() < AUTH_WINDOW)
                    });
                    user_download.evict_expired();
                }
            }
        }
    });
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

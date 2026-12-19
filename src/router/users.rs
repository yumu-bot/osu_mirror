use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use utoipa::ToSchema;

use crate::osu_api::{IncompleteReason, OsuMode, UpstreamUserSet, UserApiError};

use super::{AppState, error::WebError, model::ErrorBody};

const ZIP_PER_FILE_OVERHEAD_BYTES: u64 = 512;
const ZIP_ARCHIVE_OVERHEAD_BYTES: u64 = 1024;
const ALLOWED_BP_LIMITS: [usize; 4] = [10, 50, 100, 200];

/// 用户解析目标类型: 最佳成绩 (BP) 或主创公开谱面集.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UserResolveKind {
    Bp,
    Beatmapsets,
}

/// 谱面集在本地镜像中的只读状态.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BeatmapsetAvailability {
    /// 已就绪、未禁用且存在有效难度, 可直接打包下载.
    Ready,
    /// 未就绪但后台已有活跃任务正在排队或下载处理中.
    Queued,
    /// 本地尚未缓存且无活跃任务.
    Missing,
    /// 已在本地禁用, 不可下载.
    Disabled,
}

/// 公开用户解析请求体 (`POST /api/users/resolve`).
#[derive(Debug, Deserialize, ToSchema)]
pub struct ResolveUserRequest {
    /// osu! 官方用户 ID (正整数).
    pub uid: u32,
    /// 解析类型: `"bp"` 或 `"beatmapsets"`.
    pub kind: UserResolveKind,
    /// 游戏模式 (0=osu, 1=taiko, 2=catch, 3=mania), 仅 `kind="bp"` 时生效, 不传则自动使用用户主要模式.
    pub mode: Option<i16>,
    /// BP 条数上限 (10 / 50 / 100 / 200), 仅 `kind="bp"` 时生效, 默认 100.
    pub limit: Option<usize>,
    /// 打包时是否包含视频, 默认 true.
    pub video: Option<bool>,
}

/// 解析出的官方用户基础信息.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ResolvedUserProfile {
    pub uid: u32,
    pub username: String,
    pub avatar_url: Option<String>,
}

/// 单条去重后的用户谱面集及本地可用性摘要.
#[derive(Debug, Serialize, ToSchema)]
pub struct ResolvedUserBeatmapset {
    pub sid: u32,
    pub title: String,
    pub artist: String,
    pub creator: String,
    pub status: String,
    pub availability: BeatmapsetAvailability,
    /// 本地已就绪时的估算 `.osz` 字节数; 其他状态为 `null`.
    pub estimated_bytes: Option<u64>,
    /// 代表 BID (优先本地有效难度, 其次 BP 首次命中的难度).
    pub representative_bid: Option<u32>,
    /// 仅 BP 查询返回: 该谱面集在本次前 N 条成绩中的最高 PP.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_pp: Option<f64>,
    /// 仅 BP 查询返回: 同一谱面集在本次前 N 条成绩中的出现次数.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score_count: Option<usize>,
}

/// 按数量与总大小预算切分后的单个下载分包方案.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct UserPackChunk {
    /// 从 1 开始的分包序号.
    pub index: usize,
    /// 该分包包含的去重就绪 SID 列表, 可直接提交给 `POST /api/packs`.
    pub set_ids: Vec<u32>,
    /// 该分包内谱面集数量.
    pub count: usize,
    /// 该分包的估算总字节数.
    pub estimated_bytes: u64,
}

/// 公开用户解析响应体 (`POST /api/users/resolve`, 严格只读不触发任何后台下载任务).
#[derive(Debug, Serialize, ToSchema)]
pub struct ResolveUserResponse {
    pub kind: UserResolveKind,
    pub user: ResolvedUserProfile,
    /// 仅 `kind="bp"` 时返回 (0..=3).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<i16>,
    /// 仅 `kind="bp"` 时返回 (10 / 50 / 100).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    pub video: bool,
    /// 作品查询若触发上限或分页中断则为 true; BP 查询恒为 false.
    pub incomplete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incomplete_reason: Option<String>,
    /// 仅 `kind="bp"` 时返回官方原始成绩条数 (去重前).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_scores: Option<usize>,
    pub unique_beatmapsets: usize,
    pub ready_count: usize,
    pub queued_count: usize,
    pub missing_count: usize,
    pub disabled_count: usize,
    pub items: Vec<ResolvedUserBeatmapset>,
    /// 按 `batch_count` 与总大小预算切分后的就绪分包方案; 全部不可用时为空数组.
    pub packs: Vec<UserPackChunk>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ResolveCacheKey {
    uid: u32,
    kind: UserResolveKind,
    mode: Option<OsuMode>,
    limit: Option<usize>,
}

#[derive(Debug, Clone)]
struct UpstreamResolvedUser {
    user: ResolvedUserProfile,
    mode: Option<OsuMode>,
    total_scores: Option<usize>,
    beatmapsets: Vec<UpstreamUserSet>,
    incomplete: bool,
    incomplete_reason: Option<IncompleteReason>,
}

struct CachedUpstream {
    data: Arc<UpstreamResolvedUser>,
    expires_at: Instant,
    last_used: u64,
}

type UpstreamResolveResult = Result<Arc<UpstreamResolvedUser>, UserApiError>;

#[derive(Default)]
struct UpstreamCache {
    entries: HashMap<ResolveCacheKey, CachedUpstream>,
    in_flight: HashMap<ResolveCacheKey, watch::Receiver<Option<UpstreamResolveResult>>>,
    tick: u64,
}

impl UpstreamCache {
    fn get(&mut self, key: &ResolveCacheKey, now: Instant) -> Option<Arc<UpstreamResolvedUser>> {
        self.evict_expired(now);
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        let entry = self.entries.get_mut(key)?;
        entry.last_used = tick;
        Some(entry.data.clone())
    }

    fn insert(
        &mut self,
        key: ResolveCacheKey,
        data: Arc<UpstreamResolvedUser>,
        ttl: Duration,
        max_entries: usize,
        now: Instant,
    ) {
        self.evict_expired(now);
        while self.entries.len() >= max_entries {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.entries.remove(&oldest);
        }
        self.tick = self.tick.wrapping_add(1);
        self.entries.insert(
            key,
            CachedUpstream {
                data,
                expires_at: now + ttl,
                last_used: self.tick,
            },
        );
    }

    fn evict_expired(&mut self, now: Instant) {
        self.entries.retain(|_, entry| entry.expires_at > now);
    }
}

/// 公开用户解析的短时缓存与并发合并状态.
#[derive(Default)]
pub(super) struct UserDownloadState {
    upstream_cache: Mutex<UpstreamCache>,
}

impl UserDownloadState {
    /// 定期清理过期的用户解析缓存条目.
    pub(super) fn evict_expired(&self) {
        self.upstream_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .evict_expired(Instant::now());
    }
}

struct UpstreamInFlightGuard {
    state: Arc<UserDownloadState>,
    key: ResolveCacheKey,
    tx: Option<watch::Sender<Option<UpstreamResolveResult>>>,
}

impl UpstreamInFlightGuard {
    fn finish(
        mut self,
        result: UpstreamResolveResult,
        should_cache: bool,
        ttl: Duration,
        max_entries: usize,
    ) {
        {
            let mut cache = self
                .state
                .upstream_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            cache.in_flight.remove(&self.key);
            if should_cache && let Ok(ref data) = result {
                cache.insert(
                    self.key.clone(),
                    data.clone(),
                    ttl,
                    max_entries,
                    Instant::now(),
                );
            }
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(result));
        }
    }
}

impl Drop for UpstreamInFlightGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let mut cache = self
                .state
                .upstream_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            cache.in_flight.remove(&self.key);
            let _ = tx.send(Some(Err(UserApiError::Unavailable { retry_after: None })));
        }
    }
}

#[derive(sqlx::FromRow)]
struct LocalSetRow {
    official_set_id: i64,
    title: String,
    artist: String,
    creator: String,
    status: String,
    ready: bool,
    disabled: bool,
    has_active_job: bool,
    rep_bid: Option<i64>,
    file_count: i64,
    raw_bytes: i64,
}

impl LocalSetRow {
    fn is_ready(&self) -> bool {
        self.ready && !self.disabled && self.rep_bid.is_some() && self.file_count > 0
    }

    fn estimated_osz_bytes(&self) -> u64 {
        let raw = u64::try_from(self.raw_bytes).unwrap_or(0);
        let files = u64::try_from(self.file_count).unwrap_or(0);
        raw.saturating_add(files.saturating_mul(ZIP_PER_FILE_OVERHEAD_BYTES))
            .saturating_add(ZIP_ARCHIVE_OVERHEAD_BYTES)
    }
}

fn classify_local_status(local: Option<&LocalSetRow>) -> BeatmapsetAvailability {
    match local {
        Some(row) if row.disabled => BeatmapsetAvailability::Disabled,
        Some(row) if row.is_ready() => BeatmapsetAvailability::Ready,
        Some(row) if row.has_active_job => BeatmapsetAvailability::Queued,
        _ => BeatmapsetAvailability::Missing,
    }
}

/// 只读解析 osu! 用户的 BP 或主创公开作品, 核对本地状态 (就绪 / 队列中 / 未缓存 / 已禁用) 并生成分包方案.
#[utoipa::path(
    post,
    path = "/api/users/resolve",
    tag = "public",
    request_body = ResolveUserRequest,
    responses(
        (status = 200, body = ResolveUserResponse),
        (status = 400, description = "UID、模式或数量参数非法", body = ErrorBody),
        (status = 404, description = "官方用户不存在 (error=user_not_found)", body = ErrorBody),
        (status = 429, description = "本地或官方限流, 按 Retry-After 重试", body = ErrorBody),
        (status = 503, description = "官方暂不可用或服务繁忙", body = ErrorBody),
    )
)]
pub(super) async fn resolve_user(
    State(state): State<AppState>,
    Json(body): Json<ResolveUserRequest>,
) -> Result<Json<ResolveUserResponse>, WebError> {
    if body.uid == 0 {
        return Err(WebError::BadRequest("invalid user id".into()));
    }
    let video = body.video.unwrap_or(true);
    let (mode, limit) = match body.kind {
        UserResolveKind::Bp => {
            let mode =
                match body.mode {
                    Some(raw) => Some(OsuMode::from_i16(raw).ok_or_else(|| {
                        WebError::BadRequest("invalid mode (must be 0..=3)".into())
                    })?),
                    None => None,
                };
            let limit = body.limit.unwrap_or(100);
            if !ALLOWED_BP_LIMITS.contains(&limit) {
                return Err(WebError::BadRequest(
                    "invalid bp limit (must be 10, 50, 100, or 200)".into(),
                ));
            }
            (mode, Some(limit))
        }
        UserResolveKind::Beatmapsets => (None, None),
    };

    let key = ResolveCacheKey {
        uid: body.uid,
        kind: body.kind,
        mode,
        limit,
    };
    let resolved = fetch_or_coalesce_upstream(&state, key)
        .await
        .map_err(map_user_api_error)?;

    let sids: Vec<u32> = resolved.beatmapsets.iter().map(|s| s.sid).collect();
    let local_map = load_local_availability(&state.jobs.mirror.db.pool, &sids, video).await?;

    let mut ready_count = 0usize;
    let mut queued_count = 0usize;
    let mut missing_count = 0usize;
    let mut disabled_count = 0usize;
    let mut ready_sets_for_pack: Vec<(u32, u64)> = Vec::new();
    let mut items = Vec::with_capacity(resolved.beatmapsets.len());

    for set in &resolved.beatmapsets {
        let local = local_map.get(&set.sid);
        let availability = classify_local_status(local);
        let (estimated_bytes, rep_bid, title, artist, creator, status) = match (availability, local)
        {
            (BeatmapsetAvailability::Disabled, Some(row)) => {
                disabled_count += 1;
                (
                    None,
                    set.representative_bid,
                    non_empty_or(&row.title, &set.title),
                    non_empty_or(&row.artist, &set.artist),
                    non_empty_or(&row.creator, &set.creator),
                    non_empty_or(&row.status, &set.status),
                )
            }
            (BeatmapsetAvailability::Ready, Some(row)) => {
                ready_count += 1;
                let est = row.estimated_osz_bytes();
                ready_sets_for_pack.push((set.sid, est));
                let bid = set.representative_bid.or_else(|| {
                    row.rep_bid
                        .and_then(|v| u32::try_from(v).ok())
                        .filter(|v| *v > 0)
                });
                (
                    Some(est),
                    bid,
                    non_empty_or(&row.title, &set.title),
                    non_empty_or(&row.artist, &set.artist),
                    non_empty_or(&row.creator, &set.creator),
                    non_empty_or(&row.status, &set.status),
                )
            }
            (BeatmapsetAvailability::Queued, Some(row)) => {
                queued_count += 1;
                (
                    None,
                    set.representative_bid,
                    non_empty_or(&set.title, &row.title),
                    non_empty_or(&set.artist, &row.artist),
                    non_empty_or(&set.creator, &row.creator),
                    non_empty_or(&set.status, &row.status),
                )
            }
            (_, Some(row)) => {
                missing_count += 1;
                (
                    None,
                    set.representative_bid,
                    non_empty_or(&set.title, &row.title),
                    non_empty_or(&set.artist, &row.artist),
                    non_empty_or(&set.creator, &row.creator),
                    non_empty_or(&set.status, &row.status),
                )
            }
            (_, None) => {
                missing_count += 1;
                (
                    None,
                    set.representative_bid,
                    set.title.clone(),
                    set.artist.clone(),
                    set.creator.clone(),
                    set.status.clone(),
                )
            }
        };

        items.push(ResolvedUserBeatmapset {
            sid: set.sid,
            title,
            artist,
            creator,
            status,
            availability,
            estimated_bytes,
            representative_bid: rep_bid,
            top_pp: (body.kind == UserResolveKind::Bp)
                .then_some(set.top_pp)
                .flatten(),
            score_count: (body.kind == UserResolveKind::Bp).then_some(set.score_count),
        });
    }

    let cfg = &state.jobs.config.user_download;
    let pack_max_bytes = cfg
        .pack_max_bytes
        .min(state.jobs.mirror.storage.limits.batch_bytes);
    let packs = build_pack_chunks(
        &ready_sets_for_pack,
        state.jobs.mirror.storage.limits.batch_count,
        pack_max_bytes,
    );

    Ok(Json(ResolveUserResponse {
        kind: body.kind,
        user: resolved.user.clone(),
        mode: resolved.mode.map(OsuMode::as_i16),
        limit,
        video,
        incomplete: resolved.incomplete,
        incomplete_reason: resolved.incomplete_reason.map(|r| r.as_str().to_owned()),
        total_scores: resolved.total_scores,
        unique_beatmapsets: items.len(),
        ready_count,
        queued_count,
        missing_count,
        disabled_count,
        items,
        packs,
    }))
}

async fn fetch_or_coalesce_upstream(
    state: &AppState,
    key: ResolveCacheKey,
) -> Result<Arc<UpstreamResolvedUser>, UserApiError> {
    let cfg = &state.jobs.config.user_download;
    let mut rx = None;
    let mut tx = None;

    {
        let mut cache = state
            .user_download
            .upstream_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = cache.get(&key, Instant::now()) {
            return Ok(hit);
        }
        if let Some(existing) = cache.in_flight.get(&key) {
            rx = Some(existing.clone());
        } else {
            let (sender, receiver) = watch::channel(None);
            cache.in_flight.insert(key.clone(), receiver);
            tx = Some(sender);
        }
    }

    if let Some(mut receiver) = rx {
        return match receiver.wait_for(|v| v.is_some()).await {
            Ok(guard) => guard
                .clone()
                .unwrap_or(Err(UserApiError::Unavailable { retry_after: None })),
            Err(_) => Err(UserApiError::Unavailable { retry_after: None }),
        };
    }

    let guard = UpstreamInFlightGuard {
        state: state.user_download.clone(),
        key: key.clone(),
        tx,
    };

    let fetched = match key.kind {
        UserResolveKind::Bp => {
            let limit = key.limit.unwrap_or(100);
            state
                .jobs
                .api
                .user_best_scores(key.uid, key.mode, limit)
                .await
                .map(|res| {
                    Arc::new(UpstreamResolvedUser {
                        user: ResolvedUserProfile {
                            uid: res.uid,
                            username: res.username,
                            avatar_url: res.avatar_url,
                        },
                        mode: Some(res.mode),
                        total_scores: Some(res.total_scores),
                        beatmapsets: res.beatmapsets,
                        incomplete: false,
                        incomplete_reason: None,
                    })
                })
        }
        UserResolveKind::Beatmapsets => state
            .jobs
            .api
            .user_authored_beatmapsets(key.uid, cfg.max_beatmapset_pages, cfg.max_beatmapsets)
            .await
            .map(|res| {
                Arc::new(UpstreamResolvedUser {
                    user: ResolvedUserProfile {
                        uid: res.uid,
                        username: res.username,
                        avatar_url: res.avatar_url,
                    },
                    mode: None,
                    total_scores: None,
                    beatmapsets: res.beatmapsets,
                    incomplete: res.incomplete,
                    incomplete_reason: res.incomplete_reason,
                })
            }),
    };

    // 分页中断导致的不完整结果不写入正缓存, 避免上游恢复后继续返回残缺结果.
    let should_cache = fetched
        .as_ref()
        .is_ok_and(|res| res.incomplete_reason != Some(IncompleteReason::PaginationInterrupted));
    guard.finish(
        fetched.clone(),
        should_cache,
        Duration::from_secs(cfg.cache_ttl_seconds),
        cfg.cache_max_entries,
    );
    fetched
}

async fn load_local_availability(
    pool: &sqlx::PgPool,
    sids: &[u32],
    video: bool,
) -> Result<HashMap<u32, LocalSetRow>, WebError> {
    if sids.is_empty() {
        return Ok(HashMap::new());
    }
    let id_list: Vec<i64> = sids.iter().map(|&id| i64::from(id)).collect();
    let rows = sqlx::query_as::<_, LocalSetRow>(
        r#"SELECT
               s.official_set_id,
               coalesce(s.title_override, s.title) AS title,
               coalesce(s.artist_override, s.artist) AS artist,
               coalesce(s.creator_override, s.creator) AS creator,
               s.status,
               s.ready,
               s.disabled_at IS NOT NULL AS disabled,
               EXISTS (
                   SELECT 1
                   FROM jobs j
                   WHERE j.beatmapset_id = s.id
                     AND j.kind IN ('prepare_set', 'import', 'check_update')
                     AND j.state IN ('queued', 'running')
               ) AS has_active_job,
               b.rep_bid,
               coalesce(f.file_count, 0) AS file_count,
               coalesce(f.raw_bytes, 0) AS raw_bytes
           FROM beatmapsets s
           LEFT JOIN LATERAL (
               SELECT beatmap_id AS rep_bid
               FROM beatmaps
               WHERE set_id = s.id AND active
               ORDER BY (background_path IS NOT NULL) DESC, beatmap_id
               LIMIT 1
           ) b ON true
           LEFT JOIN LATERAL (
               SELECT
                   count(*)::bigint AS file_count,
                   coalesce(sum(size), 0)::bigint AS raw_bytes
               FROM beatmapset_files
               WHERE set_id = s.id
                 AND ($2::boolean OR NOT referenced_video OR role <> 'video')
           ) f ON true
           WHERE s.official_set_id = ANY($1::bigint[])"#,
    )
    .bind(&id_list)
    .bind(video)
    .fetch_all(pool)
    .await?;

    let mut map = HashMap::with_capacity(rows.len());
    for row in rows {
        if let Ok(sid) = u32::try_from(row.official_set_id) {
            map.insert(sid, row);
        }
    }
    Ok(map)
}

/// 按 `max_count` 与 `max_bytes` 切分就绪谱面集, 保留顺序且不静默截断; 全不可用时返回空列表.
fn build_pack_chunks(
    ready_sets: &[(u32, u64)],
    max_count: usize,
    max_bytes: u64,
) -> Vec<UserPackChunk> {
    if ready_sets.is_empty() {
        return Vec::new();
    }
    let max_count = max_count.max(1);
    let mut chunks = Vec::new();
    let mut current_ids = Vec::new();
    let mut current_bytes = 0u64;

    for &(sid, est_bytes) in ready_sets {
        let count_exceeded = current_ids.len() >= max_count;
        let bytes_exceeded =
            !current_ids.is_empty() && current_bytes.saturating_add(est_bytes) > max_bytes;
        if count_exceeded || bytes_exceeded {
            chunks.push(UserPackChunk {
                index: chunks.len() + 1,
                count: current_ids.len(),
                set_ids: std::mem::take(&mut current_ids),
                estimated_bytes: current_bytes,
            });
            current_bytes = 0;
        }
        current_ids.push(sid);
        current_bytes = current_bytes.saturating_add(est_bytes);
    }

    if !current_ids.is_empty() {
        chunks.push(UserPackChunk {
            index: chunks.len() + 1,
            count: current_ids.len(),
            set_ids: current_ids,
            estimated_bytes: current_bytes,
        });
    }
    chunks
}

fn map_user_api_error(error: UserApiError) -> WebError {
    match error {
        UserApiError::UserNotFound => WebError::UserNotFound,
        UserApiError::RateLimited { retry_after } => WebError::TooManyRequests {
            code: "upstream_rate_limited",
            message: "osu! API rate limit exceeded".into(),
            retry_after,
        },
        UserApiError::Unavailable { retry_after } => WebError::UpstreamUnavailable {
            message: "osu! API temporarily unavailable".into(),
            retry_after,
        },
    }
}

fn non_empty_or(primary: &str, fallback: &str) -> String {
    if !primary.is_empty() {
        primary.to_owned()
    } else {
        fallback.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_row(
        ready: bool,
        disabled: bool,
        has_active_job: bool,
        rep_bid: Option<i64>,
        file_count: i64,
    ) -> LocalSetRow {
        LocalSetRow {
            official_set_id: 1,
            title: "Title".into(),
            artist: "Artist".into(),
            creator: "Creator".into(),
            status: "ranked".into(),
            ready,
            disabled,
            has_active_job,
            rep_bid,
            file_count,
            raw_bytes: 1024,
        }
    }

    #[test]
    fn classify_local_status_distinguishes_all_four_states() {
        assert_eq!(classify_local_status(None), BeatmapsetAvailability::Missing);
        assert_eq!(
            classify_local_status(Some(&sample_row(false, false, false, None, 0))),
            BeatmapsetAvailability::Missing
        );
        assert_eq!(
            classify_local_status(Some(&sample_row(false, false, true, None, 0))),
            BeatmapsetAvailability::Queued
        );
        assert_eq!(
            classify_local_status(Some(&sample_row(true, false, false, Some(100), 3))),
            BeatmapsetAvailability::Ready
        );
        // 即使存在活跃任务或已就绪, 禁用状态始终优先判定为 Disabled.
        assert_eq!(
            classify_local_status(Some(&sample_row(true, true, true, Some(100), 3))),
            BeatmapsetAvailability::Disabled
        );
        // 就绪标志为 true 但缺少有效难度时不能判为 Ready; 若有活跃任务归为 Queued, 否则 Missing.
        assert_eq!(
            classify_local_status(Some(&sample_row(true, false, true, None, 3))),
            BeatmapsetAvailability::Queued
        );
        assert_eq!(
            classify_local_status(Some(&sample_row(true, false, false, None, 3))),
            BeatmapsetAvailability::Missing
        );
    }

    #[test]
    fn build_pack_chunks_empty_when_no_ready_sets() {
        assert!(build_pack_chunks(&[], 100, 1000).is_empty());
    }

    #[test]
    fn build_pack_chunks_splits_by_count_and_bytes_without_truncating() {
        let sets = vec![(1, 400), (2, 400), (3, 400), (4, 1500), (5, 200), (6, 200)];
        let chunks = build_pack_chunks(&sets, 2, 1000);
        assert_eq!(chunks.len(), 4);
        assert_eq!(chunks[0].index, 1);
        assert_eq!(chunks[0].set_ids, vec![1, 2]);
        assert_eq!(chunks[0].estimated_bytes, 800);
        assert_eq!(chunks[1].set_ids, vec![3]);
        assert_eq!(chunks[2].set_ids, vec![4]);
        assert_eq!(chunks[2].estimated_bytes, 1500);
        assert_eq!(chunks[3].set_ids, vec![5, 6]);
    }
}

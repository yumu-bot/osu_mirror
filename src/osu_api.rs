use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
    sync::Mutex,
    time::{Duration, Instant},
};

use reqwest::{StatusCode, header};
use rosu_v2::{
    Osu, OsuResult,
    model::beatmap::{BeatmapExtended, BeatmapsetExtended},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use time::OffsetDateTime;

use crate::config::OsuApiConfig;

const OSU_API_V2_BASE: &str = "https://osu.ppy.sh/api/v2";
const OSU_API_VERSION: &str = "20220705";
const OFFICIAL_BP_PAGE_SIZE: usize = 100;
const OFFICIAL_BP_MAX_LIMIT: usize = 200;
const USER_BEATMAPSETS_PAGE_SIZE: usize = 100;
const MIN_RETRY_AFTER_SECS: u64 = 1;
const MAX_RETRY_AFTER_SECS: u64 = 3600;

/// osu! 游戏模式 (0=osu, 1=taiko, 2=catch, 3=mania).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OsuMode {
    Osu = 0,
    Taiko = 1,
    Catch = 2,
    Mania = 3,
}

impl OsuMode {
    /// 从整数模式码 (0..=3) 解析游戏模式.
    pub fn from_i16(value: i16) -> Option<Self> {
        match value {
            0 => Some(Self::Osu),
            1 => Some(Self::Taiko),
            2 => Some(Self::Catch),
            3 => Some(Self::Mania),
            _ => None,
        }
    }

    /// 从官方 API 模式字符串解析游戏模式.
    pub fn from_api_str(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "osu" => Some(Self::Osu),
            "taiko" => Some(Self::Taiko),
            "fruits" | "catch" => Some(Self::Catch),
            "mania" => Some(Self::Mania),
            _ => None,
        }
    }

    /// 返回官方 API v2 路径与查询参数使用的模式标识.
    pub const fn as_api_str(self) -> &'static str {
        match self {
            Self::Osu => "osu",
            Self::Taiko => "taiko",
            Self::Catch => "fruits",
            Self::Mania => "mania",
        }
    }

    /// 返回对应的整数模式码 (0..=3).
    pub const fn as_i16(self) -> i16 {
        self as i16
    }
}

/// 官方用户查询接口的分类错误.
#[derive(Debug, Clone, thiserror::Error)]
pub enum UserApiError {
    /// 官方返回 404, 用户不存在或不可公开访问.
    #[error("osu! user not found")]
    UserNotFound,
    /// 官方限流 (HTTP 429) 或处于上游 Retry-After 冷却期.
    #[error("osu! API rate limited")]
    RateLimited { retry_after: Duration },
    /// 官方服务暂不可用 (5xx、超时、网络异常或凭证暂不可用).
    #[error("osu! API temporarily unavailable")]
    Unavailable { retry_after: Option<Duration> },
}

/// 用户作品列表未完整返回的原因.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncompleteReason {
    /// 达到服务端配置的分页或谱面集数量上限.
    LimitReached,
    /// 分页过程中因上游限流或临时异常而中断.
    PaginationInterrupted,
}

impl IncompleteReason {
    /// 返回对外 JSON 使用的稳定枚举字符串.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LimitReached => "limit_reached",
            Self::PaginationInterrupted => "pagination_interrupted",
        }
    }
}

/// 从官方用户 BP 或作品列表提取的去重谱面集摘要.
#[derive(Debug, Clone)]
pub struct UpstreamUserSet {
    pub sid: u32,
    pub title: String,
    pub artist: String,
    pub creator: String,
    pub status: String,
    /// BP 查询时首次命中该谱面集的成绩对应 BID.
    pub representative_bid: Option<u32>,
    /// BP 查询时首次命中该谱面集的成绩 PP.
    pub top_pp: Option<f64>,
    /// BP 查询时同一谱面集在原始前 N 条成绩中的出现次数.
    pub score_count: usize,
}

/// 官方用户最佳成绩 (BP) 查询结果.
#[derive(Debug, Clone)]
pub struct UserBestResult {
    pub uid: u32,
    pub username: String,
    pub avatar_url: Option<String>,
    pub mode: OsuMode,
    pub limit: usize,
    /// 官方返回的原始成绩条数 (去重前).
    pub total_scores: usize,
    /// 按官方顺序首次出现去重后的谱面集列表.
    pub beatmapsets: Vec<UpstreamUserSet>,
}

/// 官方用户主创公开作品查询结果.
#[derive(Debug, Clone)]
pub struct UserBeatmapsetsResult {
    pub uid: u32,
    pub username: String,
    pub avatar_url: Option<String>,
    /// 跨分类按 SID 去重后的主创公开谱面集列表.
    pub beatmapsets: Vec<UpstreamUserSet>,
    /// 结果是否因分页上限或分页中断而不完整.
    pub incomplete: bool,
    pub incomplete_reason: Option<IncompleteReason>,
}

#[derive(Deserialize)]
struct BatchResponse {
    beatmaps: Vec<BatchBeatmap>,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct BatchBeatmap {
    pub id: u32,
    pub beatmapset_id: u32,
    pub checksum: Option<String>,
    pub beatmapset: Option<BatchBeatmapset>,
    pub version: String,
    pub mode: String,
    pub status: String,
    pub user_id: u32,
    pub difficulty_rating: f64,
    pub total_length: u32,
    pub hit_length: Option<u32>,
    pub max_combo: Option<u32>,
    pub bpm: Option<f64>,
    pub ar: Option<f64>,
    pub cs: Option<f64>,
    pub accuracy: Option<f64>,
    pub drain: Option<f64>,
    pub count_circles: Option<u32>,
    pub count_sliders: Option<u32>,
    pub count_spinners: Option<u32>,
    pub playcount: Option<u64>,
    pub passcount: Option<u64>,
    pub lazer_only: Option<bool>,
    pub convert: Option<bool>,
    pub is_scoreable: Option<bool>,
    pub last_updated: Option<String>,
    pub owners: Option<Vec<BatchOwner>>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct BatchOwner {
    pub id: u32,
    pub username: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct BatchBeatmapset {
    pub id: u32,
    pub title: String,
    pub title_unicode: Option<String>,
    pub artist: String,
    pub artist_unicode: Option<String>,
    pub creator: String,
    pub user_id: u32,
    pub status: String,
    pub source: Option<String>,
    pub tags: Option<String>,
    pub genre_id: Option<u32>,
    pub language_id: Option<u32>,
    pub bpm: Option<f64>,
    pub rating: Option<f64>,
    pub play_count: Option<u64>,
    pub favourite_count: Option<u64>,
    pub video: bool,
    pub storyboard: Option<bool>,
    pub nsfw: Option<bool>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub last_updated: Option<OffsetDateTime>,
    pub ranked_date: Option<String>,
    pub submitted_date: Option<String>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct ApiUserProfile {
    id: u32,
    username: String,
    #[serde(default)]
    avatar_url: Option<String>,
    #[serde(default)]
    playmode: Option<String>,
    #[serde(default)]
    ranked_beatmapset_count: Option<u32>,
    #[serde(default)]
    loved_beatmapset_count: Option<u32>,
    #[serde(default)]
    pending_beatmapset_count: Option<u32>,
    #[serde(default)]
    graveyard_beatmapset_count: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct ApiBestScore {
    #[serde(default)]
    beatmap_id: Option<u32>,
    #[serde(default)]
    pp: Option<f64>,
    #[serde(default)]
    beatmap: Option<ApiScoreBeatmap>,
    #[serde(default)]
    beatmapset: Option<ApiScoreBeatmapset>,
}

#[derive(Debug, Deserialize)]
struct ApiScoreBeatmap {
    #[serde(default)]
    id: Option<u32>,
    #[serde(default)]
    beatmapset_id: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct ApiScoreBeatmapset {
    id: u32,
    #[serde(default)]
    title: String,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    creator: String,
    #[serde(default)]
    status: String,
}

#[derive(Debug, Deserialize)]
struct ApiAuthoredBeatmapset {
    id: u32,
    #[serde(default)]
    user_id: Option<u32>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    creator: String,
    #[serde(default)]
    status: String,
}

/// 封装 osu! 官方 API v2 客户端 (基于 rosu-v2 OAuth2 Client Credentials `public` 授权范围).
pub struct OsuApi {
    cache: cache::Writer,
    client: Osu,
    http: reqwest::Client,
    cooldown_until: Mutex<Option<Instant>>,
    default_retry_after: Duration,
}

pub(crate) mod cache;

impl OsuApi {
    /// 初始化官方 API 客户端并获取初始 Client Credentials 访问令牌.
    pub async fn new(config: &OsuApiConfig, pool: sqlx::PgPool) -> anyhow::Result<Self> {
        let timeout = Duration::from_secs(config.timeout_seconds);
        let client = Osu::builder()
            .client_id(config.client_id)
            .client_secret(&config.client_secret)
            .retries(0)
            .timeout(timeout)
            .build()
            .await?;
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .user_agent(concat!(
                env!("CARGO_PKG_NAME"),
                "/",
                env!("CARGO_PKG_VERSION")
            ))
            .build()?;
        Ok(Self {
            client,
            http,
            cache: cache::Writer::new(pool),
            cooldown_until: Mutex::new(None),
            default_retry_after: Duration::from_secs(
                config
                    .retry_seconds
                    .clamp(MIN_RETRY_AFTER_SECS, MAX_RETRY_AFTER_SECS),
            ),
        })
    }

    pub(crate) async fn beatmap(&self, id: u32) -> OsuResult<BeatmapExtended> {
        let result = self.client.beatmap().map_id(id).await?;
        self.cache.submit("bid", &result);
        Ok(result)
    }

    pub(crate) async fn beatmapset(&self, id: u32) -> OsuResult<BeatmapsetExtended> {
        let result = self.client.beatmapset(id).await?;
        self.cache.submit("sid", &result);
        Ok(result)
    }

    pub(crate) async fn beatmaps(&self, ids: &[u32]) -> Result<Vec<BatchBeatmap>, UserApiError> {
        let mut path = String::with_capacity("beatmaps".len() + ids.len() * 21);
        path.push_str("beatmaps?");
        for id in ids.iter() {
            _ = write!(path, "ids%5B%5D={id}&");
        }
        let response: BatchResponse = self.get_json(&path).await?;
        self.cache.submit("bid", &response.beatmaps);
        Ok(response.beatmaps)
    }

    /// 查询指定用户在某模式下的前 `limit` 条公开最佳成绩 (BP), 并按 SID 首次出现顺序去重.
    /// `mode` 为 `None` 时自动使用用户个人资料中的主要游玩模式 (`playmode`), 缺省回退为 `osu!`.
    pub async fn user_best_scores(
        &self,
        uid: u32,
        mode: Option<OsuMode>,
        limit: usize,
    ) -> Result<UserBestResult, UserApiError> {
        let limit = limit.clamp(1, OFFICIAL_BP_MAX_LIMIT);
        let profile = self.fetch_user_profile(uid).await?;
        let resolved_mode = mode
            .or_else(|| profile.playmode.as_deref().and_then(OsuMode::from_api_str))
            .unwrap_or(OsuMode::Osu);

        let mut scores = Vec::with_capacity(limit);
        let mut offset = 0usize;
        while scores.len() < limit {
            let page_limit = (limit - scores.len()).min(OFFICIAL_BP_PAGE_SIZE);
            let path = format!(
                "users/{}/scores/best?mode={}&limit={}&offset={}",
                profile.id,
                resolved_mode.as_api_str(),
                page_limit,
                offset
            );
            let page: Vec<ApiBestScore> = self.get_json(&path).await?;
            let returned = page.len();
            scores.extend(page);
            if returned < page_limit {
                break;
            }
            offset += returned;
        }

        let total_scores = scores.len();
        let beatmapsets = dedup_best_scores(scores);

        Ok(UserBestResult {
            uid: profile.id,
            username: profile.username,
            avatar_url: profile.avatar_url,
            mode: resolved_mode,
            limit,
            total_scores,
            beatmapsets,
        })
    }

    /// 分页查询指定用户作为主谱师公开发布的谱面集 (不含客串难度、收藏和提名).
    pub async fn user_authored_beatmapsets(
        &self,
        uid: u32,
        max_pages: usize,
        max_sets: usize,
    ) -> Result<UserBeatmapsetsResult, UserApiError> {
        let profile = self.fetch_user_profile(uid).await?;
        let categories: [(&str, Option<u32>); 4] = [
            ("ranked", profile.ranked_beatmapset_count),
            ("loved", profile.loved_beatmapset_count),
            ("pending", profile.pending_beatmapset_count),
            ("graveyard", profile.graveyard_beatmapset_count),
        ];

        let mut seen = HashSet::new();
        let mut beatmapsets = Vec::new();
        let mut pages_fetched = 0usize;
        let mut fetched_any_page = false;
        let mut incomplete = false;
        let mut incomplete_reason = None;

        'outer: for (category, expected_count) in categories {
            if expected_count == Some(0) {
                continue;
            }
            let mut offset = 0usize;
            loop {
                if pages_fetched >= max_pages || beatmapsets.len() >= max_sets {
                    incomplete = true;
                    incomplete_reason = Some(IncompleteReason::LimitReached);
                    break 'outer;
                }
                let path = format!(
                    "users/{}/beatmapsets/{category}?limit={USER_BEATMAPSETS_PAGE_SIZE}&offset={offset}",
                    profile.id
                );
                let page: Vec<ApiAuthoredBeatmapset> = match self.get_json(&path).await {
                    Ok(items) => items,
                    Err(err) => {
                        // 已拿到部分分页后发生上游限流或异常时, 标记不完整并返回已有结果; 首页失败直接报错.
                        if fetched_any_page {
                            tracing::warn!(
                                uid = profile.id,
                                category,
                                offset,
                                error = %err,
                                "user beatmapset pagination interrupted"
                            );
                            incomplete = true;
                            incomplete_reason = Some(IncompleteReason::PaginationInterrupted);
                            break 'outer;
                        }
                        return Err(err);
                    }
                };
                pages_fetched += 1;
                fetched_any_page = true;
                let returned = page.len();

                for set in page {
                    // 仅保留该用户作为主谱师发布的谱面集, 防御性过滤非主创项.
                    if set.id == 0 || set.user_id.is_some_and(|owner| owner != profile.id) {
                        continue;
                    }
                    if !seen.insert(set.id) {
                        continue;
                    }
                    if beatmapsets.len() >= max_sets {
                        incomplete = true;
                        incomplete_reason = Some(IncompleteReason::LimitReached);
                        break 'outer;
                    }
                    beatmapsets.push(UpstreamUserSet {
                        sid: set.id,
                        title: set.title,
                        artist: set.artist,
                        creator: set.creator,
                        status: set.status,
                        representative_bid: None,
                        top_pp: None,
                        score_count: 0,
                    });
                }

                if returned < USER_BEATMAPSETS_PAGE_SIZE {
                    break;
                }
                offset += returned;
            }
        }

        Ok(UserBeatmapsetsResult {
            uid: profile.id,
            username: profile.username,
            avatar_url: profile.avatar_url,
            beatmapsets,
            incomplete,
            incomplete_reason,
        })
    }

    async fn fetch_user_profile(&self, uid: u32) -> Result<ApiUserProfile, UserApiError> {
        self.get_json(&format!("users/{uid}?key=id")).await
    }

    async fn get_json<T: DeserializeOwned>(&self, path_and_query: &str) -> Result<T, UserApiError> {
        if let Some(remaining) = self.active_cooldown() {
            return Err(UserApiError::RateLimited {
                retry_after: remaining,
            });
        }

        // 复用 rosu-v2 后台自动刷新的 OAuth2 Bearer 令牌, 同时保留完整 HTTP 响应头以读取 Retry-After.
        let token = self.client.token();
        let Some(auth_header) = token.access() else {
            return Err(UserApiError::Unavailable { retry_after: None });
        };

        let url = format!("{OSU_API_V2_BASE}/{path_and_query}");
        let response = self
            .http
            .get(&url)
            .header(header::AUTHORIZATION, auth_header)
            .header(header::ACCEPT, "application/json")
            .header("x-api-version", OSU_API_VERSION)
            .send()
            .await
            .map_err(|err| {
                tracing::warn!(error = %err, "osu! API request failed");
                UserApiError::Unavailable { retry_after: None }
            })?;

        let status = response.status();
        match status {
            StatusCode::OK => {
                let bytes = response.bytes().await.map_err(|err| {
                    tracing::warn!(error = %err, "osu! API response read failed");
                    UserApiError::Unavailable { retry_after: None }
                })?;
                serde_json::from_slice::<T>(&bytes).map_err(|err| {
                    tracing::warn!(error = %err, "osu! API response decode failed");
                    UserApiError::Unavailable { retry_after: None }
                })
            }
            StatusCode::NOT_FOUND => Err(UserApiError::UserNotFound),
            StatusCode::TOO_MANY_REQUESTS => {
                let retry_after =
                    parse_retry_after(response.headers()).unwrap_or(self.default_retry_after);
                self.record_cooldown(retry_after);
                tracing::warn!(
                    retry_after_seconds = retry_after.as_secs(),
                    "osu! API rate limited (429)"
                );
                Err(UserApiError::RateLimited { retry_after })
            }
            StatusCode::SERVICE_UNAVAILABLE => {
                let retry_after =
                    parse_retry_after(response.headers()).unwrap_or(self.default_retry_after);
                self.record_cooldown(retry_after);
                tracing::warn!(
                    retry_after_seconds = retry_after.as_secs(),
                    "osu! API unavailable (503)"
                );
                Err(UserApiError::Unavailable {
                    retry_after: Some(retry_after),
                })
            }
            other => {
                let retry_after = parse_retry_after(response.headers());
                tracing::warn!(status = other.as_u16(), "osu! API returned error status");
                Err(UserApiError::Unavailable { retry_after })
            }
        }
    }

    fn active_cooldown(&self) -> Option<Duration> {
        let mut guard = self
            .cooldown_until
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let until = (*guard)?;
        let now = Instant::now();
        if until > now {
            Some(until - now)
        } else {
            *guard = None;
            None
        }
    }

    fn record_cooldown(&self, wait: Duration) {
        let clamped = Duration::from_secs(
            wait.as_secs()
                .clamp(MIN_RETRY_AFTER_SECS, MAX_RETRY_AFTER_SECS),
        );
        let until = Instant::now() + clamped;
        let mut guard = self
            .cooldown_until
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.is_none_or(|existing| existing < until) {
            *guard = Some(until);
        }
    }
}

fn dedup_best_scores(scores: Vec<ApiBestScore>) -> Vec<UpstreamUserSet> {
    // 按官方返回顺序遍历前 N 条成绩, 仅保留每个 SID 的首次出现位置, 不额外补足 N 个不同 SID.
    let mut seen: HashMap<u32, usize> = HashMap::with_capacity(scores.len());
    let mut beatmapsets: Vec<UpstreamUserSet> = Vec::with_capacity(scores.len());
    for score in scores {
        let sid = score
            .beatmapset
            .as_ref()
            .map(|s| s.id)
            .or_else(|| score.beatmap.as_ref().and_then(|m| m.beatmapset_id))
            .unwrap_or(0);
        if sid == 0 {
            continue;
        }
        if let Some(&idx) = seen.get(&sid) {
            beatmapsets[idx].score_count += 1;
            continue;
        }
        let representative_bid = score
            .beatmap_id
            .or_else(|| score.beatmap.as_ref().and_then(|m| m.id))
            .filter(|id| *id > 0);
        let (title, artist, creator, status) = match score.beatmapset {
            Some(set) => (set.title, set.artist, set.creator, set.status),
            None => (String::new(), String::new(), String::new(), String::new()),
        };
        seen.insert(sid, beatmapsets.len());
        beatmapsets.push(UpstreamUserSet {
            sid,
            title,
            artist,
            creator,
            status,
            representative_bid,
            top_pp: score.pp,
            score_count: 1,
        });
    }
    beatmapsets
}

fn parse_retry_after(headers: &header::HeaderMap) -> Option<Duration> {
    let raw = headers.get(header::RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = raw.parse::<u64>() {
        return Some(Duration::from_secs(
            seconds.clamp(MIN_RETRY_AFTER_SECS, MAX_RETRY_AFTER_SECS),
        ));
    }
    let dt = OffsetDateTime::parse(raw, &time::format_description::well_known::Rfc2822).ok()?;
    let delta = dt - OffsetDateTime::now_utc();
    let secs = delta
        .whole_seconds()
        .clamp(MIN_RETRY_AFTER_SECS as i64, MAX_RETRY_AFTER_SECS as i64) as u64;
    Some(Duration::from_secs(secs))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_score(sid: u32, bid: u32, pp: f64) -> ApiBestScore {
        ApiBestScore {
            beatmap_id: Some(bid),
            pp: Some(pp),
            beatmap: Some(ApiScoreBeatmap {
                id: Some(bid),
                beatmapset_id: Some(sid),
            }),
            beatmapset: Some(ApiScoreBeatmapset {
                id: sid,
                title: format!("Title {sid}"),
                artist: "Artist".into(),
                creator: "Mapper".into(),
                status: "ranked".into(),
            }),
        }
    }

    #[test]
    fn dedup_best_scores_preserves_first_order_and_counts() {
        let scores = vec![
            sample_score(100, 1001, 500.0),
            sample_score(200, 2001, 480.0),
            sample_score(100, 1002, 470.0),
            sample_score(300, 3001, 460.0),
            sample_score(200, 2002, 450.0),
        ];
        let deduped = dedup_best_scores(scores);
        assert_eq!(deduped.len(), 3);
        assert_eq!(deduped[0].sid, 100);
        assert_eq!(deduped[0].representative_bid, Some(1001));
        assert_eq!(deduped[0].top_pp, Some(500.0));
        assert_eq!(deduped[0].score_count, 2);
        assert_eq!(deduped[1].sid, 200);
        assert_eq!(deduped[1].score_count, 2);
        assert_eq!(deduped[2].sid, 300);
        assert_eq!(deduped[2].score_count, 1);
    }

    #[test]
    fn parse_retry_after_handles_seconds_and_clamps() {
        let mut headers = header::HeaderMap::new();
        headers.insert(header::RETRY_AFTER, header::HeaderValue::from_static("45"));
        assert_eq!(parse_retry_after(&headers), Some(Duration::from_secs(45)));

        headers.insert(header::RETRY_AFTER, header::HeaderValue::from_static("0"));
        assert_eq!(
            parse_retry_after(&headers),
            Some(Duration::from_secs(MIN_RETRY_AFTER_SECS))
        );

        headers.insert(
            header::RETRY_AFTER,
            header::HeaderValue::from_static("99999"),
        );
        assert_eq!(
            parse_retry_after(&headers),
            Some(Duration::from_secs(MAX_RETRY_AFTER_SECS))
        );
    }
}

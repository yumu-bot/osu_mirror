use axum::{
    Json,
    extract::{Path, Query, State},
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};

use super::{
    AppState,
    error::WebError,
    model::{ErrorBody, MissingReason},
};

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 200;
const DEFAULT_PAGE_SIZE: u32 = 50;
const MAX_PAGE_SIZE: u32 = 200;
const QUOTA_WINDOW_HOURS: i64 = 24;

const ACCOUNT_STATUSES: &[&str] = &[
    "available",
    "cooling",
    "exhausted",
    "disabled",
    "missing_session",
];
const DOWNLOAD_EVENT_STATES: &[&str] = &["reserved", "succeeded", "failed", "not_sent", "unknown"];
const API_QUERY_KINDS: &[&str] = &[
    "set_lookup",
    "beatmap_resolve",
    "upload_validate",
    "consistency_check",
];
const API_QUERY_STATES: &[&str] = &["queued", "running", "done", "failed", "cancelled"];
const API_SOURCES: &[&str] = &["background", "admin"];
const API_EVENT_STATES: &[&str] = &["reserved", "sent", "failed", "not_sent", "unknown"];

// osu_session 永远不会出现在查询列中, 账号接口只暴露 "是否有可用会话".
// 额度用 u.used 表示, 列表, 详情和 count 共用同一份 FROM 与筛选条件.
const ACCOUNT_USAGE_COLUMNS: &str = r#"
SELECT a.id,
       a.name,
       a.enabled,
       a.daily_limit,
       a.cooldown_until,
       a.last_selected_at,
       a.session_updated_at,
       a.last_error,
       a.created_at,
       a.updated_at,
       (a.osu_session IS NOT NULL AND octet_length(a.osu_session) > 0) AS has_session,
       COALESCE(u.used, 0)::bigint AS used_24h,
       u.last_reserved_at
"#;

const ACCOUNT_USAGE_FROM: &str = r#"
FROM download_accounts a
LEFT JOIN LATERAL (
    SELECT count(*) AS used, max(e.reserved_at) AS last_reserved_at
    FROM account_download_events e
    WHERE e.account_id = a.id
      AND e.reserved_at > now() - interval '24 hours'
      AND e.state <> 'not_sent'
) u ON TRUE
"#;

const ACCOUNT_FILTERS: &str = r#"
WHERE ($1::bigint IS NULL OR a.id = $1)
  AND ($2::boolean IS NULL OR a.enabled = $2)
  AND ($3::text IS NULL
       OR a.name ILIKE '%' || $3 || '%'
       OR a.id::text = $3)
  AND ($4::timestamptz IS NULL OR a.created_at >= $4)
  AND ($5::timestamptz IS NULL OR a.created_at < $5)
  AND (
      $6::text IS NULL
      OR ($6 = 'available'
          AND a.enabled
          AND a.osu_session IS NOT NULL
          AND octet_length(a.osu_session) > 0
          AND (a.cooldown_until IS NULL OR a.cooldown_until <= now())
          AND COALESCE(u.used, 0) < a.daily_limit)
      OR ($6 = 'cooling'
          AND a.enabled
          AND a.osu_session IS NOT NULL
          AND octet_length(a.osu_session) > 0
          AND a.cooldown_until > now())
      OR ($6 = 'exhausted'
          AND a.enabled
          AND a.osu_session IS NOT NULL
          AND octet_length(a.osu_session) > 0
          AND (a.cooldown_until IS NULL OR a.cooldown_until <= now())
          AND COALESCE(u.used, 0) >= a.daily_limit)
      OR ($6 = 'disabled' AND NOT a.enabled)
      OR ($6 = 'missing_session'
          AND a.enabled
          AND (a.osu_session IS NULL OR octet_length(a.osu_session) = 0))
  )
"#;

const ACCOUNT_STATS_SQL: &str = r#"
SELECT count(*)::bigint AS total,
       count(*) FILTER (WHERE state = 'reserved')::bigint AS reserved,
       count(*) FILTER (WHERE state = 'succeeded')::bigint AS succeeded,
       count(*) FILTER (WHERE state = 'failed')::bigint AS failed,
       count(*) FILTER (WHERE state = 'not_sent')::bigint AS not_sent,
       count(*) FILTER (WHERE state = 'unknown')::bigint AS unknown,
       COALESCE(sum(bytes) FILTER (WHERE state = 'succeeded'), 0)::bigint AS bytes,
       max(reserved_at) AS last_reserved_at,
       max(finished_at) AS last_finished_at,
       min(reserved_at) FILTER (WHERE state <> 'not_sent') AS oldest_counted_at,
       (SELECT count(*)::bigint FROM account_rate_events r
        WHERE r.account_id = $1 AND r.at > now() - interval '1 hour') AS rate_limited_1h
FROM account_download_events
WHERE account_id = $1
  AND reserved_at > now() - interval '24 hours'
"#;

const DOWNLOAD_EVENT_SELECT: &str = r#"
SELECT e.id,
       e.account_id,
       a.name AS account_name,
       e.beatmapset_id,
       e.job_id,
       e.state,
       e.probe,
       e.reserved_at,
       e.finished_at,
       e.bytes
FROM account_download_events e
LEFT JOIN download_accounts a ON a.id = e.account_id
"#;

const API_QUERY_SELECT: &str = r#"
SELECT q.id,
       q.kind,
       q.dedup_key,
       q.job_id,
       q.set_id,
       q.beatmap_id,
       q.state,
       q.priority,
       q.requested_at,
       q.run_after,
       q.started_at,
       q.lease_expires_at,
       q.finished_at,
       q.known_missing_until,
       q.result_summary,
       q.metadata
FROM api_queries q
"#;

const API_REQUEST_EVENT_SELECT: &str = r#"
SELECT e.id,
       e.query_id,
       q.kind AS query_kind,
       e.source,
       e.state,
       e.reserved_at,
       e.finished_at
FROM api_request_events e
LEFT JOIN api_queries q ON q.id = e.query_id
"#;

#[derive(Debug, Serialize, ToSchema)]
pub struct UsagePagination {
    /// 本次返回的数量上限
    pub limit: u32,
    /// 是否还有更早的记录
    pub has_more: bool,
    /// 下一页游标; 没有更多记录时为 null
    pub next_cursor: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct AccountListQuery {
    /// 页码, 从 1 开始, 默认 1
    pub page: Option<u32>,
    /// 每页数量, 默认 50, 最大 200
    pub page_size: Option<u32>,
    /// 账号 ID 精确过滤
    pub id: Option<i64>,
    /// 账号名称模糊过滤 (不区分大小写)
    #[serde(alias = "keyword")]
    pub q: Option<String>,
    /// 是否启用
    pub enabled: Option<bool>,
    /// 账号状态: available/cooling/exhausted/disabled/missing_session
    pub status: Option<String>,
    /// 创建时间下界 (含), 兼容 from
    #[serde(alias = "from")]
    pub created_after: Option<DateTime<Utc>>,
    /// 创建时间上界 (不含), 兼容 to
    #[serde(alias = "to")]
    pub created_before: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AccountSummary {
    pub id: i64,
    pub name: String,
    /// available/cooling/exhausted/disabled/missing_session
    pub status: String,
    /// 仅表示是否存在非空会话, 不返回任何凭据内容
    pub has_session: bool,
    pub enabled: bool,
    pub daily_limit: i32,
    /// 最近 24 小时已占用额度 (not_sent 不计数)
    pub used: i64,
    /// 最近 24 小时剩余额度
    pub remaining: i64,
    /// used / daily_limit
    pub usage_ratio: f64,
    pub cooldown_until: Option<DateTime<Utc>>,
    pub last_selected_at: Option<DateTime<Utc>>,
    /// 最近一次成功占用额度的时间
    pub last_reserved_at: Option<DateTime<Utc>>,
    pub session_updated_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AccountQuota {
    /// 额度统计窗口, 固定 24 小时
    pub window_hours: i64,
    pub daily_limit: i32,
    pub used: i64,
    pub remaining: i64,
    pub usage_ratio: f64,
    /// 额度耗尽时, 最早一笔计数事件滑出窗口的时间
    pub next_slot_at: Option<DateTime<Utc>>,
    /// 综合冷却和额度后的最早可用时间; 停用或无会话时为 null
    pub next_available_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AccountEventStats {
    pub window_hours: i64,
    pub total: i64,
    pub reserved: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub not_sent: i64,
    pub unknown: i64,
    /// 最近 24 小时成功下载的字节数
    pub bytes: i64,
    pub last_reserved_at: Option<DateTime<Utc>>,
    pub last_finished_at: Option<DateTime<Utc>>,
    /// 最近 1 小时该账号触发的限流事件数
    pub rate_limited_1h: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AccountDetail {
    pub account: AccountSummary,
    pub quota: AccountQuota,
    pub events: AccountEventStats,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct UsagePagePagination {
    /// 当前页码, 从 1 开始
    pub page: u32,
    /// 每页数量
    pub page_size: u32,
    /// 满足筛选条件的总记录数
    pub total: i64,
    /// 总页数; 总行数为 0 时为 0
    pub total_pages: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AccountPage {
    pub items: Vec<AccountSummary>,
    pub pagination: UsagePagePagination,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct DownloadEventListQuery {
    /// 只返回 id 小于该值的历史记录; 结果按 id 倒序
    pub cursor: Option<i64>,
    /// 数量, 默认 50, 最大 200
    pub limit: Option<u32>,
    pub account_id: Option<i64>,
    pub beatmapset_id: Option<i64>,
    pub job_id: Option<i64>,
    /// 事件状态: reserved/succeeded/failed/not_sent/unknown
    #[serde(alias = "status")]
    pub state: Option<String>,
    /// 是否为冷却探测请求
    pub probe: Option<bool>,
    /// reserved_at 下界 (含), 兼容 from
    #[serde(alias = "from")]
    pub since: Option<DateTime<Utc>>,
    /// reserved_at 上界 (不含), 兼容 to
    #[serde(alias = "to")]
    pub until: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DownloadEventInfo {
    pub id: i64,
    pub account_id: i64,
    /// 账号名称快照; 账号已被清理时为 null
    pub account_name: Option<String>,
    pub beatmapset_id: Option<i64>,
    pub job_id: Option<i64>,
    pub state: String,
    pub probe: bool,
    pub reserved_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub bytes: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DownloadEventPage {
    pub items: Vec<DownloadEventInfo>,
    pub pagination: UsagePagination,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ApiQueryListQuery {
    /// 只返回 id 小于该值的历史记录; 结果按 id 倒序
    pub cursor: Option<i64>,
    /// 数量, 默认 50, 最大 200
    pub limit: Option<u32>,
    /// 查询类型: set_lookup/beatmap_resolve/upload_validate/consistency_check
    #[serde(alias = "action")]
    pub kind: Option<String>,
    /// 查询状态: queued/running/done/failed/cancelled
    #[serde(alias = "status")]
    pub state: Option<String>,
    pub job_id: Option<i64>,
    pub set_id: Option<i64>,
    pub beatmap_id: Option<i64>,
    /// 去重键精确过滤
    pub dedup_key: Option<String>,
    /// requested_at 下界 (含), 兼容 from
    #[serde(alias = "from")]
    pub since: Option<DateTime<Utc>>,
    /// requested_at 上界 (不含), 兼容 to
    #[serde(alias = "to")]
    pub until: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ApiQueryInfo {
    pub id: i64,
    pub kind: String,
    pub dedup_key: String,
    pub job_id: Option<i64>,
    pub set_id: Option<i64>,
    pub beatmap_id: Option<i64>,
    pub state: String,
    pub priority: i16,
    pub requested_at: DateTime<Utc>,
    pub run_after: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub lease_expires_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub known_missing_until: Option<DateTime<Utc>>,
    pub result_summary: Option<String>,
    /// 上游查询的附加上下文, 不含账号会话等凭据
    pub metadata: Value,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ApiQueryPage {
    pub items: Vec<ApiQueryInfo>,
    pub pagination: UsagePagination,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ApiRequestEventListQuery {
    /// 只返回 id 小于该值的历史记录; 结果按 id 倒序
    pub cursor: Option<i64>,
    /// 数量, 默认 50, 最大 200
    pub limit: Option<u32>,
    pub query_id: Option<i64>,
    /// 请求来源: background/admin
    pub source: Option<String>,
    /// 事件状态: reserved/sent/failed/not_sent/unknown
    #[serde(alias = "status")]
    pub state: Option<String>,
    /// reserved_at 下界 (含), 兼容 from
    #[serde(alias = "from")]
    pub since: Option<DateTime<Utc>>,
    /// reserved_at 上界 (不含), 兼容 to
    #[serde(alias = "to")]
    pub until: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ApiRequestEventInfo {
    pub id: i64,
    pub query_id: Option<i64>,
    /// 关联查询的类型; 查询记录不存在时为 null
    pub query_kind: Option<String>,
    pub source: String,
    pub state: String,
    pub reserved_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ApiRequestEventPage {
    pub items: Vec<ApiRequestEventInfo>,
    pub pagination: UsagePagination,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct CooldownListQuery {
    /// 冷却作用域精确过滤, 例如 ip/api
    pub scope: Option<String>,
    /// true 只看仍未到期的, false 只看已到期的
    pub active: Option<bool>,
    /// 冷却结束时间下界 (含)
    pub until_after: Option<DateTime<Utc>>,
    /// 记录更新时间下界 (含)
    pub updated_since: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CooldownInfo {
    pub scope: String,
    pub until: DateTime<Utc>,
    pub backoff_level: i32,
    pub reason: Option<String>,
    pub updated_at: DateTime<Utc>,
    /// 当前是否仍在冷却中
    pub active: bool,
    /// 距离冷却结束的剩余秒数, 已到期为 0
    pub remaining_seconds: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CooldownList {
    pub items: Vec<CooldownInfo>,
}

#[derive(Debug, FromRow)]
struct AccountUsageRow {
    id: i64,
    name: String,
    enabled: bool,
    daily_limit: i32,
    cooldown_until: Option<DateTime<Utc>>,
    last_selected_at: Option<DateTime<Utc>>,
    session_updated_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    has_session: bool,
    used_24h: i64,
    last_reserved_at: Option<DateTime<Utc>>,
}

impl AccountUsageRow {
    fn status(&self, now: DateTime<Utc>) -> &'static str {
        if !self.enabled {
            "disabled"
        } else if !self.has_session {
            "missing_session"
        } else if self.cooldown_until.is_some_and(|until| until > now) {
            "cooling"
        } else if self.used_24h >= i64::from(self.daily_limit) {
            "exhausted"
        } else {
            "available"
        }
    }

    fn into_summary(self, now: DateTime<Utc>) -> AccountSummary {
        let used = self.used_24h;
        let daily_limit = i64::from(self.daily_limit);
        let status = self.status(now).to_owned();
        AccountSummary {
            id: self.id,
            name: self.name,
            status,
            has_session: self.has_session,
            enabled: self.enabled,
            daily_limit: self.daily_limit,
            used,
            remaining: (daily_limit - used).max(0),
            usage_ratio: usage_ratio(used, daily_limit),
            cooldown_until: self.cooldown_until,
            last_selected_at: self.last_selected_at,
            last_reserved_at: self.last_reserved_at,
            session_updated_at: self.session_updated_at,
            last_error: self.last_error,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

#[derive(Debug, FromRow)]
struct AccountStatsRow {
    total: i64,
    reserved: i64,
    succeeded: i64,
    failed: i64,
    not_sent: i64,
    unknown: i64,
    bytes: i64,
    last_reserved_at: Option<DateTime<Utc>>,
    last_finished_at: Option<DateTime<Utc>>,
    oldest_counted_at: Option<DateTime<Utc>>,
    rate_limited_1h: i64,
}

#[derive(Debug, FromRow)]
struct DownloadEventRow {
    id: i64,
    account_id: i64,
    account_name: Option<String>,
    beatmapset_id: Option<i64>,
    job_id: Option<i64>,
    state: String,
    probe: bool,
    reserved_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    bytes: Option<i64>,
}

impl From<DownloadEventRow> for DownloadEventInfo {
    fn from(row: DownloadEventRow) -> Self {
        Self {
            id: row.id,
            account_id: row.account_id,
            account_name: row.account_name,
            beatmapset_id: row.beatmapset_id,
            job_id: row.job_id,
            state: row.state,
            probe: row.probe,
            reserved_at: row.reserved_at,
            finished_at: row.finished_at,
            bytes: row.bytes,
        }
    }
}

#[derive(Debug, FromRow)]
struct ApiQueryListRow {
    id: i64,
    kind: String,
    dedup_key: String,
    job_id: Option<i64>,
    set_id: Option<i64>,
    beatmap_id: Option<i64>,
    state: String,
    priority: i16,
    requested_at: DateTime<Utc>,
    run_after: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    lease_expires_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    known_missing_until: Option<DateTime<Utc>>,
    result_summary: Option<String>,
    metadata: Value,
}

impl From<ApiQueryListRow> for ApiQueryInfo {
    fn from(row: ApiQueryListRow) -> Self {
        Self {
            id: row.id,
            kind: row.kind,
            dedup_key: row.dedup_key,
            job_id: row.job_id,
            set_id: row.set_id,
            beatmap_id: row.beatmap_id,
            state: row.state,
            priority: row.priority,
            requested_at: row.requested_at,
            run_after: row.run_after,
            started_at: row.started_at,
            lease_expires_at: row.lease_expires_at,
            finished_at: row.finished_at,
            known_missing_until: row.known_missing_until,
            result_summary: row.result_summary,
            metadata: row.metadata,
        }
    }
}

#[derive(Debug, FromRow)]
struct ApiRequestEventRow {
    id: i64,
    query_id: Option<i64>,
    query_kind: Option<String>,
    source: String,
    state: String,
    reserved_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
}

impl From<ApiRequestEventRow> for ApiRequestEventInfo {
    fn from(row: ApiRequestEventRow) -> Self {
        Self {
            id: row.id,
            query_id: row.query_id,
            query_kind: row.query_kind,
            source: row.source,
            state: row.state,
            reserved_at: row.reserved_at,
            finished_at: row.finished_at,
        }
    }
}

#[derive(Debug, FromRow)]
struct CooldownRow {
    scope: String,
    until: DateTime<Utc>,
    backoff_level: i32,
    reason: Option<String>,
    updated_at: DateTime<Utc>,
}

impl From<CooldownRow> for CooldownInfo {
    fn from(row: CooldownRow) -> Self {
        let now = Utc::now();
        let remaining_seconds = row.until.signed_duration_since(now).num_seconds().max(0);
        Self {
            scope: row.scope,
            until: row.until,
            backoff_level: row.backoff_level,
            reason: row.reason,
            updated_at: row.updated_at,
            active: row.until > now,
            remaining_seconds,
        }
    }
}

fn usage_ratio(used: i64, limit: i64) -> f64 {
    if limit <= 0 {
        0.0
    } else {
        used as f64 / limit as f64
    }
}

fn normalize_choice(
    value: Option<String>,
    allowed: &[&str],
    field: &str,
) -> Result<Option<String>, WebError> {
    let value = value
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty());
    if let Some(value) = value.as_deref()
        && !allowed.contains(&value)
    {
        return Err(WebError::BadRequest(format!("invalid {field}")));
    }
    Ok(value)
}

fn normalize_limit(limit: Option<u32>) -> Result<u32, WebError> {
    let limit = limit.unwrap_or(DEFAULT_LIMIT);
    if limit == 0 {
        return Err(WebError::BadRequest(
            "limit must be between 1 and 200".into(),
        ));
    }
    Ok(limit.min(MAX_LIMIT))
}

fn validate_range(
    start: Option<DateTime<Utc>>,
    end: Option<DateTime<Utc>>,
    message: &str,
) -> Result<(), WebError> {
    if let (Some(start), Some(end)) = (start, end)
        && start >= end
    {
        return Err(WebError::BadRequest(message.into()));
    }
    Ok(())
}

fn truncate_page<T>(items: &mut Vec<T>, limit: u32) -> bool {
    let has_more = items.len() > limit as usize;
    if has_more {
        items.truncate(limit as usize);
    }
    has_more
}

fn cursor_pagination<T>(
    items: &[T],
    limit: u32,
    has_more: bool,
    id: impl Fn(&T) -> i64,
) -> UsagePagination {
    let next_cursor = if has_more { items.last().map(id) } else { None };
    UsagePagination {
        limit,
        has_more,
        next_cursor,
    }
}

/// 分页列出下载账号以及最近 24 小时额度使用情况. 会话内容永不返回.
#[utoipa::path(
    get,
    path = "/api/admin/accounts",
    tag = "admin",
    params(AccountListQuery),
    responses(
        (status = 200, body = AccountPage),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn list_accounts(
    State(state): State<AppState>,
    Query(query): Query<AccountListQuery>,
) -> Result<Json<AccountPage>, WebError> {
    let db = &state.jobs.mirror.db;
    validate_range(
        query.created_after,
        query.created_before,
        "created_after must be earlier than created_before",
    )?;
    let page = query.page.unwrap_or(1).max(1);
    let page_size = query
        .page_size
        .unwrap_or(DEFAULT_PAGE_SIZE)
        .clamp(1, MAX_PAGE_SIZE);
    let offset = i64::from(page - 1).saturating_mul(i64::from(page_size));
    let q = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let status = normalize_choice(query.status, ACCOUNT_STATUSES, "status")?;

    let list_sql = format!(
        "{ACCOUNT_USAGE_COLUMNS}{ACCOUNT_USAGE_FROM}{ACCOUNT_FILTERS} ORDER BY a.id DESC LIMIT $7 OFFSET $8"
    );
    let rows = sqlx::query_as::<_, AccountUsageRow>(&list_sql)
        .bind(query.id)
        .bind(query.enabled)
        .bind(q)
        .bind(query.created_after)
        .bind(query.created_before)
        .bind(status.as_deref())
        .bind(i64::from(page_size))
        .bind(offset)
        .fetch_all(&db.pool)
        .await?;

    let count_sql = format!("SELECT count(*)::bigint {ACCOUNT_USAGE_FROM}{ACCOUNT_FILTERS}");
    let total = sqlx::query_scalar::<_, i64>(&count_sql)
        .bind(query.id)
        .bind(query.enabled)
        .bind(q)
        .bind(query.created_after)
        .bind(query.created_before)
        .bind(status.as_deref())
        .fetch_one(&db.pool)
        .await?;

    let now = Utc::now();
    let items = rows.into_iter().map(|row| row.into_summary(now)).collect();
    let total_pages = if total <= 0 {
        0
    } else {
        total.saturating_add(i64::from(page_size) - 1) / i64::from(page_size)
    };
    Ok(Json(AccountPage {
        items,
        pagination: UsagePagePagination {
            page,
            page_size,
            total,
            total_pages,
        },
    }))
}

/// 获取单个下载账号的额度统计与最近 24 小时下载事件汇总. 不返回会话内容.
#[utoipa::path(
    get,
    path = "/api/admin/accounts/{id}",
    tag = "admin",
    params(("id" = i64, Path, description = "account id")),
    responses(
        (status = 200, body = AccountDetail),
        (status = 404, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn get_account(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<AccountDetail>, WebError> {
    let db = &state.jobs.mirror.db;
    let detail_sql = format!("{ACCOUNT_USAGE_COLUMNS}{ACCOUNT_USAGE_FROM} WHERE a.id = $1");
    let row = sqlx::query_as::<_, AccountUsageRow>(&detail_sql)
        .bind(id)
        .fetch_optional(&db.pool)
        .await?
        .ok_or_else(|| WebError::not_found(MissingReason::Missing))?;
    let stats = sqlx::query_as::<_, AccountStatsRow>(ACCOUNT_STATS_SQL)
        .bind(id)
        .fetch_one(&db.pool)
        .await?;

    let now = Utc::now();
    let account = row.into_summary(now);
    let daily_limit_i32 = account.daily_limit;
    let daily_limit = i64::from(daily_limit_i32);
    let used = account.used;
    let remaining = (daily_limit - used).max(0);
    let next_slot_at = if used >= daily_limit {
        stats
            .oldest_counted_at
            .map(|at| at + ChronoDuration::hours(QUOTA_WINDOW_HOURS))
    } else {
        None
    };
    let next_available_at = if account.enabled && account.has_session {
        match (
            next_slot_at,
            account.cooldown_until.filter(|until| *until > now),
        ) {
            (Some(slot), Some(cooldown)) => Some(slot.max(cooldown)),
            (Some(slot), None) => Some(slot),
            (None, Some(cooldown)) => Some(cooldown),
            (None, None) => None,
        }
    } else {
        None
    };

    Ok(Json(AccountDetail {
        account,
        quota: AccountQuota {
            window_hours: QUOTA_WINDOW_HOURS,
            daily_limit: daily_limit_i32,
            used,
            remaining,
            usage_ratio: usage_ratio(used, daily_limit),
            next_slot_at,
            next_available_at,
        },
        events: AccountEventStats {
            window_hours: QUOTA_WINDOW_HOURS,
            total: stats.total,
            reserved: stats.reserved,
            succeeded: stats.succeeded,
            failed: stats.failed,
            not_sent: stats.not_sent,
            unknown: stats.unknown,
            bytes: stats.bytes,
            last_reserved_at: stats.last_reserved_at,
            last_finished_at: stats.last_finished_at,
            rate_limited_1h: stats.rate_limited_1h,
        },
    }))
}

/// 按 id 倒序分页查询上游下载账号的下载事件历史.
#[utoipa::path(
    get,
    path = "/api/admin/download-events",
    tag = "admin",
    params(DownloadEventListQuery),
    responses(
        (status = 200, body = DownloadEventPage),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn list_download_events(
    State(state): State<AppState>,
    Query(query): Query<DownloadEventListQuery>,
) -> Result<Json<DownloadEventPage>, WebError> {
    validate_range(query.since, query.until, "since must be earlier than until")?;
    let state_filter = normalize_choice(query.state, DOWNLOAD_EVENT_STATES, "state")?;
    let limit = normalize_limit(query.limit)?;
    let fetch = i64::from(limit) + 1;
    let sql = format!(
        "{DOWNLOAD_EVENT_SELECT}
         WHERE ($1::bigint IS NULL OR e.id < $1)
           AND ($2::bigint IS NULL OR e.account_id = $2)
           AND ($3::bigint IS NULL OR e.beatmapset_id = $3)
           AND ($4::bigint IS NULL OR e.job_id = $4)
           AND ($5::text IS NULL OR e.state = $5)
           AND ($6::boolean IS NULL OR e.probe = $6)
           AND ($7::timestamptz IS NULL OR e.reserved_at >= $7)
           AND ($8::timestamptz IS NULL OR e.reserved_at < $8)
         ORDER BY e.id DESC
         LIMIT $9"
    );
    let mut rows = sqlx::query_as::<_, DownloadEventRow>(&sql)
        .bind(query.cursor)
        .bind(query.account_id)
        .bind(query.beatmapset_id)
        .bind(query.job_id)
        .bind(state_filter.as_deref())
        .bind(query.probe)
        .bind(query.since)
        .bind(query.until)
        .bind(fetch)
        .fetch_all(&state.jobs.mirror.db.pool)
        .await?;
    let has_more = truncate_page(&mut rows, limit);
    let pagination = cursor_pagination(&rows, limit, has_more, |row| row.id);
    let items = rows.into_iter().map(DownloadEventInfo::from).collect();
    Ok(Json(DownloadEventPage { items, pagination }))
}

/// 获取单条上游下载事件详情.
#[utoipa::path(
    get,
    path = "/api/admin/download-events/{id}",
    tag = "admin",
    params(("id" = i64, Path, description = "download event id")),
    responses(
        (status = 200, body = DownloadEventInfo),
        (status = 404, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn get_download_event(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<DownloadEventInfo>, WebError> {
    let sql = format!("{DOWNLOAD_EVENT_SELECT} WHERE e.id = $1");
    let row = sqlx::query_as::<_, DownloadEventRow>(&sql)
        .bind(id)
        .fetch_optional(&state.jobs.mirror.db.pool)
        .await?
        .ok_or_else(|| WebError::not_found(MissingReason::Missing))?;
    Ok(Json(DownloadEventInfo::from(row)))
}

/// 按 id 倒序分页查询 OSU 上游 API 查询历史.
#[utoipa::path(
    get,
    path = "/api/admin/api-queries",
    tag = "admin",
    params(ApiQueryListQuery),
    responses(
        (status = 200, body = ApiQueryPage),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn list_api_queries(
    State(state): State<AppState>,
    Query(query): Query<ApiQueryListQuery>,
) -> Result<Json<ApiQueryPage>, WebError> {
    validate_range(query.since, query.until, "since must be earlier than until")?;
    let kind_filter = normalize_choice(query.kind, API_QUERY_KINDS, "kind")?;
    let state_filter = normalize_choice(query.state, API_QUERY_STATES, "state")?;
    let limit = normalize_limit(query.limit)?;
    let fetch = i64::from(limit) + 1;
    let sql = format!(
        "{API_QUERY_SELECT}
         WHERE ($1::bigint IS NULL OR q.id < $1)
           AND ($2::text IS NULL OR q.kind = $2)
           AND ($3::text IS NULL OR q.state = $3)
           AND ($4::bigint IS NULL OR q.job_id = $4)
           AND ($5::bigint IS NULL OR q.set_id = $5)
           AND ($6::bigint IS NULL OR q.beatmap_id = $6)
           AND ($7::text IS NULL OR q.dedup_key = $7)
           AND ($8::timestamptz IS NULL OR q.requested_at >= $8)
           AND ($9::timestamptz IS NULL OR q.requested_at < $9)
         ORDER BY q.id DESC
         LIMIT $10"
    );
    let mut rows = sqlx::query_as::<_, ApiQueryListRow>(&sql)
        .bind(query.cursor)
        .bind(kind_filter.as_deref())
        .bind(state_filter.as_deref())
        .bind(query.job_id)
        .bind(query.set_id)
        .bind(query.beatmap_id)
        .bind(query.dedup_key.as_deref())
        .bind(query.since)
        .bind(query.until)
        .bind(fetch)
        .fetch_all(&state.jobs.mirror.db.pool)
        .await?;
    let has_more = truncate_page(&mut rows, limit);
    let pagination = cursor_pagination(&rows, limit, has_more, |row| row.id);
    let items = rows.into_iter().map(ApiQueryInfo::from).collect();
    Ok(Json(ApiQueryPage { items, pagination }))
}

/// 获取单条 OSU 上游 API 查询详情.
#[utoipa::path(
    get,
    path = "/api/admin/api-queries/{id}",
    tag = "admin",
    params(("id" = i64, Path, description = "api query id")),
    responses(
        (status = 200, body = ApiQueryInfo),
        (status = 404, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn get_api_query(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<ApiQueryInfo>, WebError> {
    let sql = format!("{API_QUERY_SELECT} WHERE q.id = $1");
    let row = sqlx::query_as::<_, ApiQueryListRow>(&sql)
        .bind(id)
        .fetch_optional(&state.jobs.mirror.db.pool)
        .await?
        .ok_or_else(|| WebError::not_found(MissingReason::Missing))?;
    Ok(Json(ApiQueryInfo::from(row)))
}

/// 按 id 倒序分页查询上游 API 请求事件历史.
#[utoipa::path(
    get,
    path = "/api/admin/api-request-events",
    tag = "admin",
    params(ApiRequestEventListQuery),
    responses(
        (status = 200, body = ApiRequestEventPage),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn list_api_request_events(
    State(state): State<AppState>,
    Query(query): Query<ApiRequestEventListQuery>,
) -> Result<Json<ApiRequestEventPage>, WebError> {
    validate_range(query.since, query.until, "since must be earlier than until")?;
    let source_filter = normalize_choice(query.source, API_SOURCES, "source")?;
    let state_filter = normalize_choice(query.state, API_EVENT_STATES, "state")?;
    let limit = normalize_limit(query.limit)?;
    let fetch = i64::from(limit) + 1;
    let sql = format!(
        "{API_REQUEST_EVENT_SELECT}
         WHERE ($1::bigint IS NULL OR e.id < $1)
           AND ($2::bigint IS NULL OR e.query_id = $2)
           AND ($3::text IS NULL OR e.source = $3)
           AND ($4::text IS NULL OR e.state = $4)
           AND ($5::timestamptz IS NULL OR e.reserved_at >= $5)
           AND ($6::timestamptz IS NULL OR e.reserved_at < $6)
         ORDER BY e.id DESC
         LIMIT $7"
    );
    let mut rows = sqlx::query_as::<_, ApiRequestEventRow>(&sql)
        .bind(query.cursor)
        .bind(query.query_id)
        .bind(source_filter.as_deref())
        .bind(state_filter.as_deref())
        .bind(query.since)
        .bind(query.until)
        .bind(fetch)
        .fetch_all(&state.jobs.mirror.db.pool)
        .await?;
    let has_more = truncate_page(&mut rows, limit);
    let pagination = cursor_pagination(&rows, limit, has_more, |row| row.id);
    let items = rows.into_iter().map(ApiRequestEventInfo::from).collect();
    Ok(Json(ApiRequestEventPage { items, pagination }))
}

/// 查询共享冷却 (ip / api 作用域) 的当前和历史状态.
#[utoipa::path(
    get,
    path = "/api/admin/cooldowns",
    tag = "admin",
    params(CooldownListQuery),
    responses(
        (status = 200, body = CooldownList),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn list_cooldowns(
    State(state): State<AppState>,
    Query(query): Query<CooldownListQuery>,
) -> Result<Json<CooldownList>, WebError> {
    let sql = r#"
        SELECT scope, until, backoff_level, reason, updated_at
        FROM service_cooldowns
        WHERE ($1::text IS NULL OR scope = $1)
          AND ($2::boolean IS NULL OR (until > now()) = $2)
          AND ($3::timestamptz IS NULL OR until >= $3)
          AND ($4::timestamptz IS NULL OR updated_at >= $4)
        ORDER BY until DESC, scope
    "#;
    let rows = sqlx::query_as::<_, CooldownRow>(sql)
        .bind(query.scope.as_deref())
        .bind(query.active)
        .bind(query.until_after)
        .bind(query.updated_since)
        .fetch_all(&state.jobs.mirror.db.pool)
        .await?;
    Ok(Json(CooldownList {
        items: rows.into_iter().map(CooldownInfo::from).collect(),
    }))
}

/// 本模块完整 /api/admin 路由; 鉴权由上层 admin router 的 guard 统一挂载.
pub(super) fn router() -> OpenApiRouter<super::AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_accounts))
        .routes(routes!(get_account))
        .routes(routes!(list_download_events))
        .routes(routes!(get_download_event))
        .routes(routes!(list_api_queries))
        .routes(routes!(get_api_query))
        .routes(routes!(list_api_request_events))
        .routes(routes!(list_cooldowns))
}

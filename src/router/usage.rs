use axum::{
    Json,
    extract::{Path, Query, State},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::{Duration as TimeDuration, OffsetDateTime};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    entity::usage::{
        AccountUsageRow, ApiQueryListRow, ApiRequestEventRow, CooldownRow, DownloadEventRow,
    },
    mapper::usage::{
        self as usage_mapper, AccountListFilter, ApiQueryFilter, ApiRequestEventFilter,
        CooldownFilter, DownloadEventFilter,
    },
};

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

#[derive(Debug, Serialize, ToSchema)]
pub struct UsagePagination {
    pub limit: u32,
    pub has_more: bool,
    pub next_cursor: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AccountListQuery {
    pub page: Option<u32>,
    pub page_size: Option<u32>,
    pub id: Option<i64>,
    #[serde(alias = "keyword")]
    pub q: Option<String>,
    pub enabled: Option<bool>,
    pub status: Option<String>,
    #[serde(alias = "from")]
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub created_after: Option<OffsetDateTime>,
    #[serde(alias = "to")]
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub created_before: Option<OffsetDateTime>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AccountSummary {
    pub id: i64,
    pub name: String,
    pub status: String,
    pub has_session: bool,
    pub enabled: bool,
    pub daily_limit: i32,
    pub used: i64,
    pub remaining: i64,
    pub usage_ratio: f64,
    #[serde(with = "time::serde::rfc3339::option")]
    pub cooldown_until: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_selected_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_reserved_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub session_updated_at: Option<OffsetDateTime>,
    pub last_error: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AccountQuota {
    pub window_hours: i64,
    pub daily_limit: i32,
    pub used: i64,
    pub remaining: i64,
    pub usage_ratio: f64,
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_slot_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_available_at: Option<OffsetDateTime>,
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
    pub bytes: i64,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_reserved_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_finished_at: Option<OffsetDateTime>,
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
    pub page: u32,
    pub page_size: u32,
    pub total: i64,
    pub total_pages: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AccountPage {
    pub items: Vec<AccountSummary>,
    pub pagination: UsagePagePagination,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DownloadEventListQuery {
    pub cursor: Option<i64>,
    pub limit: Option<u32>,
    pub account_id: Option<i64>,
    pub beatmapset_id: Option<i64>,
    pub job_id: Option<i64>,
    #[serde(alias = "status")]
    pub state: Option<String>,
    pub probe: Option<bool>,
    #[serde(alias = "from")]
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub since: Option<OffsetDateTime>,
    #[serde(alias = "to")]
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub until: Option<OffsetDateTime>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DownloadEventInfo {
    pub id: i64,
    pub account_id: i64,
    pub account_name: Option<String>,
    pub beatmapset_id: Option<i64>,
    pub job_id: Option<i64>,
    pub state: String,
    pub probe: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub reserved_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
    pub bytes: Option<i64>,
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

#[derive(Debug, Serialize, ToSchema)]
pub struct DownloadEventPage {
    pub items: Vec<DownloadEventInfo>,
    pub pagination: UsagePagination,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ApiQueryListQuery {
    pub cursor: Option<i64>,
    pub limit: Option<u32>,
    #[serde(alias = "action")]
    pub kind: Option<String>,
    #[serde(alias = "status")]
    pub state: Option<String>,
    pub job_id: Option<i64>,
    pub set_id: Option<i64>,
    pub beatmap_id: Option<i64>,
    pub dedup_key: Option<String>,
    #[serde(alias = "from")]
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub since: Option<OffsetDateTime>,
    #[serde(alias = "to")]
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub until: Option<OffsetDateTime>,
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
    #[serde(with = "time::serde::rfc3339")]
    pub requested_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub run_after: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub lease_expires_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub known_missing_until: Option<OffsetDateTime>,
    pub result_summary: Option<String>,
    pub metadata: Value,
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

#[derive(Debug, Serialize, ToSchema)]
pub struct ApiQueryPage {
    pub items: Vec<ApiQueryInfo>,
    pub pagination: UsagePagination,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ApiRequestEventListQuery {
    pub cursor: Option<i64>,
    pub limit: Option<u32>,
    pub query_id: Option<i64>,
    pub source: Option<String>,
    #[serde(alias = "status")]
    pub state: Option<String>,
    #[serde(alias = "from")]
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub since: Option<OffsetDateTime>,
    #[serde(alias = "to")]
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub until: Option<OffsetDateTime>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ApiRequestEventInfo {
    pub id: i64,
    pub query_id: Option<i64>,
    pub query_kind: Option<String>,
    pub source: String,
    pub state: String,
    #[serde(with = "time::serde::rfc3339")]
    pub reserved_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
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

#[derive(Debug, Serialize, ToSchema)]
pub struct ApiRequestEventPage {
    pub items: Vec<ApiRequestEventInfo>,
    pub pagination: UsagePagination,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CooldownListQuery {
    pub scope: Option<String>,
    pub active: Option<bool>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub until_after: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub updated_since: Option<OffsetDateTime>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CooldownInfo {
    pub scope: String,
    #[serde(with = "time::serde::rfc3339")]
    pub until: OffsetDateTime,
    pub backoff_level: i32,
    pub reason: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    pub active: bool,
    pub remaining_seconds: i64,
}

impl From<CooldownRow> for CooldownInfo {
    fn from(row: CooldownRow) -> Self {
        let now = OffsetDateTime::now_utc();
        let remaining_seconds = (row.until - now).whole_seconds().max(0);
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

#[derive(Debug, Serialize, ToSchema)]
pub struct CooldownList {
    pub items: Vec<CooldownInfo>,
}

fn account_status(row: &AccountUsageRow, now: OffsetDateTime) -> &'static str {
    if !row.enabled {
        "disabled"
    } else if !row.has_session {
        "missing_session"
    } else if row.cooldown_until.is_some_and(|until| until > now) {
        "cooling"
    } else if row.used_24h >= i64::from(row.daily_limit) {
        "exhausted"
    } else {
        "available"
    }
}

fn account_summary_from_row(row: AccountUsageRow, now: OffsetDateTime) -> AccountSummary {
    let used = row.used_24h;
    let daily_limit = i64::from(row.daily_limit);
    let status = account_status(&row, now).to_owned();
    AccountSummary {
        id: row.id,
        name: row.name,
        status,
        has_session: row.has_session,
        enabled: row.enabled,
        daily_limit: row.daily_limit,
        used,
        remaining: (daily_limit - used).max(0),
        usage_ratio: usage_ratio(used, daily_limit),
        cooldown_until: row.cooldown_until,
        last_selected_at: row.last_selected_at,
        last_reserved_at: row.last_reserved_at,
        session_updated_at: row.session_updated_at,
        last_error: row.last_error,
        created_at: row.created_at,
        updated_at: row.updated_at,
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
    start: Option<OffsetDateTime>,
    end: Option<OffsetDateTime>,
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
    let pool = &state.jobs.mirror.db.pool;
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
    let filter = AccountListFilter {
        id: query.id,
        enabled: query.enabled,
        keyword: q,
        created_after: query.created_after,
        created_before: query.created_before,
        status: status.as_deref(),
    };

    let (rows, total) = tokio::try_join!(
        usage_mapper::list_accounts(pool, &filter, i64::from(page_size), offset),
        usage_mapper::count_accounts(pool, &filter),
    )?;

    let now = OffsetDateTime::now_utc();
    let items = rows
        .into_iter()
        .map(|row| account_summary_from_row(row, now))
        .collect();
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
    let pool = &state.jobs.mirror.db.pool;
    let (row, stats) = tokio::try_join!(
        usage_mapper::find_account_usage(pool, id),
        usage_mapper::fetch_account_stats(pool, id),
    )?;
    let row = row.ok_or_else(|| WebError::not_found(MissingReason::Missing))?;

    let now = OffsetDateTime::now_utc();
    let account = account_summary_from_row(row, now);
    let daily_limit_i32 = account.daily_limit;
    let daily_limit = i64::from(daily_limit_i32);
    let used = account.used;
    let remaining = (daily_limit - used).max(0);
    let next_slot_at = if used >= daily_limit {
        stats
            .oldest_counted_at
            .map(|at| at + TimeDuration::hours(QUOTA_WINDOW_HOURS))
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
    let filter = DownloadEventFilter {
        cursor: query.cursor,
        account_id: query.account_id,
        beatmapset_id: query.beatmapset_id,
        job_id: query.job_id,
        state: state_filter.as_deref(),
        probe: query.probe,
        since: query.since,
        until: query.until,
    };
    let mut rows =
        usage_mapper::list_download_events(&state.jobs.mirror.db.pool, &filter, fetch).await?;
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
    let row = usage_mapper::find_download_event(&state.jobs.mirror.db.pool, id)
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
    let filter = ApiQueryFilter {
        cursor: query.cursor,
        kind: kind_filter.as_deref(),
        state: state_filter.as_deref(),
        job_id: query.job_id,
        set_id: query.set_id,
        beatmap_id: query.beatmap_id,
        dedup_key: query.dedup_key.as_deref(),
        since: query.since,
        until: query.until,
    };
    let mut rows =
        usage_mapper::list_api_queries(&state.jobs.mirror.db.pool, &filter, fetch).await?;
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
    let row = usage_mapper::find_api_query(&state.jobs.mirror.db.pool, id)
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
    let filter = ApiRequestEventFilter {
        cursor: query.cursor,
        query_id: query.query_id,
        source: source_filter.as_deref(),
        state: state_filter.as_deref(),
        since: query.since,
        until: query.until,
    };
    let mut rows =
        usage_mapper::list_api_request_events(&state.jobs.mirror.db.pool, &filter, fetch).await?;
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
    let filter = CooldownFilter {
        scope: query.scope.as_deref(),
        active: query.active,
        until_after: query.until_after,
        updated_since: query.updated_since,
    };
    let rows = usage_mapper::list_cooldowns(&state.jobs.mirror.db.pool, &filter).await?;
    Ok(Json(CooldownList {
        items: rows.into_iter().map(CooldownInfo::from).collect(),
    }))
}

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

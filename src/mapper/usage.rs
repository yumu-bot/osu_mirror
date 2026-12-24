use sqlx::PgPool;
use time::OffsetDateTime;

use crate::entity::usage::{
    AccountStatsRow, AccountUsageRow, ApiQueryListRow, ApiRequestEventRow, CooldownRow,
    DownloadEventRow,
};

// 不查询 osu_session, 只暴露 has_session.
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

const COOLDOWN_LIST_SQL: &str = r#"
SELECT scope, until, backoff_level, reason, updated_at
FROM service_cooldowns
WHERE ($1::text IS NULL OR scope = $1)
  AND ($2::boolean IS NULL OR (until > now()) = $2)
  AND ($3::timestamptz IS NULL OR until >= $3)
  AND ($4::timestamptz IS NULL OR updated_at >= $4)
ORDER BY until DESC, scope
"#;

pub struct AccountListFilter<'a> {
    pub id: Option<i64>,
    pub enabled: Option<bool>,
    pub keyword: Option<&'a str>,
    pub created_after: Option<OffsetDateTime>,
    pub created_before: Option<OffsetDateTime>,
    pub status: Option<&'a str>,
}

pub struct DownloadEventFilter<'a> {
    pub cursor: Option<i64>,
    pub account_id: Option<i64>,
    pub beatmapset_id: Option<i64>,
    pub job_id: Option<i64>,
    pub state: Option<&'a str>,
    pub probe: Option<bool>,
    pub since: Option<OffsetDateTime>,
    pub until: Option<OffsetDateTime>,
}

pub struct ApiQueryFilter<'a> {
    pub cursor: Option<i64>,
    pub kind: Option<&'a str>,
    pub state: Option<&'a str>,
    pub job_id: Option<i64>,
    pub set_id: Option<i64>,
    pub beatmap_id: Option<i64>,
    pub dedup_key: Option<&'a str>,
    pub since: Option<OffsetDateTime>,
    pub until: Option<OffsetDateTime>,
}

pub struct ApiRequestEventFilter<'a> {
    pub cursor: Option<i64>,
    pub query_id: Option<i64>,
    pub source: Option<&'a str>,
    pub state: Option<&'a str>,
    pub since: Option<OffsetDateTime>,
    pub until: Option<OffsetDateTime>,
}

pub struct CooldownFilter<'a> {
    pub scope: Option<&'a str>,
    pub active: Option<bool>,
    pub until_after: Option<OffsetDateTime>,
    pub updated_since: Option<OffsetDateTime>,
}

pub async fn list_accounts(
    pool: &PgPool,
    filter: &AccountListFilter<'_>,
    limit: i64,
    offset: i64,
) -> sqlx::Result<Vec<AccountUsageRow>> {
    static LIST_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
            "{ACCOUNT_USAGE_COLUMNS}{ACCOUNT_USAGE_FROM}{ACCOUNT_FILTERS} ORDER BY a.id DESC LIMIT $7 OFFSET $8"
        )
    });
    sqlx::query_as::<_, AccountUsageRow>(sqlx::AssertSqlSafe(LIST_SQL.as_str()))
        .bind(filter.id)
        .bind(filter.enabled)
        .bind(filter.keyword)
        .bind(filter.created_after)
        .bind(filter.created_before)
        .bind(filter.status)
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await
}

pub async fn count_accounts(pool: &PgPool, filter: &AccountListFilter<'_>) -> sqlx::Result<i64> {
    static COUNT_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!("SELECT count(*)::bigint {ACCOUNT_USAGE_FROM}{ACCOUNT_FILTERS}")
    });
    sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(COUNT_SQL.as_str()))
        .bind(filter.id)
        .bind(filter.enabled)
        .bind(filter.keyword)
        .bind(filter.created_after)
        .bind(filter.created_before)
        .bind(filter.status)
        .fetch_one(pool)
        .await
}

pub async fn find_account_usage(pool: &PgPool, id: i64) -> sqlx::Result<Option<AccountUsageRow>> {
    static DETAIL_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!("{ACCOUNT_USAGE_COLUMNS}{ACCOUNT_USAGE_FROM} WHERE a.id = $1")
    });
    sqlx::query_as::<_, AccountUsageRow>(sqlx::AssertSqlSafe(DETAIL_SQL.as_str()))
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn fetch_account_stats(pool: &PgPool, id: i64) -> sqlx::Result<AccountStatsRow> {
    sqlx::query_as::<_, AccountStatsRow>(ACCOUNT_STATS_SQL)
        .bind(id)
        .fetch_one(pool)
        .await
}

pub async fn list_download_events(
    pool: &PgPool,
    filter: &DownloadEventFilter<'_>,
    fetch_limit: i64,
) -> sqlx::Result<Vec<DownloadEventRow>> {
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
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
        )
    });
    sqlx::query_as::<_, DownloadEventRow>(sqlx::AssertSqlSafe(SQL.as_str()))
        .bind(filter.cursor)
        .bind(filter.account_id)
        .bind(filter.beatmapset_id)
        .bind(filter.job_id)
        .bind(filter.state)
        .bind(filter.probe)
        .bind(filter.since)
        .bind(filter.until)
        .bind(fetch_limit)
        .fetch_all(pool)
        .await
}

pub async fn find_download_event(pool: &PgPool, id: i64) -> sqlx::Result<Option<DownloadEventRow>> {
    static SQL: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| format!("{DOWNLOAD_EVENT_SELECT} WHERE e.id = $1"));
    sqlx::query_as::<_, DownloadEventRow>(sqlx::AssertSqlSafe(SQL.as_str()))
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn list_api_queries(
    pool: &PgPool,
    filter: &ApiQueryFilter<'_>,
    fetch_limit: i64,
) -> sqlx::Result<Vec<ApiQueryListRow>> {
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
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
        )
    });
    sqlx::query_as::<_, ApiQueryListRow>(sqlx::AssertSqlSafe(SQL.as_str()))
        .bind(filter.cursor)
        .bind(filter.kind)
        .bind(filter.state)
        .bind(filter.job_id)
        .bind(filter.set_id)
        .bind(filter.beatmap_id)
        .bind(filter.dedup_key)
        .bind(filter.since)
        .bind(filter.until)
        .bind(fetch_limit)
        .fetch_all(pool)
        .await
}

pub async fn find_api_query(pool: &PgPool, id: i64) -> sqlx::Result<Option<ApiQueryListRow>> {
    static SQL: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| format!("{API_QUERY_SELECT} WHERE q.id = $1"));
    sqlx::query_as::<_, ApiQueryListRow>(sqlx::AssertSqlSafe(SQL.as_str()))
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn list_api_request_events(
    pool: &PgPool,
    filter: &ApiRequestEventFilter<'_>,
    fetch_limit: i64,
) -> sqlx::Result<Vec<ApiRequestEventRow>> {
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
            "{API_REQUEST_EVENT_SELECT}
             WHERE ($1::bigint IS NULL OR e.id < $1)
               AND ($2::bigint IS NULL OR e.query_id = $2)
               AND ($3::text IS NULL OR e.source = $3)
               AND ($4::text IS NULL OR e.state = $4)
               AND ($5::timestamptz IS NULL OR e.reserved_at >= $5)
               AND ($6::timestamptz IS NULL OR e.reserved_at < $6)
             ORDER BY e.id DESC
             LIMIT $7"
        )
    });
    sqlx::query_as::<_, ApiRequestEventRow>(sqlx::AssertSqlSafe(SQL.as_str()))
        .bind(filter.cursor)
        .bind(filter.query_id)
        .bind(filter.source)
        .bind(filter.state)
        .bind(filter.since)
        .bind(filter.until)
        .bind(fetch_limit)
        .fetch_all(pool)
        .await
}

pub async fn list_cooldowns(
    pool: &PgPool,
    filter: &CooldownFilter<'_>,
) -> sqlx::Result<Vec<CooldownRow>> {
    sqlx::query_as::<_, CooldownRow>(COOLDOWN_LIST_SQL)
        .bind(filter.scope)
        .bind(filter.active)
        .bind(filter.until_after)
        .bind(filter.updated_since)
        .fetch_all(pool)
        .await
}

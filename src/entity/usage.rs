use serde_json::Value;
use sqlx::FromRow;
use time::OffsetDateTime;

#[derive(Debug, FromRow)]
pub struct AccountUsageRow {
    pub id: i64,
    pub name: String,
    pub enabled: bool,
    pub daily_limit: i32,
    pub cooldown_until: Option<OffsetDateTime>,
    pub last_selected_at: Option<OffsetDateTime>,
    pub session_updated_at: Option<OffsetDateTime>,
    pub last_error: Option<String>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub has_session: bool,
    pub used_24h: i64,
    pub last_reserved_at: Option<OffsetDateTime>,
}

#[derive(Debug, FromRow)]
pub struct AccountStatsRow {
    pub total: i64,
    pub reserved: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub not_sent: i64,
    pub unknown: i64,
    pub bytes: i64,
    pub last_reserved_at: Option<OffsetDateTime>,
    pub last_finished_at: Option<OffsetDateTime>,
    pub oldest_counted_at: Option<OffsetDateTime>,
    pub rate_limited_1h: i64,
}

#[derive(Debug, FromRow)]
pub struct DownloadEventRow {
    pub id: i64,
    pub account_id: i64,
    pub account_name: Option<String>,
    pub beatmapset_id: Option<i64>,
    pub job_id: Option<i64>,
    pub state: String,
    pub probe: bool,
    pub reserved_at: OffsetDateTime,
    pub finished_at: Option<OffsetDateTime>,
    pub bytes: Option<i64>,
}

#[derive(Debug, FromRow)]
pub struct ApiQueryListRow {
    pub id: i64,
    pub kind: String,
    pub dedup_key: String,
    pub job_id: Option<i64>,
    pub set_id: Option<i64>,
    pub beatmap_id: Option<i64>,
    pub state: String,
    pub priority: i16,
    pub requested_at: OffsetDateTime,
    pub run_after: OffsetDateTime,
    pub started_at: Option<OffsetDateTime>,
    pub lease_expires_at: Option<OffsetDateTime>,
    pub finished_at: Option<OffsetDateTime>,
    pub known_missing_until: Option<OffsetDateTime>,
    pub result_summary: Option<String>,
    pub metadata: Value,
}

#[derive(Debug, FromRow)]
pub struct ApiRequestEventRow {
    pub id: i64,
    pub query_id: Option<i64>,
    pub query_kind: Option<String>,
    pub source: String,
    pub state: String,
    pub reserved_at: OffsetDateTime,
    pub finished_at: Option<OffsetDateTime>,
}

#[derive(Debug, FromRow)]
pub struct CooldownRow {
    pub scope: String,
    pub until: OffsetDateTime,
    pub backoff_level: i32,
    pub reason: Option<String>,
    pub updated_at: OffsetDateTime,
}

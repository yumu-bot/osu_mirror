use serde_json::Value as JsonValue;
use time::OffsetDateTime;

#[derive(Debug, sqlx::FromRow)]
pub struct AdminEventRow {
    pub id: i64,
    pub action: String,
    pub object_type: String,
    pub object_id: Option<i64>,
    pub result: String,
    pub detail: Option<String>,
    pub at: OffsetDateTime,
}

#[derive(Debug, sqlx::FromRow)]
pub struct JobHistoryRow {
    pub id: i64,
    pub kind: String,
    pub dedup_key: String,
    pub beatmapset_id: Option<i64>,
    pub official_set_id: Option<i64>,
    pub state: String,
    pub priority: i16,
    pub run_after: OffsetDateTime,
    pub attempts: i32,
    pub lease_owner: Option<String>,
    pub lease_expires_at: Option<OffsetDateTime>,
    pub fencing: i64,
    pub cancel_requested: bool,
    pub error_summary: Option<String>,
    pub metadata: Option<JsonValue>,
    pub created_at: OffsetDateTime,
    pub started_at: Option<OffsetDateTime>,
    pub finished_at: Option<OffsetDateTime>,
}

#[derive(Debug, sqlx::FromRow)]
pub struct ManagedFileRow {
    pub id: i64,
    pub rel_path: String,
    pub category: String,
    pub owner_job_id: Option<i64>,
    pub status: String,
    pub size: Option<i64>,
    pub created_at: OffsetDateTime,
    pub expires_at: Option<OffsetDateTime>,
    pub deleted_at: Option<OffsetDateTime>,
    pub last_error: Option<String>,
}

#[derive(Debug, sqlx::FromRow)]
pub struct CleanupHistoryRow {
    pub id: i64,
    pub state: String,
    pub error_summary: Option<String>,
    pub created_at: OffsetDateTime,
    pub started_at: Option<OffsetDateTime>,
    pub finished_at: Option<OffsetDateTime>,
    pub report: Option<JsonValue>,
}

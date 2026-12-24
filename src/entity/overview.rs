use serde::Serialize;
use time::OffsetDateTime;
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct BeatmapsetOverview {
    pub total: i64,
    pub ready: i64,
    pub pending: i64,
    pub disabled: i64,
    pub update_enabled: i64,
    pub official: i64,
    pub upload: i64,
    pub due_checks: i64,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_updated_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct JobKindStats {
    pub kind: String,
    pub total: i64,
    pub queued: i64,
    pub running: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub cancelled: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct JobTotals {
    pub total: i64,
    pub queued: i64,
    pub running: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub cancelled: i64,
    pub oldest_queued_at: Option<OffsetDateTime>,
    pub oldest_running_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct AccountOverview {
    pub total: i64,
    pub enabled: i64,
    pub with_session: i64,
    pub cooling_down: i64,
    pub exhausted: i64,
    pub daily_capacity: i64,
    pub used_24h: i64,
    pub remaining_24h: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DownloadTotals {
    pub events_total: i64,
    pub reserved: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub not_sent: i64,
    pub unknown: i64,
    pub bytes_succeeded: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct BlobStorageStats {
    pub total: i64,
    pub pending: i64,
    pub present: i64,
    pub deleting: i64,
    pub deleted: i64,
    pub error: i64,
    pub bytes_present: i64,
    pub bytes_pending_or_error: i64,
    pub unreferenced: i64,
    pub bytes_unreferenced: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct ManagedStorageStats {
    pub total: i64,
    pub planned: i64,
    pub present: i64,
    pub deleting: i64,
    pub deleted: i64,
    pub error: i64,
    pub active: i64,
    pub expired: i64,
    pub bytes_present: i64,
    pub bytes_expired: i64,
    pub unknown_size: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct ReferenceStorageStats {
    pub files: i64,
    pub file_bytes: i64,
    pub beatmaps: i64,
    pub referenced_blobs: i64,
    pub referenced_blob_bytes: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct ApiEventStats {
    pub total: i64,
    pub counted: i64,
    pub reserved: i64,
    pub sent: i64,
    pub failed: i64,
    pub not_sent: i64,
    pub unknown: i64,
    pub background: i64,
    pub admin: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct ApiQueryStats {
    pub total: i64,
    pub queued: i64,
    pub running: i64,
    pub done: i64,
    pub failed: i64,
    pub cancelled: i64,
    pub known_missing: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct BlobInfo {
    pub hash: String,
    pub size: i64,
    pub crc32: i64,
    pub status: String,
    #[serde(with = "time::serde::rfc3339::option")]
    pub unreferenced_since: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub deleted_at: Option<OffsetDateTime>,
    pub last_error: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub file_refs: i64,
    pub beatmap_refs: i64,
    pub job_refs: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct ManagedFileInfo {
    pub id: i64,
    pub rel_path: String,
    pub category: String,
    pub owner_job_id: Option<i64>,
    pub status: String,
    pub size: Option<i64>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub deleted_at: Option<OffsetDateTime>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct JobSummary {
    pub id: i64,
    pub kind: String,
    pub state: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct BlobCleanupPreview {
    pub candidates: i64,
    pub bytes: i64,
    pub blocked_current: i64,
    pub blocked_job: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct ManagedCleanupPreview {
    pub candidates: i64,
    pub bytes: i64,
    pub unknown_size: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct BlobFileReferenceRow {
    pub id: i64,
    pub set_id: i64,
    pub official_set_id: i64,
    pub path: String,
    pub size: i64,
    pub role: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct BlobBeatmapReferenceRow {
    pub id: i64,
    pub set_id: i64,
    pub official_set_id: i64,
    pub beatmap_id: i64,
    pub difficulty: String,
    pub active: bool,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct BlobJobReferenceRow {
    pub job_id: i64,
    pub ref_kind: String,
    pub job_kind: Option<String>,
    pub job_state: Option<String>,
    pub expires_at: OffsetDateTime,
    pub blocking: bool,
}

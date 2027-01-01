use serde::Serialize;
use time::OffsetDateTime;
use utoipa::ToSchema;

#[derive(Debug, sqlx::FromRow)]
pub struct BeatmapsetListRow {
    pub id: i64,
    pub official_set_id: i64,
    pub title: String,
    pub artist: String,
    pub creator: String,
    pub status: String,
    pub source: String,
    pub ready: bool,
    pub incomplete: bool,
    pub checksum_failed: Option<bool>,
    pub update_enabled: bool,
    pub disabled: bool,
    pub disabled_at: Option<OffsetDateTime>,
    pub disable_reason: Option<String>,
    pub generation: i64,
    pub last_updated: Option<OffsetDateTime>,
    pub last_checked_at: Option<OffsetDateTime>,
    pub next_check_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub beatmap_count: i64,
    pub active_beatmap_count: i64,
    pub file_count: i64,
    pub total_size: i64,
}

#[derive(Debug, sqlx::FromRow)]
pub struct BeatmapsetDetailRow {
    pub id: i64,
    pub official_set_id: i64,
    pub title: String,
    pub artist: String,
    pub creator: String,
    pub title_override: Option<String>,
    pub artist_override: Option<String>,
    pub creator_override: Option<String>,
    pub status: String,
    pub source: String,
    pub generation: i64,
    pub ready: bool,
    pub incomplete: bool,
    pub checksum_failed: Option<bool>,
    pub update_enabled: bool,
    pub disabled: bool,
    pub disabled_at: Option<OffsetDateTime>,
    pub disable_reason: Option<String>,
    pub upstream_state: Option<String>,
    pub last_updated: Option<OffsetDateTime>,
    pub last_checked_at: Option<OffsetDateTime>,
    pub next_check_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub beatmap_count: i64,
    pub active_beatmap_count: i64,
    pub file_count: i64,
    pub total_size: i64,
}

#[derive(Debug, sqlx::FromRow, Serialize, ToSchema)]
pub struct BeatmapListView {
    pub id: i64,
    pub set_id: i64,
    pub official_set_id: i64,
    pub set_title: String,
    pub beatmap_id: i64,
    pub checksum: Option<String>,
    pub difficulty: String,
    pub mode: i16,
    pub stars: Option<f64>,
    pub active: bool,
    pub audio_path: Option<String>,
    pub background_path: Option<String>,
    pub video_path: Option<String>,
    pub osu_size: Option<i64>,
}

#[derive(Debug, sqlx::FromRow)]
pub struct OsuExportRow {
    pub beatmap_id: i64,
    pub mode: i16,
    pub hash: String,
    pub size: i64,
    pub crc32: i64,
}

#[derive(Debug, sqlx::FromRow, Serialize, ToSchema)]
pub struct FileListView {
    pub id: i64,
    pub set_id: i64,
    pub official_set_id: i64,
    pub set_title: String,
    pub path: String,
    pub blob_hash: String,
    pub size: i64,
    pub role: String,
    pub referenced_video: bool,
    pub blob_status: Option<String>,
}

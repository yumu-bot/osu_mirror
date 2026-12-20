use serde::{Deserialize, Deserializer, Serialize};
use time::OffsetDateTime;
use utoipa::{IntoParams, ToSchema};

use crate::db::{AccountRow, BeatmapRow, BeatmapsetRow, JobRow, JobState, SetSource};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MissingReason {
    Missing,
    Queued,
    Downloading,
    Disabled,
}

#[derive(Debug, Default, Serialize, ToSchema)]
pub struct ErrorBody {
    pub error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<MissingReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing_ids: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_seconds: Option<u64>,
}

impl ErrorBody {
    pub fn new(error: &str) -> Self {
        Self {
            error: error.into(),
            ..Default::default()
        }
    }

    pub fn with_message(error: &str, message: String) -> Self {
        Self {
            error: error.into(),
            message: Some(message),
            ..Default::default()
        }
    }
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct VideoQuery {
    /// false 时省略视频, 默认 true
    pub video: Option<bool>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DeleteSetQuery {
    /// true 时永久删除谱面集及关联任务, 默认仅禁用.
    pub hard: Option<bool>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct UploadQuery {
    pub set_id: u32,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BeatmapInfo {
    pub beatmap_id: u32,
    pub difficulty: String,
    pub mode: i16,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BeatmapsetInfo {
    pub id: u32,
    pub title: String,
    pub artist: String,
    pub creator: String,
    pub status: String,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_updated: Option<OffsetDateTime>,
    pub has_video: bool,
    pub beatmaps: Vec<BeatmapInfo>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AdminBeatmapsetInfo {
    #[serde(flatten)]
    pub info: BeatmapsetInfo,
    pub source: String,
    pub ready: bool,
    pub incomplete: bool,
    pub checksum_failed: Option<bool>,
    pub update_enabled: bool,
}

impl BeatmapsetInfo {
    pub fn from_rows(set: &BeatmapsetRow, beatmaps: &[BeatmapRow]) -> Self {
        Self {
            id: set.official_set_id as u32,
            title: set
                .title_override
                .clone()
                .unwrap_or_else(|| set.title.clone()),
            artist: set
                .artist_override
                .clone()
                .unwrap_or_else(|| set.artist.clone()),
            creator: set
                .creator_override
                .clone()
                .unwrap_or_else(|| set.creator.clone()),
            status: set.status.clone(),
            last_updated: set.last_updated,
            has_video: beatmaps.iter().any(|m| m.video_path.is_some()),
            beatmaps: beatmaps
                .iter()
                .map(|m| BeatmapInfo {
                    beatmap_id: m.beatmap_id as u32,
                    difficulty: m.difficulty.clone(),
                    mode: m.mode,
                })
                .collect(),
        }
    }
}

impl AdminBeatmapsetInfo {
    pub fn from_rows(set: &BeatmapsetRow, beatmaps: &[BeatmapRow]) -> Self {
        Self {
            info: BeatmapsetInfo::from_rows(set, beatmaps),
            source: match set.source {
                SetSource::Official => "official",
                SetSource::Upload => "upload",
            }
            .into(),
            ready: set.ready,
            incomplete: set.metadata["incomplete"] == true,
            checksum_failed: set.metadata["checksum_failed"].as_bool(),
            update_enabled: set.update_enabled,
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct PackRequest {
    pub set_ids: Vec<u32>,
    pub video: Option<bool>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PackDescription {
    pub id: String,
    pub set_ids: Vec<u32>,
    pub video: bool,
    pub download_path: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct JobStatus {
    pub id: i64,
    pub kind: String,
    pub state: String,
    pub error_summary: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
}

impl JobStatus {
    pub fn from_row(row: &JobRow) -> Self {
        Self {
            id: row.id,
            kind: row.kind.as_str().into(),
            state: job_state_str(row.state).into(),
            error_summary: row.error_summary.as_ref().and_then(|_| match row.state {
                JobState::Failed => Some("preparation_failed".into()),
                JobState::Queued | JobState::Running => Some("waiting_or_retrying".into()),
                _ => None,
            }),
            created_at: row.created_at,
            started_at: row.started_at,
            finished_at: row.finished_at,
        }
    }
}

pub fn job_state_str(state: JobState) -> &'static str {
    match state {
        JobState::Queued => "queued",
        JobState::Running => "running",
        JobState::Succeeded => "succeeded",
        JobState::Failed => "failed",
        JobState::Cancelled => "cancelled",
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct UploadAccepted {
    pub job_id: i64,
    pub set_id: u32,
    pub reused: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CheckAccepted {
    pub job_id: i64,
    pub reused: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AccountInfo {
    pub id: i64,
    pub name: String,
    pub has_session: bool,
    pub enabled: bool,
    pub daily_limit: i32,
    #[serde(with = "time::serde::rfc3339::option")]
    pub cooldown_until: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_selected_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub session_updated_at: Option<OffsetDateTime>,
    pub last_error: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

impl AccountInfo {
    pub fn from_row(row: &AccountRow) -> Self {
        Self {
            id: row.id,
            name: row.name.clone(),
            has_session: row.has_session(),
            enabled: row.enabled,
            daily_limit: row.daily_limit,
            cooldown_until: row.cooldown_until,
            last_selected_at: row.last_selected_at,
            session_updated_at: row.session_updated_at,
            last_error: row.last_error.clone(),
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct AccountCreate {
    pub name: String,
    pub session: String,
    pub daily_limit: i32,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct AccountUpdate {
    pub session: Option<String>,
    pub daily_limit: Option<i32>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Default, Deserialize, ToSchema)]
pub struct PatchBeatmapset {
    #[serde(default, deserialize_with = "double_option")]
    pub title_override: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub artist_override: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    pub creator_override: Option<Option<String>>,
    pub update_enabled: Option<bool>,
}

/// 外层 None 保持不变, JSON null 清除覆盖.
fn double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Serialize, Deserialize, Default, ToSchema)]
pub struct BlockedReferences {
    #[serde(default)]
    pub current: u64,
    #[serde(default)]
    pub job: u64,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct CleanupFailure {
    pub category: String,
    pub id: String,
    pub error: String,
}

#[derive(Debug, Serialize, Deserialize, Default, ToSchema)]
pub struct CleanupReport {
    #[serde(default)]
    pub scanned: u64,
    #[serde(default)]
    pub deleted: u64,
    #[serde(default)]
    pub released_bytes: u64,
    #[serde(default)]
    pub failed: u64,
    #[serde(default)]
    pub blocked_references: BlockedReferences,
    #[serde(default)]
    pub failures: Vec<CleanupFailure>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CleanupJobStatus {
    pub job_id: i64,
    pub state: String,
    pub report: Option<CleanupReport>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct HealthStatus {
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub storage: Option<bool>,
}

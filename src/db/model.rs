use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use sqlx::postgres::{PgArgumentBuffer, PgTypeInfo, PgValueRef};
use sqlx::{Decode, Encode, Postgres, Type};
use time::{Duration as TimeDuration, OffsetDateTime};

/// osu_session 明文仅经 expose 访问; Debug/Serialize 永远脱敏.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionBytes(Vec<u8>);

impl SessionBytes {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub fn expose(&self) -> &[u8] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<Vec<u8>> for SessionBytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }
}

impl std::fmt::Debug for SessionBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SessionBytes(<redacted {} bytes>)", self.0.len())
    }
}

impl Serialize for SessionBytes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str("<redacted>")
    }
}

impl Type<Postgres> for SessionBytes {
    fn type_info() -> PgTypeInfo {
        <Vec<u8> as Type<Postgres>>::type_info()
    }

    fn compatible(ty: &PgTypeInfo) -> bool {
        <Vec<u8> as Type<Postgres>>::compatible(ty)
    }
}

impl<'r> Decode<'r, Postgres> for SessionBytes {
    fn decode(
        value: PgValueRef<'r>,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync + 'static>> {
        Ok(Self(<Vec<u8> as Decode<'r, Postgres>>::decode(value)?))
    }
}

impl<'q> Encode<'q, Postgres> for SessionBytes {
    fn encode_by_ref(
        &self,
        buf: &mut PgArgumentBuffer,
    ) -> Result<sqlx::encode::IsNull, Box<dyn std::error::Error + Send + Sync + 'static>> {
        <Vec<u8> as Encode<'q, Postgres>>::encode_by_ref(&self.0, buf)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum SetSource {
    Official,
    Upload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum FileRole {
    Osu,
    Audio,
    Background,
    Video,
    Storyboard,
    Other,
}

impl FileRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Osu => "osu",
            Self::Audio => "audio",
            Self::Background => "background",
            Self::Video => "video",
            Self::Storyboard => "storyboard",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum BlobStatus {
    Pending,
    Present,
    Deleting,
    Deleted,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum BlobRefKind {
    Import,
    Pack,
    Read,
}

impl BlobRefKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Import => "import",
            Self::Pack => "pack",
            Self::Read => "read",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum ManagedCategory {
    Staging,
    Download,
    Extract,
    Orphan,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum ManagedStatus {
    Planned,
    Present,
    Deleting,
    Deleted,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum JobKind {
    PrepareSet,
    CheckUpdate,
    Import,
    Cleanup,
    ResolveBeatmap,
    Read,
}

impl JobKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PrepareSet => "prepare_set",
            Self::CheckUpdate => "check_update",
            Self::Import => "import",
            Self::Cleanup => "cleanup",
            Self::ResolveBeatmap => "resolve_beatmap",
            Self::Read => "read",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum ApiQueryKind {
    SetLookup,
    BeatmapResolve,
    UploadValidate,
    ConsistencyCheck,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum ApiQueryState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum ApiSource {
    Background,
    Admin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum ApiEventState {
    Reserved,
    Sent,
    Failed,
    NotSent,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum DownloadState {
    Reserved,
    Succeeded,
    Failed,
    NotSent,
    Unknown,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct BeatmapsetRow {
    pub id: i64,
    pub official_set_id: i64,
    pub title: String,
    pub artist: String,
    pub creator: String,
    pub title_override: Option<String>,
    pub artist_override: Option<String>,
    pub creator_override: Option<String>,
    pub title_unicode: Option<String>,
    pub artist_unicode: Option<String>,
    pub song_source: Option<String>,
    pub tags: Option<String>,
    pub creator_id: Option<i64>,
    pub status: String,
    pub source: SetSource,
    pub generation: i64,
    pub ready: bool,
    pub update_enabled: bool,
    #[serde(with = "time::serde::rfc3339::option")]
    pub disabled_at: Option<OffsetDateTime>,
    pub upstream_state: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_updated: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_checked_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_check_at: Option<OffsetDateTime>,
    pub metadata: Json,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

impl BeatmapsetRow {
    pub fn is_disabled(&self) -> bool {
        self.disabled_at.is_some()
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct BeatmapRow {
    pub id: i64,
    pub set_id: i64,
    pub beatmap_id: i64,
    pub checksum: Option<String>,
    pub difficulty: String,
    pub mode: i16,
    pub osu_blob_hash: Option<String>,
    pub audio_path: Option<String>,
    pub background_path: Option<String>,
    pub video_path: Option<String>,
    pub active: bool,
    pub metadata: Json,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct BeatmapsetFileRow {
    pub id: i64,
    pub set_id: i64,
    pub path: String,
    pub blob_hash: String,
    pub size: i64,
    pub role: FileRole,
    pub referenced_video: bool,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct BlobRow {
    pub hash: String,
    pub size: i64,
    pub crc32: i64,
    pub status: BlobStatus,
    #[serde(with = "time::serde::rfc3339::option")]
    pub unreferenced_since: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub deleted_at: Option<OffsetDateTime>,
    pub last_error: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ManagedFileRow {
    pub id: i64,
    pub rel_path: String,
    pub category: ManagedCategory,
    pub owner_job_id: Option<i64>,
    pub status: ManagedStatus,
    pub size: Option<i64>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub deleted_at: Option<OffsetDateTime>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct JobRow {
    pub id: i64,
    pub kind: JobKind,
    pub dedup_key: String,
    pub beatmapset_id: Option<i64>,
    pub state: JobState,
    pub priority: i16,
    #[serde(with = "time::serde::rfc3339")]
    pub run_after: OffsetDateTime,
    pub attempts: i32,
    pub lease_owner: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub lease_expires_at: Option<OffsetDateTime>,
    pub fencing: i64,
    pub cancel_requested: bool,
    pub error_summary: Option<String>,
    pub metadata: Json,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ApiQueryRow {
    pub id: i64,
    pub kind: ApiQueryKind,
    pub dedup_key: String,
    pub job_id: Option<i64>,
    pub set_id: Option<i64>,
    pub beatmap_id: Option<i64>,
    pub state: ApiQueryState,
    pub fencing: i64,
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
    pub metadata: Json,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ApiRequestEventRow {
    pub id: i64,
    pub query_id: Option<i64>,
    pub source: ApiSource,
    pub state: ApiEventState,
    #[serde(with = "time::serde::rfc3339")]
    pub reserved_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct JobBlobRefRow {
    pub job_id: i64,
    pub blob_hash: String,
    pub kind: BlobRefKind,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct AccountRow {
    pub id: i64,
    pub name: String,
    pub osu_session: Option<SessionBytes>,
    pub session_rev: i64,
    #[serde(with = "time::serde::rfc3339::option")]
    pub session_updated_at: Option<OffsetDateTime>,
    pub enabled: bool,
    pub daily_limit: i32,
    #[serde(with = "time::serde::rfc3339::option")]
    pub cooldown_until: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_selected_at: Option<OffsetDateTime>,
    pub last_error: Option<String>,
    pub metadata: Json,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

impl AccountRow {
    pub fn has_session(&self) -> bool {
        self.osu_session.as_ref().is_some_and(|s| !s.is_empty())
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct AccountDownloadEventRow {
    pub id: i64,
    pub account_id: i64,
    pub beatmapset_id: Option<i64>,
    pub job_id: Option<i64>,
    pub state: DownloadState,
    pub probe: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub reserved_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
    pub bytes: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseToken {
    pub job_id: i64,
    pub fencing: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct JobLease {
    pub token: LeaseToken,
    pub row: JobRow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heartbeat {
    Alive,
    CancelRequested,
    Lost,
}

#[derive(Debug, Clone)]
pub enum JobFinish {
    Succeeded { summary: Option<String> },
    Failed { error: String },
    Cancelled,
}

#[derive(Debug, Clone)]
pub enum ApiQueryFinish {
    Done {
        summary: Option<String>,
    },
    Failed {
        error: String,
    },
    /// 确定不存在, 短期负缓存到 until.
    Missing {
        until: OffsetDateTime,
    },
}

#[derive(Debug, Clone)]
pub enum ApiSlot {
    Granted { event_id: i64 },
    WindowFull { retry_after: std::time::Duration },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct QuotaWindow {
    pub limit: i64,
    pub window: TimeDuration,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountSlot {
    pub event_id: i64,
    pub account_id: i64,
    pub name: String,
    pub session_rev: i64,
    pub session: SessionBytes,
    /// ip 冷却到期后的探测请求; 成功后仅经 complete_download_probe 清退避.
    pub is_probe: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlobDigest {
    pub hash: String,
    pub size: i64,
    pub crc32: i64,
}

impl BlobDigest {
    pub fn new(hash: &str, size: u64, crc32: u32) -> Self {
        Self {
            hash: hash.to_string(),
            size: size as i64,
            crc32: crc32 as i64,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishFile {
    pub path: String,
    pub blob_hash: String,
    pub size: i64,
    pub role: FileRole,
    pub referenced_video: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishBeatmap {
    pub beatmap_id: i64,
    pub checksum: Option<String>,
    pub difficulty: String,
    pub mode: i16,
    pub osu_blob_hash: String,
    pub audio_path: Option<String>,
    pub background_path: Option<String>,
    pub video_path: Option<String>,
    pub metadata: Json,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishSet {
    pub set_id: i64,
    pub expected_generation: i64,
    pub source: SetSource,
    pub status: String,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub last_updated: Option<OffsetDateTime>,
    /// 与索引发布同事务写入的到期检查时间.
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub next_check_at: Option<OffsetDateTime>,
    pub metadata: Json,
    pub files: Vec<PublishFile>,
    pub beatmaps: Vec<PublishBeatmap>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PatchSet {
    /// 外层 None 保持不变, Some(None) 清除覆盖.
    pub title_override: Option<Option<String>>,
    pub artist_override: Option<Option<String>>,
    pub creator_override: Option<Option<String>>,
    pub update_enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckOutcome {
    pub set_id: i64,
    /// 检查开始时的 generation; 不匹配说明已有更新, 结果作废.
    pub expected_generation: i64,
    pub status: String,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub last_updated: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub next_check_at: Option<OffsetDateTime>,
    pub upstream_state: Option<String>,
    pub metadata: Option<Json>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Expired {
    pub requeued_jobs: u64,
    pub requeued_queries: u64,
    pub cancelled_reads: u64,
    pub dropped_refs: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct UnreferencedSweep {
    pub marked: u64,
    pub cleared: u64,
}

/// GC 检查点被引用拦下的候选计数.
/// 每条候选行至多计一次: 有 current 引用计 current, 仅 job 引用计 job, 两类互斥不重复计数.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct BlockedRefs {
    /// 被当前索引引用阻止 (beatmapset_files 或 active beatmaps).
    pub current: u64,
    /// 仅被未过期 job_blob_refs 引用阻止.
    pub job: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobSpec {
    pub kind: JobKind,
    pub dedup_key: String,
    pub beatmapset_id: Option<i64>,
    #[serde(with = "time::serde::rfc3339")]
    pub run_after: OffsetDateTime,
    pub priority: i16,
    pub metadata: Json,
}

impl JobSpec {
    pub fn new(kind: JobKind, dedup_key: impl Into<String>, beatmapset_id: Option<i64>) -> Self {
        Self {
            kind,
            dedup_key: dedup_key.into(),
            beatmapset_id,
            run_after: OffsetDateTime::now_utc(),
            priority: 0,
            metadata: Json::Object(Default::default()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiQuerySpec {
    pub kind: ApiQueryKind,
    pub dedup_key: String,
    pub job_id: Option<i64>,
    pub set_id: Option<i64>,
    pub beatmap_id: Option<i64>,
    pub priority: i16,
    pub metadata: Json,
}

impl ApiQuerySpec {
    pub fn new(kind: ApiQueryKind, dedup_key: impl Into<String>) -> Self {
        Self {
            kind,
            dedup_key: dedup_key.into(),
            job_id: None,
            set_id: None,
            beatmap_id: None,
            priority: 0,
            metadata: Json::Object(Default::default()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnqueueOutcome {
    pub job_id: i64,
    pub reused: bool,
}

#[derive(Debug, Clone)]
pub struct RemoveSetPlan {
    pub generation: i64,
    pub blobs: Vec<String>,
    pub staging_files: Vec<ManagedFileRow>,
    pub staging_job_ids: Vec<i64>,
}

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

/// 上游 set 快照, mirror 业务数据; 手动从 rosu 类型转换, 不作为 osu_api DTO.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpstreamSnapshot {
    pub set_id: u32,
    pub title: String,
    pub artist: String,
    pub creator: String,
    pub status: String,
    #[serde(with = "time::serde::rfc3339")]
    pub last_updated: OffsetDateTime,
    pub video: bool,
    pub storyboard: bool,
    pub beatmaps: Vec<UpstreamBeatmap>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpstreamBeatmap {
    pub id: u32,
    pub checksum: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub enum ResourceKind {
    Osu,
    Audio,
    Background,
    Video,
}

#[derive(Debug, Clone)]
pub struct ResourceFile {
    pub name: String,
    pub path: std::path::PathBuf,
    pub hash: String,
    pub size: u64,
    pub crc32: u32,
}

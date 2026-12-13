use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct JobPayload {
    pub official_set_id: Option<u32>,
    pub beatmap_id: Option<u32>,
    pub upload_path: Option<String>,
    pub admin: bool,
    /// 跳过“内容未变化”的快速返回, 强制重新拉取并发布.
    pub force: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheState {
    Queued,
    Ready,
}

impl CacheState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Ready => "ready",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CacheOutcome {
    pub set_id: i64,
    pub official_set_id: u32,
    pub job_id: Option<i64>,
    pub reused: bool,
    pub state: CacheState,
}

#[derive(Debug, Clone, Serialize)]
pub struct RedownloadOutcome {
    pub set_id: i64,
    pub official_set_id: u32,
    pub job_id: i64,
    pub reused: bool,
    /// queued / running / queued_after_running
    pub status: String,
}

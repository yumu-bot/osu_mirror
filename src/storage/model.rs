use serde::{Deserialize, Serialize};

use super::error::StorageError;
use crate::db::BlockedRefs;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportedFile {
    pub path: String,
    pub hash: String,
    pub size: u64,
    pub crc32: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedBeatmap {
    pub id: u32,
    pub set_id: u32,
    pub path: String,
    pub checksum: String,
    pub audio: Option<String>,
    pub background: Option<String>,
    pub video: Option<String>,
    pub mode: u8,
    pub difficulty: String,
     #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub creator: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportedPackage {
    pub set_id: u32,
    #[serde(default)]
    pub missing_resources: bool,
    pub files: Vec<ImportedFile>,
    pub beatmaps: Vec<ParsedBeatmap>,
}

/// 一轮清理的最终报告, 由 worker 持久化到 jobs.metadata.cleanup_report.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CleanupReport {
    /// 磁盘对账扫描的文件数.
    pub scanned: u64,
    /// 成功删除的 blob 与托管文件总数.
    pub deleted: u64,
    /// 成功删除释放的字节数.
    pub released_bytes: u64,
    /// 删除失败总数, 不因明细截断.
    pub failed: u64,
    /// GC 检查点被引用拦下的候选数.
    pub blocked_references: BlockedRefs,
    /// 失败明细, 最多 FAILURES_DETAIL_LIMIT 条, 与 failed 计数独立.
    pub failures: Vec<CleanupFailure>,
}

const FAILURES_DETAIL_LIMIT: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupCategory {
    Blob,
    ManagedFile,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanupFailure {
    pub category: CleanupCategory,
    /// blob hash 或 managed_files 主键.
    pub id: String,
    /// 固定安全错误代码 (StorageError::error_code), 不含自由文本.
    pub error: String,
}

impl CleanupReport {
    pub fn record_failure(&mut self, category: CleanupCategory, id: String, error: &StorageError) {
        self.failed += 1;
        if self.failures.len() < FAILURES_DETAIL_LIMIT {
            self.failures.push(CleanupFailure {
                category,
                id,
                error: error.error_code().to_string(),
            });
        }
    }
}

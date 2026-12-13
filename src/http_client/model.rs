use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct DownloaderConfig {
    pub max_concurrent_files: usize,
    /// Maximum in-flight requests per file, including probes. Unsafe range servers use one request.
    pub requests_per_file: usize,
    pub wait_timeout: Option<Duration>,
    pub download_timeout: Option<Duration>,
}

impl Default for DownloaderConfig {
    fn default() -> Self {
        Self {
            max_concurrent_files: 4,
            requests_per_file: 4,
            wait_timeout: None,
            download_timeout: None,
        }
    }
}

#[derive(Debug, Default)]
pub struct DownloadOptions {
    pub requests: Option<usize>,
    pub skip_range_probe: bool,
    /// None inherits the downloader configuration.
    pub wait_timeout: Option<Duration>,
    /// None inherits the downloader configuration.
    pub download_timeout: Option<Duration>,
    pub cancellation: CancellationToken,
}

/// Each download needs its own progress handle; do not share it across concurrent downloads.
#[derive(Debug, Default)]
pub struct DownloadProgress {
    downloaded: AtomicU64,
    total: AtomicU64,
    total_known: AtomicBool,
}

impl DownloadProgress {
    pub fn downloaded(&self) -> u64 {
        self.downloaded.load(Ordering::Relaxed)
    }

    /// None means the total size is unknown, not zero.
    pub fn total(&self) -> Option<u64> {
        self.total_known
            .load(Ordering::Acquire)
            .then(|| self.total.load(Ordering::Relaxed))
    }

    pub(crate) fn reset(&self, downloaded: u64, total: Option<u64>) {
        self.downloaded.store(downloaded, Ordering::Relaxed);
        self.set_total(total);
    }

    pub(crate) fn set_total(&self, total: Option<u64>) {
        self.total.store(total.unwrap_or(0), Ordering::Relaxed);
        self.total_known.store(total.is_some(), Ordering::Release);
    }

    pub(crate) fn add(&self, bytes: u64) {
        self.downloaded.fetch_add(bytes, Ordering::Relaxed);
    }

    pub(crate) fn subtract(&self, bytes: u64) {
        self.downloaded.fetch_sub(bytes, Ordering::Relaxed);
    }
}

#[derive(Debug, Clone)]
pub struct HttpResponseInfo {
    pub url: reqwest::Url,
    pub status: reqwest::StatusCode,
    pub headers: reqwest::header::HeaderMap,
}

impl HttpResponseInfo {
    pub(crate) fn from_response(response: &reqwest::Response) -> Self {
        Self {
            url: response.url().clone(),
            status: response.status(),
            headers: response.headers().clone(),
        }
    }
}

#[derive(Debug)]
pub struct DownloadRequest {
    pub url: String,
    pub headers: reqwest::header::HeaderMap,
    pub destination: PathBuf,
    pub options: DownloadOptions,
    pub progress: Arc<DownloadProgress>,
    /// Only downloader-owned partial files are resumed; existing final destinations are never overwritten.
    pub resume: Option<ResumeState>,
}

impl DownloadRequest {
    pub fn new(url: impl Into<String>, destination: impl Into<PathBuf>) -> Self {
        Self {
            url: url.into(),
            headers: reqwest::header::HeaderMap::new(),
            destination: destination.into(),
            options: DownloadOptions::default(),
            progress: Arc::default(),
            resume: None,
        }
    }

    pub fn from_resume(state: ResumeState) -> Self {
        let mut request = Self::new(state.url.clone(), state.destination.clone());
        request.resume = Some(state);
        request
    }
}

#[derive(Debug)]
pub struct DownloadResult {
    pub path: PathBuf,
    pub bytes: u64,
    /// Resource probe response, retained when resuming a completed transfer.
    pub response: HttpResponseInfo,
}

#[derive(Debug)]
pub(crate) struct Segment {
    pub(crate) index: usize,
    pub(crate) start: u64,
    /// Inclusive end offset.
    pub(crate) end: Option<u64>,
    pub(crate) downloaded: u64,
    pub(crate) complete: bool,
}

#[derive(Debug)]
pub struct FilePart {
    pub index: usize,
    pub offset: u64,
    pub length: Option<u64>,
    pub downloaded: u64,
    pub complete: bool,
}

#[derive(Debug)]
pub struct ResumeState {
    pub(crate) directory: PathBuf,
    pub(crate) url: String,
    pub(crate) destination: PathBuf,
    pub(crate) total: Option<u64>,
    pub(crate) validator: Option<String>,
    pub(crate) response: Option<HttpResponseInfo>,
    pub(crate) segments: Vec<Segment>,
}

impl ResumeState {
    pub(crate) fn new(directory: PathBuf, url: String, destination: PathBuf) -> Self {
        Self {
            directory,
            url,
            destination,
            total: None,
            validator: None,
            response: None,
            segments: Vec::new(),
        }
    }

    pub fn index(&self) -> Vec<FilePart> {
        self.segments
            .iter()
            .map(|segment| FilePart {
                index: segment.index,
                offset: segment.start,
                length: segment.end.map(|end| end - segment.start + 1),
                downloaded: segment.downloaded,
                complete: segment.complete,
            })
            .collect()
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn destination(&self) -> &Path {
        &self.destination
    }

    pub(crate) fn part_path(&self, index: usize) -> PathBuf {
        self.directory.join(format!("{index}.part"))
    }
}

impl Drop for ResumeState {
    fn drop(&mut self) {
        // RAII cleanup cannot await, so removal is synchronous and best effort.
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

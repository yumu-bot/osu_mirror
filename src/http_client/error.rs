use std::path::PathBuf;

use super::model::{FilePart, HttpResponseInfo, ResumeState};

#[derive(Debug, thiserror::Error)]
#[error("{reason}")]
pub struct DownloadFailure {
    #[source]
    pub reason: DownloadError,
    pub resume: Option<ResumeState>,
    /// Failing request's response, or the probe for publish failures; None if no response was received.
    pub response: Option<HttpResponseInfo>,
}

impl DownloadFailure {
    /// Transfers ownership, keeping files until the state is dropped; not crash persistence.
    pub fn into_resume(self) -> Option<ResumeState> {
        self.resume
    }

    pub fn parts(&self) -> Vec<FilePart> {
        self.resume
            .as_ref()
            .map_or_else(Vec::new, ResumeState::index)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("invalid downloader configuration: {0}")]
    InvalidConfig(&'static str),
    #[error("download cancelled")]
    Cancelled,
    #[error("timed out waiting for a download slot")]
    WaitTimeout,
    #[error("download timed out")]
    DownloadTimeout,
    #[error("destination already exists: {}", .0.display())]
    DestinationExists(PathBuf),
    #[error("resume state does not match the request")]
    ResumeMismatch,
    #[error("server does not support resuming this download")]
    ResumeUnsupported,
    #[error("remote resource changed")]
    ResourceChanged,
    #[error("invalid response: {0}")]
    InvalidResponse(String),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

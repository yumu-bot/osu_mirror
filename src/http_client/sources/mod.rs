pub use super::transport::HttpTransport;
use super::{
    BeatmapDownloadRequest, BoxFuture, DownloadFailure, DownloadProgress, DownloadResult,
    ResumeState, SourceStateStore,
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

mod mirror;
mod official;
pub use mirror::SimpleMirrorSource;
pub use official::{OfficialSource, OfficialTransportCache};

#[derive(Debug, Clone, Copy)]
pub struct SourceCapabilities {
    pub supports_range: bool,
    pub supports_no_video: bool,
}
pub struct SourceContext<'a> {
    pub transport: &'a HttpTransport,
    pub state_store: &'a Arc<dyn SourceStateStore>,
    pub progress: &'a DownloadProgress,
    pub cancellation: &'a CancellationToken,
}
pub trait DownloadSource: Send + Sync {
    fn id(&self) -> &str;
    fn capabilities(&self) -> SourceCapabilities;
    fn download<'a>(
        &'a self,
        req: &'a BeatmapDownloadRequest,
        resume: Option<ResumeState>,
        ctx: SourceContext<'a>,
    ) -> BoxFuture<'a, Result<DownloadResult, Box<DownloadFailure>>>;
}

pub(crate) fn failure(source_id: &str, reason: super::DownloadError) -> Box<DownloadFailure> {
    Box::new(DownloadFailure {
        source_id: source_id.into(),
        reason,
        resume: None,
        response: None,
    })
}
pub(crate) fn identify(mut error: Box<DownloadFailure>, id: &str) -> Box<DownloadFailure> {
    error.source_id = id.into();
    if let Some(token) = &mut error.resume {
        token.source_id = id.into();
    }
    error
}

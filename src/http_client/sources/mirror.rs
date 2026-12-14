use super::*;
use crate::http_client::{DownloadError, model::DownloadRequest};

pub struct SimpleMirrorSource {
    pub id: String,
    pub url_template: String,
    pub no_video_url_template: Option<String>,
    pub headers: reqwest::header::HeaderMap,
    pub supports_range: bool,
    pub skip_range_probe: bool,
}
impl SimpleMirrorSource {
    pub fn new(id: impl Into<String>, url_template: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            url_template: url_template.into(),
            no_video_url_template: None,
            headers: Default::default(),
            supports_range: true,
            skip_range_probe: false,
        }
    }
}
impl DownloadSource for SimpleMirrorSource {
    fn id(&self) -> &str {
        &self.id
    }
    fn capabilities(&self) -> SourceCapabilities {
        SourceCapabilities {
            supports_range: self.supports_range,
            supports_no_video: self.no_video_url_template.is_some(),
        }
    }
    fn download<'a>(
        &'a self,
        req: &'a BeatmapDownloadRequest,
        resume: Option<ResumeState>,
        ctx: SourceContext<'a>,
    ) -> BoxFuture<'a, Result<DownloadResult, Box<DownloadFailure>>> {
        Box::pin(async move {
            let template = if req.no_video {
                self.no_video_url_template.as_ref().ok_or_else(|| {
                    failure(
                        self.id(),
                        DownloadError::InvalidConfig("source does not support no-video downloads"),
                    )
                })?
            } else {
                &self.url_template
            };
            let mut request = DownloadRequest::new(
                template
                    .replace("{id}", &req.beatmapset_id.to_string())
                    .replace("{beatmapset_id}", &req.beatmapset_id.to_string()),
                req.destination.clone(),
            );
            request.headers = self.headers.clone();
            request.options = req.options.clone();
            request.options.cancellation = ctx.cancellation.clone();
            request.options.skip_range_probe = self.skip_range_probe || !self.supports_range;
            request.progress = req.progress.clone();
            request.resume = resume;
            ctx.transport
                .download(request)
                .await
                .map_err(|error| identify(error, self.id()))
        })
    }
}

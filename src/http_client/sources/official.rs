use super::*;
use crate::http_client::{
    DownloadError, DownloaderConfig, OfficialAccountStore, OfficialDownloadState, OsuCookie,
    model::DownloadRequest,
};

pub struct OfficialSource {
    accounts: Arc<dyn OfficialAccountStore>,
    config: DownloaderConfig,
}
impl OfficialSource {
    pub fn new(accounts: Arc<dyn OfficialAccountStore>, config: DownloaderConfig) -> Self {
        Self { accounts, config }
    }
}
impl DownloadSource for OfficialSource {
    fn id(&self) -> &str {
        "official"
    }
    fn capabilities(&self) -> SourceCapabilities {
        SourceCapabilities {
            supports_range: false,
            supports_no_video: true,
        }
    }
    fn download<'a>(
        &'a self,
        req: &'a BeatmapDownloadRequest,
        resume: Option<ResumeState>,
        ctx: SourceContext<'a>,
    ) -> BoxFuture<'a, Result<DownloadResult, Box<DownloadFailure>>> {
        Box::pin(async move {
            let account = self
                .accounts
                .acquire_account()
                .await
                .map_err(|e| failure(self.id(), e.into()))?
                .ok_or_else(|| failure(self.id(), DownloadError::SourceOverloaded))?;
            let cookie = match OsuCookie::from_stored(&account.session) {
                Ok(cookie) if cookie.has_session() => Arc::new(cookie),
                _ => {
                    self.accounts
                        .finish_download(&account, OfficialDownloadState::NotSent, None)
                        .await
                        .map_err(|e| failure(self.id(), e.into()))?;
                    self.accounts
                        .invalidate_session(&account, "session_unusable")
                        .await
                        .map_err(|e| failure(self.id(), e.into()))?;
                    return Err(failure(self.id(), DownloadError::SourceOverloaded));
                }
            };
            let transport =
                match HttpTransport::with_cookie_store(self.config.clone(), cookie.clone()) {
                    Ok(transport) => transport,
                    Err(error) => {
                        let _ = self
                            .accounts
                            .finish_download(&account, OfficialDownloadState::NotSent, None)
                            .await;
                        return Err(failure(self.id(), error));
                    }
                };
            let url = format!(
                "https://osu.ppy.sh/beatmapsets/{}/download{}",
                req.beatmapset_id,
                if req.no_video { "?noVideo=1" } else { "" }
            );
            let mut request = DownloadRequest::new(url, req.destination.clone());
            request.headers.insert(
                reqwest::header::REFERER,
                format!("https://osu.ppy.sh/beatmapsets/{}", req.beatmapset_id)
                    .parse()
                    .map_err(|_| {
                        failure(
                            self.id(),
                            DownloadError::InvalidConfig("invalid official referer"),
                        )
                    })?,
            );
            request.headers.insert(
                reqwest::header::CONTENT_TYPE,
                reqwest::header::HeaderValue::from_static("application/x-www-form-urlencoded"),
            );
            request.options = req.options.clone();
            request.options.skip_range_probe = true;
            request.options.cancellation = ctx.cancellation.clone();
            request.progress = req.progress.clone();
            request.resume = resume;
            match transport.download(request).await {
                Ok(result) => {
                    if result
                        .response
                        .headers
                        .get(reqwest::header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|v| v.to_ascii_lowercase().contains("text/html"))
                    {
                        self.accounts
                            .finish_download(
                                &account,
                                OfficialDownloadState::Failed,
                                Some(result.bytes),
                            )
                            .await
                            .map_err(|e| failure(self.id(), e.into()))?;
                        self.accounts
                            .invalidate_session(&account, "login_page")
                            .await
                            .map_err(|e| failure(self.id(), e.into()))?;
                        let mut error = failure(
                            self.id(),
                            DownloadError::InvalidResponse("download returned login page".into()),
                        );
                        error.response = Some(result.response);
                        return Err(error);
                    }
                    let _ = self.accounts.refresh_session(&account, &cookie).await;
                    self.accounts
                        .finish_download(
                            &account,
                            OfficialDownloadState::Succeeded,
                            Some(result.bytes),
                        )
                        .await
                        .map_err(|e| failure(self.id(), e.into()))?;
                    Ok(result)
                }
                Err(error) => {
                    let error = identify(error, self.id());
                    self.accounts
                        .finish_download(&account, OfficialDownloadState::Failed, None)
                        .await
                        .map_err(|e| failure(self.id(), e.into()))?;
                    self.accounts
                        .handle_download_failure(&account, &error)
                        .await
                        .map_err(|e| failure(self.id(), e.into()))?;
                    Err(error)
                }
            }
        })
    }
}

use std::{collections::HashMap, sync::Mutex};

use super::*;
use crate::http_client::{
    DownloadError, DownloaderConfig, OfficialAccountStore, OfficialDownloadState, OsuCookie,
    model::DownloadRequest,
};

struct CachedAccountTransport {
    session_rev: i64,
    cookie: Arc<OsuCookie>,
    transport: HttpTransport,
}

#[derive(Default)]
pub struct OfficialTransportCache {
    entries: Mutex<HashMap<i64, CachedAccountTransport>>,
}

impl OfficialTransportCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn get_or_build(
        &self,
        account_id: i64,
        session_rev: i64,
        parsed_cookie: OsuCookie,
        config: &DownloaderConfig,
    ) -> Result<(Arc<OsuCookie>, HttpTransport), DownloadError> {
        {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = entries.get_mut(&account_id) {
                if entry.session_rev != session_rev {
                    entry.cookie.replace_from(parsed_cookie);
                    entry.session_rev = session_rev;
                }
                return Ok((entry.cookie.clone(), entry.transport.clone()));
            }
        }

        let cookie = Arc::new(parsed_cookie);
        let transport = HttpTransport::with_cookie_store(config.clone(), cookie.clone())?;
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        match entries.entry(account_id) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                let entry = slot.insert(CachedAccountTransport {
                    session_rev,
                    cookie,
                    transport,
                });
                Ok((entry.cookie.clone(), entry.transport.clone()))
            }
            std::collections::hash_map::Entry::Occupied(mut slot) => {
                if slot.get().session_rev < session_rev {
                    *slot.get_mut() = CachedAccountTransport {
                        session_rev,
                        cookie,
                        transport,
                    };
                }
                let entry = slot.get();
                Ok((entry.cookie.clone(), entry.transport.clone()))
            }
        }
    }

    fn evict(&self, account_id: i64) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&account_id);
    }
}

pub struct OfficialSource {
    accounts: Arc<dyn OfficialAccountStore>,
    config: DownloaderConfig,
    transports: Arc<OfficialTransportCache>,
}
impl OfficialSource {
    pub fn new(accounts: Arc<dyn OfficialAccountStore>, config: DownloaderConfig) -> Self {
        Self::with_transport_cache(accounts, config, Arc::new(OfficialTransportCache::new()))
    }

    pub fn with_transport_cache(
        accounts: Arc<dyn OfficialAccountStore>,
        config: DownloaderConfig,
        transports: Arc<OfficialTransportCache>,
    ) -> Self {
        Self {
            accounts,
            config,
            transports,
        }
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
            let parsed_cookie = match OsuCookie::from_stored(&account.session) {
                Ok(cookie) if cookie.has_session() => cookie,
                _ => {
                    self.transports.evict(account.account_id);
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
            let (cookie, transport) = match self.transports.get_or_build(
                account.account_id,
                account.session_rev,
                parsed_cookie,
                &self.config,
            ) {
                Ok(pair) => pair,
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
                        self.transports.evict(account.account_id);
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

use super::{
    BalanceStrategy, BeatmapDownloadRequest, DownloadError, DownloadFailure, DownloadResult,
    DownloadSource, DownloaderConfig, HttpTransport, MirrorBalancer, NoopStateStore, ResumeState,
    SourceContext, SourcePolicy, SourceStateStore, balancer::SourceEntry, sources::failure,
};
use std::sync::Arc;

pub struct DownloadManager {
    official: Option<Arc<SourceEntry>>,
    mirrors: MirrorBalancer,
    transport: HttpTransport,
    state_store: Arc<dyn SourceStateStore>,
}
pub struct DownloadManagerBuilder {
    official: Option<(Arc<dyn DownloadSource>, SourcePolicy)>,
    mirrors: Vec<(Arc<dyn DownloadSource>, SourcePolicy)>,
    strategy: BalanceStrategy,
    config: DownloaderConfig,
    transport: Option<HttpTransport>,
    state_store: Arc<dyn SourceStateStore>,
}
impl Default for DownloadManagerBuilder {
    fn default() -> Self {
        Self {
            official: None,
            mirrors: Vec::new(),
            strategy: BalanceStrategy::default(),
            config: DownloaderConfig::default(),
            transport: None,
            state_store: Arc::new(NoopStateStore),
        }
    }
}
impl DownloadManagerBuilder {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_official(mut self, source: Arc<dyn DownloadSource>, policy: SourcePolicy) -> Self {
        self.official = Some((source, policy));
        self
    }
    pub fn add_mirror(mut self, source: Arc<dyn DownloadSource>, policy: SourcePolicy) -> Self {
        self.mirrors.push((source, policy));
        self
    }
    pub fn with_balance_strategy(mut self, strategy: BalanceStrategy) -> Self {
        self.strategy = strategy;
        self
    }
    pub fn with_state_store(mut self, store: Arc<dyn SourceStateStore>) -> Self {
        self.state_store = store;
        self
    }
    pub fn with_transport_config(mut self, config: DownloaderConfig) -> Self {
        self.config = config;
        self
    }
    pub(crate) fn with_transport(mut self, transport: HttpTransport) -> Self {
        self.transport = Some(transport);
        self
    }
    pub fn build(self) -> Result<DownloadManager, DownloadError> {
        let transport = match self.transport {
            Some(transport) => transport,
            None => HttpTransport::new(self.config)?,
        };
        let mut ids = std::collections::HashSet::new();
        if let Some((source, _)) = &self.official {
            if source.id().is_empty() {
                return Err(DownloadError::InvalidConfig("source id must not be empty"));
            }
            ids.insert(source.id().to_owned());
        }
        let mut mirrors = MirrorBalancer::new(self.strategy);
        for (source, policy) in self.mirrors {
            if source.id().is_empty() || !ids.insert(source.id().to_owned()) {
                return Err(DownloadError::InvalidConfig(
                    "source ids must be nonempty and unique",
                ));
            }
            mirrors.add_mirror(source, policy);
        }
        Ok(DownloadManager {
            official: self
                .official
                .map(|(source, policy)| Arc::new(SourceEntry::new(source, policy))),
            mirrors,
            transport,
            state_store: self.state_store,
        })
    }
}
impl DownloadManager {
    pub fn builder() -> DownloadManagerBuilder {
        DownloadManagerBuilder::default()
    }
    pub async fn download(
        &self,
        mut req: BeatmapDownloadRequest,
    ) -> Result<DownloadResult, Box<DownloadFailure>> {
        if req.options.cancellation.is_cancelled() {
            return Err(failure("", DownloadError::Cancelled));
        }
        let mut tried: Option<&str> = None;
        let mut last = None;
        if let Some(token) = req.resume.take() {
            let entry = self
                .official
                .iter()
                .chain(self.mirrors.sources.iter())
                .find(|entry| {
                    entry.source.id() == token.source_id
                        && (!req.no_video || entry.source.capabilities().supports_no_video)
                });
            if let Some(entry) = entry
                && let Some(_permit) = entry.limiter.try_acquire()
            {
                tried = Some(entry.source.id());
                let resume = if entry.source.capabilities().supports_range {
                    Some(token.state)
                } else {
                    drop(token.state);
                    req.progress.reset(0, None);
                    None
                };
                match self.attempt(entry, &req, resume).await {
                    Ok(result) => return Ok(result),
                    Err(error) => {
                        if !self.can_fallback(entry, &error) {
                            return Err(error);
                        }
                        entry.limiter.mark_cooldown(None);
                        last = Some(error);
                    }
                }
            }
        }
        for entry in self
            .official
            .iter()
            .cloned()
            .chain(self.mirrors.ordered_entries())
        {
            if tried == Some(entry.source.id())
                || (req.no_video && !entry.source.capabilities().supports_no_video)
            {
                continue;
            }
            if req.options.cancellation.is_cancelled() {
                return Err(failure(entry.source.id(), DownloadError::Cancelled));
            }
            let Some(_permit) = entry.limiter.try_acquire() else {
                continue;
            };
            // A resume state belongs exclusively to its source.
            last.take();
            req.progress.reset(0, None);
            match self.attempt(&entry, &req, None).await {
                Ok(result) => return Ok(result),
                Err(error) => {
                    if !self.can_fallback(&entry, &error) {
                        return Err(error);
                    }
                    entry.limiter.mark_cooldown(None);
                    last = Some(error);
                }
            }
        }
        Err(last.unwrap_or_else(|| {
            failure(
                self.official.as_ref().map_or("", |entry| entry.source.id()),
                DownloadError::SourceOverloaded,
            )
        }))
    }
    fn can_fallback(&self, entry: &SourceEntry, error: &DownloadFailure) -> bool {
        if self
            .official
            .as_ref()
            .is_some_and(|official| official.source.id() == entry.source.id())
        {
            return can_fallback(error);
        }
        matches!(
            error.reason,
            DownloadError::Http(_)
                | DownloadError::DownloadTimeout
                | DownloadError::WaitTimeout
                | DownloadError::InvalidResponse(_)
                | DownloadError::ResumeUnsupported
                | DownloadError::ResourceChanged
                | DownloadError::ResumeMismatch
        ) || can_fallback(error)
    }
    async fn attempt(
        &self,
        entry: &SourceEntry,
        req: &BeatmapDownloadRequest,
        resume: Option<ResumeState>,
    ) -> Result<DownloadResult, Box<DownloadFailure>> {
        let resumed = resume.is_some();
        let result = entry
            .source
            .download(req, resume, self.context(req))
            .await
            .map_err(|error| super::sources::identify(error, entry.source.id()));
        if resumed
            && result.as_ref().err().is_some_and(|failure| {
                matches!(
                    failure.reason,
                    DownloadError::ResumeUnsupported
                        | DownloadError::ResourceChanged
                        | DownloadError::ResumeMismatch
                )
            })
        {
            drop(result);
            req.progress.reset(0, None);
            return entry
                .source
                .download(req, None, self.context(req))
                .await
                .map_err(|error| super::sources::identify(error, entry.source.id()));
        }
        result
    }
    fn context<'a>(&'a self, req: &'a BeatmapDownloadRequest) -> SourceContext<'a> {
        SourceContext {
            transport: &self.transport,
            state_store: &self.state_store,
            progress: &req.progress,
            cancellation: &req.options.cancellation,
        }
    }
}
fn can_fallback(failure: &DownloadFailure) -> bool {
    matches!(
        failure.reason,
        DownloadError::SourceOverloaded | DownloadError::RateLimited | DownloadError::NotFound
    ) || failure.response.as_ref().is_some_and(|response| {
        response.status.as_u16() == 404
            || response.status.as_u16() == 429
            || response.status.is_server_error()
    }) || matches!(&failure.reason, DownloadError::Http(error) if error.status().is_some_and(|status| status.as_u16() == 404 || status.as_u16() == 429 || status.is_server_error()))
}

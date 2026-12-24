pub mod balancer;
mod cookie;
mod error;
mod manager;
mod model;
pub mod rate_limit;
pub mod sources;
pub mod store;
mod transport;

pub use balancer::{BalanceStrategy, MirrorBalancer, SourcePolicy};
pub use cookie::OsuCookie;
pub use error::{DownloadError, DownloadFailure};
pub use manager::{DownloadManager, DownloadManagerBuilder};
pub use model::{
    BeatmapDownloadRequest, DownloadOptions, DownloadProgress, DownloadResult, DownloaderConfig,
    HttpResponseInfo, ResumeState, ResumeToken,
};
pub use rate_limit::{RateLimitConfig, SourceLimiter};
pub use sources::{
    DownloadSource, OfficialSource, OfficialTransportCache, SimpleMirrorSource, SourceCapabilities,
    SourceContext,
};
pub use store::{
    BoxFuture, NoopStateStore, OfficialAccount, OfficialAccountStore, OfficialDownloadState,
    SourceStateStore, SourceStoreError,
};
pub(crate) use transport::HttpTransport;

#[derive(Debug, thiserror::Error)]
pub enum JobsError {
    #[error(transparent)]
    Db(#[from] crate::db::DbError),
    #[error(transparent)]
    Storage(#[from] crate::storage::error::StorageError),
    #[error(transparent)]
    Mirror(#[from] crate::mirror::error::MirrorError),
    #[error(transparent)]
    Api(#[from] rosu_v2::error::OsuError),
    #[error(transparent)]
    Download(#[from] Box<crate::http_client::DownloadFailure>),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Invalid(String),
    #[error("upload already in progress for beatmapset {0}")]
    UploadConflict(u32),
    #[error("job cancelled")]
    Cancelled,
    #[error("job deferred")]
    Deferred,
    #[error("official query failed")]
    QueryFailed,
}

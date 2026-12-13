#[derive(Debug, thiserror::Error)]
pub enum MirrorError {
    #[error(transparent)]
    Db(#[from] crate::db::DbError),
    #[error(transparent)]
    Storage(#[from] crate::storage::error::StorageError),
    #[error("{0}")]
    Invalid(String),
    #[error("resource unavailable")]
    Unavailable,
    #[error("conflicting concurrent operation")]
    Conflict,
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

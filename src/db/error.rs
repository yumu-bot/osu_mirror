#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error("job {job_id} lost its lease")]
    LeaseLost { job_id: i64 },
    #[error("job {0} not found")]
    JobNotFound(i64),
    #[error("active job dedup conflict for key {0}")]
    DedupConflict(String),
    #[error("beatmapset {0} not found")]
    SetNotFound(i64),
    #[error("beatmapset {0} is disabled")]
    SetDisabled(i64),
    #[error("publish conflict for beatmapset {set_id}")]
    PublishConflict { set_id: i64 },
    #[error("blob {0} is not ready")]
    BlobNotReady(String),
    #[error("blob {0} is being deleted")]
    BlobBusy(String),
    #[error("blob {0} state conflict")]
    BlobStateConflict(String),
    #[error("account {account_id} session revision conflict")]
    SessionRevConflict { account_id: i64 },
    #[error("account {0} not found")]
    AccountNotFound(i64),
    #[error("managed file {0} not found")]
    ManagedFileNotFound(i64),
    #[error("managed path conflict: {0}")]
    ManagedPathConflict(String),
    #[error("api query {0} lost its fence")]
    QueryFenceLost(i64),
    #[error("job queue is full")]
    QueueFull,
}

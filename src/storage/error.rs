#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Zip(#[from] zip::result::ZipError),
    #[error(transparent)]
    Db(#[from] crate::db::DbError),
    #[error("{0}")]
    Invalid(String),
    #[error("limit exceeded: {0}")]
    Limit(&'static str),
    #[error(transparent)]
    Worker(#[from] tokio::task::JoinError),
    #[error("numeric overflow")]
    Overflow,
    #[error("resource unavailable")]
    Unavailable,
    #[error("operation cancelled")]
    Cancelled,
}

impl StorageError {
    /// 报告/日志用的固定错误代码, 不携带任意错误文本.
    pub fn error_code(&self) -> &'static str {
        match self {
            Self::Io(error) => match error.kind() {
                std::io::ErrorKind::NotFound => "io:not_found",
                std::io::ErrorKind::PermissionDenied => "io:permission_denied",
                std::io::ErrorKind::AlreadyExists => "io:already_exists",
                std::io::ErrorKind::TimedOut => "io:timed_out",
                std::io::ErrorKind::Unsupported => "io:unsupported",
                std::io::ErrorKind::OutOfMemory => "io:out_of_memory",
                std::io::ErrorKind::StorageFull => "io:storage_full",
                std::io::ErrorKind::QuotaExceeded => "io:quota_exceeded",
                std::io::ErrorKind::ReadOnlyFilesystem => "io:read_only_filesystem",
                std::io::ErrorKind::TooManyLinks => "io:too_many_links",
                _ => "io:other",
            },
            Self::Zip(_) => "zip",
            Self::Db(_) => "db",
            Self::Invalid(_) => "invalid",
            Self::Limit(_) => "limit",
            Self::Worker(_) => "worker",
            Self::Overflow => "overflow",
            Self::Unavailable => "unavailable",
            Self::Cancelled => "cancelled",
        }
    }
}

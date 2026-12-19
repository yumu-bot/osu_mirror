use std::time::Duration;

use axum::{
    Json,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};

use crate::{
    db::DbError, jobs::error::JobsError, mirror::error::MirrorError, storage::error::StorageError,
};

use super::model::{ErrorBody, MissingReason};

#[derive(Debug, thiserror::Error)]
pub enum WebError {
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("unauthorized")]
    Unauthorized,
    #[error("user not found")]
    UserNotFound,
    #[error("resource not found")]
    NotFound {
        reason: MissingReason,
        job_id: Option<i64>,
        missing_ids: Option<Vec<u32>>,
    },
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("payload too large")]
    PayloadTooLarge,
    #[error("too many requests: {message}")]
    TooManyRequests {
        code: &'static str,
        message: String,
        retry_after: Duration,
    },
    #[error("upstream unavailable: {message}")]
    UpstreamUnavailable {
        message: String,
        retry_after: Option<Duration>,
    },
    #[error("service unavailable")]
    Unavailable,
    #[error("internal server error")]
    Internal,
}

impl WebError {
    pub fn not_found(reason: MissingReason) -> Self {
        Self::NotFound {
            reason,
            job_id: None,
            missing_ids: None,
        }
    }

    pub fn not_found_job(reason: MissingReason, job_id: i64) -> Self {
        Self::NotFound {
            reason,
            job_id: Some(job_id),
            missing_ids: None,
        }
    }
}

impl IntoResponse for WebError {
    fn into_response(self) -> Response {
        let mut unauthorized = false;
        let mut retry_after_secs: Option<u64> = None;
        let (status, body) = match self {
            Self::BadRequest(msg) => (
                StatusCode::BAD_REQUEST,
                ErrorBody::with_message("bad_request", msg),
            ),
            Self::Unauthorized => {
                unauthorized = true;
                (StatusCode::UNAUTHORIZED, ErrorBody::new("unauthorized"))
            }
            Self::UserNotFound => (
                StatusCode::NOT_FOUND,
                ErrorBody::with_message("user_not_found", "osu! user not found".into()),
            ),
            Self::NotFound {
                reason,
                job_id,
                missing_ids,
            } => (
                StatusCode::NOT_FOUND,
                ErrorBody {
                    error: "not_found".into(),
                    reason: Some(reason),
                    job_id,
                    missing_ids,
                    ..Default::default()
                },
            ),
            Self::Conflict(msg) => (
                StatusCode::CONFLICT,
                ErrorBody::with_message("conflict", msg),
            ),
            Self::PayloadTooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorBody::new("payload_too_large"),
            ),
            Self::TooManyRequests {
                code,
                message,
                retry_after,
            } => {
                let secs = retry_after.as_nanos().div_ceil(1_000_000_000).max(1) as u64;
                retry_after_secs = Some(secs);
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    ErrorBody {
                        error: code.into(),
                        message: Some(message),
                        retry_after_seconds: Some(secs),
                        ..Default::default()
                    },
                )
            }
            Self::UpstreamUnavailable {
                message,
                retry_after,
            } => {
                let secs =
                    retry_after.map(|wait| wait.as_nanos().div_ceil(1_000_000_000).max(1) as u64);
                retry_after_secs = secs;
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    ErrorBody {
                        error: "upstream_unavailable".into(),
                        message: Some(message),
                        retry_after_seconds: secs,
                        ..Default::default()
                    },
                )
            }
            Self::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                ErrorBody::new("unavailable"),
            ),
            Self::Internal => (
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorBody::new("internal"),
            ),
        };
        let mut response = (status, Json(body)).into_response();
        if unauthorized {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        if let Some(secs) = retry_after_secs {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(secs));
        }
        response
    }
}

impl From<sqlx::Error> for WebError {
    fn from(error: sqlx::Error) -> Self {
        match &error {
            sqlx::Error::RowNotFound => Self::not_found(MissingReason::Missing),
            sqlx::Error::PoolTimedOut => Self::Unavailable,
            other => {
                tracing::error!(error = %other, "database query failed");
                Self::Internal
            }
        }
    }
}

impl From<DbError> for WebError {
    fn from(error: DbError) -> Self {
        match &error {
            DbError::QueueFull => Self::Unavailable,
            DbError::SetNotFound(_)
            | DbError::JobNotFound(_)
            | DbError::AccountNotFound(_)
            | DbError::ManagedFileNotFound(_) => Self::not_found(MissingReason::Missing),
            DbError::SetDisabled(_) => Self::Conflict("beatmapset is disabled".into()),
            other => {
                tracing::error!(error = %other, "database operation failed");
                Self::Internal
            }
        }
    }
}

impl From<MirrorError> for WebError {
    fn from(error: MirrorError) -> Self {
        match error {
            MirrorError::Invalid(msg) => Self::BadRequest(msg),
            MirrorError::Unavailable => Self::Unavailable,
            MirrorError::Conflict => Self::Conflict("concurrent update".into()),
            MirrorError::Db(err) => err.into(),
            MirrorError::Storage(err) => err.into(),
            MirrorError::Json(err) => {
                tracing::error!(error = %err, "metadata serialization failed");
                Self::Internal
            }
        }
    }
}

impl From<StorageError> for WebError {
    fn from(error: StorageError) -> Self {
        match error {
            StorageError::Invalid(msg) => Self::BadRequest(msg),
            StorageError::Limit(_) => Self::PayloadTooLarge,
            other => {
                tracing::error!(error = %other, "storage operation failed");
                Self::Internal
            }
        }
    }
}

impl From<JobsError> for WebError {
    fn from(error: JobsError) -> Self {
        match error {
            JobsError::Invalid(msg) => Self::BadRequest(msg),
            JobsError::UploadConflict(set_id) => Self::Conflict(format!(
                "upload already in progress for beatmapset {set_id}"
            )),
            JobsError::Db(err) => err.into(),
            other => {
                tracing::error!(error = %other, "job submission failed");
                Self::Internal
            }
        }
    }
}

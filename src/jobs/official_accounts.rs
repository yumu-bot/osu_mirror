use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, Utc};

use crate::{
    config::Config,
    db::{Db, DbError, DownloadState, LeaseToken},
    http_client::{
        BoxFuture, DownloadError, DownloadFailure, OfficialAccount, OfficialAccountStore,
        OfficialDownloadState, OsuCookie, SourceStoreError,
    },
};

pub(crate) struct OfficialAccountBridge {
    db: Db,
    config: &'static Config,
    set_id: i64,
    official_set_id: i64,
    token: LeaseToken,
}

impl OfficialAccountBridge {
    pub(crate) fn new(
        db: Db,
        config: &'static Config,
        set_id: i64,
        official_set_id: i64,
        token: LeaseToken,
    ) -> Self {
        Self {
            db,
            config,
            set_id,
            official_set_id,
            token,
        }
    }
}

impl OfficialAccountStore for OfficialAccountBridge {
    fn acquire_account(&self) -> BoxFuture<'_, Result<Option<OfficialAccount>, SourceStoreError>> {
        Box::pin(async move {
            let slot = self
                .db
                .acquire_download_slot(
                    self.set_id,
                    self.token,
                    Duration::hours(24),
                    Duration::seconds(self.config.downloader.timeout_seconds as i64 + 60),
                )
                .await
                .map_err(|err| SourceStoreError::Other(err.to_string()))?;
            let Some(slot) = slot else {
                return Ok(None);
            };
            let account_label = masked_account(slot.account_id);
            tracing::info!(
                account = %account_label,
                set_id = self.set_id,
                official_set_id = self.official_set_id,
                "official package download started"
            );
            Ok(Some(OfficialAccount {
                account_id: slot.account_id,
                event_id: slot.event_id,
                session_rev: slot.session_rev,
                session: slot.session.expose().to_vec(),
                is_probe: slot.is_probe,
            }))
        })
    }

    fn refresh_session<'a>(
        &'a self,
        account: &'a OfficialAccount,
        cookie: &'a OsuCookie,
    ) -> BoxFuture<'a, Result<(), SourceStoreError>> {
        Box::pin(async move {
            let account_label = masked_account(account.account_id);
            let session = match cookie.to_bytea() {
                Ok(session) => session,
                Err(_) => {
                    tracing::warn!(
                        account = %account_label,
                        failure = "session_serialize",
                        "download session refresh skipped"
                    );
                    return Ok(());
                }
            };
            match self
                .db
                .refresh_session_from_response(account.account_id, account.session_rev, &session)
                .await
            {
                Ok(true) => {}
                Ok(false) => tracing::debug!(
                    account = %account_label,
                    "download session refresh superseded by administrator update"
                ),
                Err(error) => tracing::warn!(
                    account = %account_label,
                    failure = db_failure_category(&error),
                    "download session refresh failed"
                ),
            }
            Ok(())
        })
    }

    fn invalidate_session<'a>(
        &'a self,
        account: &'a OfficialAccount,
        reason: &'static str,
    ) -> BoxFuture<'a, Result<(), SourceStoreError>> {
        Box::pin(async move {
            let account_label = masked_account(account.account_id);
            let disabled = self
                .db
                .invalidate_account_session(account.account_id, account.session_rev)
                .await
                .map_err(|err| SourceStoreError::Other(err.to_string()))?;
            if disabled {
                tracing::warn!(
                    account = %account_label,
                    failure = reason,
                    "download account session invalidated"
                );
            } else {
                tracing::debug!(
                    account = %account_label,
                    failure = reason,
                    "download account session already replaced"
                );
            }
            Ok(())
        })
    }

    fn finish_download<'a>(
        &'a self,
        account: &'a OfficialAccount,
        state: OfficialDownloadState,
        bytes: Option<u64>,
    ) -> BoxFuture<'a, Result<(), SourceStoreError>> {
        Box::pin(async move {
            let db_state = match state {
                OfficialDownloadState::NotSent => DownloadState::NotSent,
                OfficialDownloadState::Succeeded => DownloadState::Succeeded,
                OfficialDownloadState::Failed => DownloadState::Failed,
            };
            self.db
                .finish_download_event(account.event_id, db_state, bytes.map(|n| n as i64))
                .await
                .map_err(|err| SourceStoreError::Other(err.to_string()))?;
            if matches!(state, OfficialDownloadState::Succeeded) && account.is_probe {
                self.db
                    .complete_download_probe(account.event_id)
                    .await
                    .map_err(|err| SourceStoreError::Other(err.to_string()))?;
            }
            Ok(())
        })
    }

    fn handle_download_failure<'a>(
        &'a self,
        account: &'a OfficialAccount,
        failure: &'a DownloadFailure,
    ) -> BoxFuture<'a, Result<(), SourceStoreError>> {
        Box::pin(async move {
            let account_label = masked_account(account.account_id);
            let status = failure
                .response
                .as_ref()
                .map(|response| response.status.as_u16());
            if matches!(status, Some(401 | 403)) {
                self.invalidate_session(account, "download_auth").await?;
            }
            if matches!(status, Some(429 | 503)) {
                let now = Utc::now();
                let configured =
                    now + Duration::seconds(self.config.downloader.account_cooldown_seconds as i64);
                let retry_after = failure
                    .response
                    .as_ref()
                    .and_then(|response| response.headers.get(reqwest::header::RETRY_AFTER))
                    .and_then(|value| value.to_str().ok())
                    .and_then(parse_retry_after);
                let until = retry_after.map_or(configured, |time| time.max(configured));
                self.db
                    .set_account_cooldown(
                        account.account_id,
                        Some(until),
                        "upstream download limited",
                    )
                    .await
                    .map_err(|err| SourceStoreError::Other(err.to_string()))?;
                self.db
                    .note_download_limit(
                        account.event_id,
                        Duration::minutes(5),
                        StdDuration::from_secs(self.config.downloader.shared_cooldown_seconds),
                        retry_after,
                    )
                    .await
                    .map_err(|err| SourceStoreError::Other(err.to_string()))?;
                tracing::warn!(
                    account = %account_label,
                    status = status.unwrap_or_default(),
                    cooldown_until = %until,
                    failure = "download_limited",
                    "download limited by upstream; account cooled down"
                );
            }
            tracing::warn!(
                account = %account_label,
                status = ?status,
                failure = download_failure_category(failure),
                "official download attempt failed"
            );
            Ok(())
        })
    }
}

pub(crate) fn download_failure_category(failure: &DownloadFailure) -> &'static str {
    if let Some(status) = failure
        .response
        .as_ref()
        .map(|response| response.status.as_u16())
    {
        return match status {
            401 | 403 => "download_auth",
            404 => "download_not_found",
            429 | 503 => "download_limited",
            _ => "download_http_status",
        };
    }
    match &failure.reason {
        DownloadError::Cancelled => "download_cancelled",
        DownloadError::WaitTimeout | DownloadError::DownloadTimeout => "download_timeout",
        DownloadError::SizeLimitExceeded { .. } => "package_too_large",
        DownloadError::SourceOverloaded | DownloadError::RateLimited => "download_limited",
        DownloadError::NotFound => "download_not_found",
        DownloadError::Store(_) => "download_store",
        DownloadError::Http(_) => "download_http",
        DownloadError::Io(_) => "download_io",
        DownloadError::InvalidConfig(_) => "download_configuration",
        DownloadError::DestinationExists(_)
        | DownloadError::ResumeMismatch
        | DownloadError::ResumeUnsupported
        | DownloadError::ResourceChanged
        | DownloadError::InvalidResponse(_) => "download_invalid_response",
    }
}

fn db_failure_category(error: &DbError) -> &'static str {
    match error {
        DbError::LeaseLost { .. } => "lease_lost",
        DbError::SetDisabled(_) => "set_disabled",
        DbError::PublishConflict { .. } => "publish_conflict",
        DbError::QueueFull => "queue_full",
        DbError::DedupConflict(_) => "dedup_conflict",
        DbError::SetNotFound(_) => "set_not_found",
        DbError::AccountNotFound(_) => "account_not_found",
        _ => "database",
    }
}

fn parse_retry_after(value: &str) -> Option<DateTime<Utc>> {
    let now = Utc::now();
    value
        .parse::<i64>()
        .ok()
        .filter(|seconds| *seconds >= 0)
        .and_then(Duration::try_seconds)
        .and_then(|duration| now.checked_add_signed(duration))
        .or_else(|| {
            DateTime::parse_from_rfc2822(value)
                .ok()
                .map(|time| time.with_timezone(&Utc))
        })
}

fn masked_account(account_id: i64) -> String {
    format!("account:**{}", account_id.rem_euclid(100))
}

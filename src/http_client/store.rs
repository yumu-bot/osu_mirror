use super::{DownloadFailure, OsuCookie};
use std::{future::Future, pin::Pin};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, thiserror::Error)]
pub enum SourceStoreError {
    #[error("source store: {0}")]
    Other(String),
}

pub trait SourceStateStore: Send + Sync {
    fn get<'a>(
        &'a self,
        source_id: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, SourceStoreError>>;
    fn set<'a>(
        &'a self,
        source_id: &'a str,
        key: &'a str,
        value: Vec<u8>,
    ) -> BoxFuture<'a, Result<(), SourceStoreError>>;
    fn delete<'a>(
        &'a self,
        source_id: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<(), SourceStoreError>>;
}

#[derive(Default)]
pub struct NoopStateStore;
impl SourceStateStore for NoopStateStore {
    fn get<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, SourceStoreError>> {
        Box::pin(async { Ok(None) })
    }
    fn set<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: Vec<u8>,
    ) -> BoxFuture<'a, Result<(), SourceStoreError>> {
        Box::pin(async { Ok(()) })
    }
    fn delete<'a>(&'a self, _: &'a str, _: &'a str) -> BoxFuture<'a, Result<(), SourceStoreError>> {
        Box::pin(async { Ok(()) })
    }
}

pub struct OfficialAccount {
    pub account_id: i64,
    pub event_id: i64,
    pub session_rev: i64,
    pub session: Vec<u8>,
    pub is_probe: bool,
}

#[derive(Clone, Copy)]
pub enum OfficialDownloadState {
    NotSent,
    Succeeded,
    Failed,
}

pub trait OfficialAccountStore: Send + Sync {
    fn acquire_account(&self) -> BoxFuture<'_, Result<Option<OfficialAccount>, SourceStoreError>>;
    fn refresh_session<'a>(
        &'a self,
        account: &'a OfficialAccount,
        cookie: &'a OsuCookie,
    ) -> BoxFuture<'a, Result<(), SourceStoreError>>;
    fn invalidate_session<'a>(
        &'a self,
        account: &'a OfficialAccount,
        reason: &'static str,
    ) -> BoxFuture<'a, Result<(), SourceStoreError>>;
    fn finish_download<'a>(
        &'a self,
        account: &'a OfficialAccount,
        state: OfficialDownloadState,
        bytes: Option<u64>,
    ) -> BoxFuture<'a, Result<(), SourceStoreError>>;
    fn handle_download_failure<'a>(
        &'a self,
        account: &'a OfficialAccount,
        failure: &'a DownloadFailure,
    ) -> BoxFuture<'a, Result<(), SourceStoreError>>;
}

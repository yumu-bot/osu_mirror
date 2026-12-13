use chrono::{Duration, Utc};
use rosu_v2::error::OsuError;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use super::{Jobs, error::JobsError};
use crate::{
    db::*,
    mirror::{model::UpstreamSnapshot, upstream},
};

impl Jobs {
    pub(super) async fn api_loop(&self, stop: CancellationToken) -> Result<(), JobsError> {
        loop {
            match self.api_loop_inner(stop.clone()).await {
                Err(JobsError::Db(DbError::QueryFenceLost(_))) => continue,
                result => return result,
            }
        }
    }

    async fn api_loop_inner(&self, stop: CancellationToken) -> Result<(), JobsError> {
        loop {
            if stop.is_cancelled() {
                return Ok(());
            }
            if self
                .mirror
                .db
                .service_cooldown_until("api")
                .await?
                .is_some_and(|until| until > Utc::now())
            {
                tokio::select! {_ = stop.cancelled() => return Ok(()), _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}}
                continue;
            }
            let Some(query) = self
                .mirror
                .db
                .claim_next_api_query(Duration::seconds(
                    self.config.osu_api.timeout_seconds as i64 + 120,
                ))
                .await?
            else {
                tokio::select! {_ = stop.cancelled() => return Ok(()), _ = tokio::time::sleep(std::time::Duration::from_secs(self.config.scheduler.poll_seconds)) => {}}
                continue;
            };
            // 仅管理员手动检查的首次尝试豁免额度, 失败重试与一致性复查仍计入后台窗口.
            let source = if query.priority >= 100
                && query
                    .metadata
                    .get("admin_quota_exempt")
                    .and_then(|value| value.as_bool())
                    == Some(true)
                && query
                    .metadata
                    .get("admin_quota_exempt_used")
                    .and_then(|value| value.as_bool())
                    != Some(true)
            {
                ApiSource::Admin
            } else {
                ApiSource::Background
            };
            let event_id = match self
                .mirror
                .db
                .reserve_api_slot(
                    QuotaWindow {
                        limit: self.config.osu_api.quota as i64,
                        window: Duration::seconds(self.config.osu_api.window_seconds as i64),
                    },
                    Some(query.id),
                    source,
                )
                .await?
            {
                ApiSlot::Granted { event_id } => event_id,
                ApiSlot::WindowFull { retry_after } => {
                    tracing::info!(
                        query_id = query.id,
                        job_id = ?query.job_id,
                        retry_after_ms = retry_after.as_millis() as u64,
                        retry_reason = "waiting for API quota",
                        "api query deferred"
                    );
                    self.mirror
                        .db
                        .requeue_api_query(
                            query.id,
                            query.fencing,
                            Utc::now()
                                + Duration::from_std(retry_after).unwrap_or(Duration::hours(1)),
                            "waiting for API quota",
                        )
                        .await?;
                    continue;
                }
            };
            let result = tokio::select! {
                _ = stop.cancelled() => {
                    self.mirror.db.record_api_event(event_id,ApiEventState::Unknown).await?;
                    self.mirror.db.requeue_api_query(query.id,query.fencing,Utc::now(),"service stopping").await?;
                    return Ok(());
                }
                result = tokio::time::timeout(std::time::Duration::from_secs(self.config.osu_api.timeout_seconds), self.execute_query(&query).instrument(tracing::debug_span!("api_query", query_id = query.id, kind = ?query.kind, fencing = query.fencing))) => result.unwrap_or(Err(JobsError::Api(OsuError::RequestTimeout))),
            };
            match result {
                Ok(value) => {
                    self.mirror
                        .db
                        .record_api_event(event_id, ApiEventState::Sent)
                        .await?;
                    self.mirror
                        .db
                        .finish_api_query(
                            query.id,
                            query.fencing,
                            ApiQueryFinish::Done {
                                summary: Some(value.to_string()),
                            },
                        )
                        .await?;
                }
                Err(JobsError::Api(OsuError::NotFound)) => {
                    self.mirror
                        .db
                        .record_api_event(event_id, ApiEventState::Failed)
                        .await?;
                    self.mirror
                        .db
                        .finish_api_query(
                            query.id,
                            query.fencing,
                            ApiQueryFinish::Missing {
                                until: Utc::now()
                                    + Duration::seconds(
                                        self.config.osu_api.not_found_seconds as i64,
                                    ),
                            },
                        )
                        .await?;
                }
                Err(error) => {
                    let limited = matches!(
                        &error,
                        JobsError::Api(
                            OsuError::ServiceUnavailable { .. } | OsuError::Parsing { .. }
                        )
                    ) || matches!(&error, JobsError::Api(OsuError::Response {status,..}) if status.as_u16() == 429 || status.as_u16() == 503);
                    tracing::warn!(query_id = query.id, limited, "api query failed");
                    self.mirror
                        .db
                        .record_api_event(event_id, ApiEventState::Failed)
                        .await?;
                    if limited {
                        self.mirror
                            .db
                            .upsert_service_cooldown(
                                "api",
                                Utc::now()
                                    + Duration::seconds(self.config.osu_api.retry_seconds as i64),
                                1,
                                "upstream API unavailable",
                            )
                            .await?;
                    }
                    self.mirror
                        .db
                        .finish_api_query(
                            query.id,
                            query.fencing,
                            ApiQueryFinish::Failed {
                                error: "upstream API query failed".into(),
                            },
                        )
                        .await?;
                }
            }
        }
    }

    async fn execute_query(&self, query: &ApiQueryRow) -> Result<serde_json::Value, JobsError> {
        match query.kind {
            ApiQueryKind::BeatmapResolve => {
                let id = query
                    .beatmap_id
                    .and_then(|id| u32::try_from(id).ok())
                    .filter(|id| *id > 0)
                    .ok_or_else(|| JobsError::Invalid("invalid beatmap query".into()))?;
                let map = self.api.beatmap(id).await?;
                Ok(serde_json::json!({"set_id":map.mapset_id}))
            }
            _ => {
                let id = query
                    .metadata
                    .get("official_set_id")
                    .and_then(|id| id.as_u64())
                    .and_then(|id| u32::try_from(id).ok())
                    .filter(|id| *id > 0)
                    .ok_or_else(|| JobsError::Invalid("invalid set query".into()))?;
                let set = self.api.beatmapset(id).await?;
                Ok(serde_json::to_value(upstream::snapshot(&set)?)?)
            }
        }
    }

    pub(super) async fn query_value(
        &self,
        job: &JobLease,
        kind: ApiQueryKind,
        suffix: &str,
        admin: bool,
        stop: &CancellationToken,
    ) -> Result<serde_json::Value, JobsError> {
        // claim 已把 attempts 加一, 首次执行时为 1, 之后的重试不再享受管理员额度豁免.
        let admin = admin && job.row.attempts <= 1;
        let key = if kind == ApiQueryKind::BeatmapResolve {
            format!("resolve:{}", job.row.metadata["beatmap_id"])
        } else {
            format!("job:{}:{suffix}", job.row.id)
        };
        let id = match self.mirror.db.find_api_query(&key).await? {
            Some(query)
                if query.state != ApiQueryState::Failed
                    && query.state != ApiQueryState::Cancelled
                    && !(query.state == ApiQueryState::Done
                        && query
                            .known_missing_until
                            .is_some_and(|until| until <= Utc::now())) =>
            {
                query.id
            }
            _ => {
                let mut spec = ApiQuerySpec::new(kind, key);
                spec.set_id = job.row.beatmapset_id;
                spec.job_id = Some(job.row.id);
                spec.beatmap_id = job.row.metadata.get("beatmap_id").and_then(|v| v.as_i64());
                spec.metadata = job.row.metadata.clone();
                spec.priority = if admin { 100 } else { 0 };
                self.mirror.db.enqueue_api_query(&spec).await?.job_id
            }
        };
        loop {
            let query = self
                .mirror
                .db
                .get_api_query(id)
                .await?
                .ok_or_else(|| JobsError::Invalid("query disappeared".into()))?;
            match query.state {
                ApiQueryState::Done => {
                    if query
                        .known_missing_until
                        .is_some_and(|until| until > Utc::now())
                    {
                        return Err(JobsError::Api(OsuError::NotFound));
                    }
                    return Ok(serde_json::from_str(
                        query
                            .result_summary
                            .as_deref()
                            .ok_or_else(|| JobsError::Invalid("query has no result".into()))?,
                    )?);
                }
                ApiQueryState::Failed | ApiQueryState::Cancelled => {
                    return Err(JobsError::QueryFailed);
                }
                _ => {}
            }
            tokio::select! {_ = stop.cancelled() => return Err(JobsError::Cancelled), _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}}
        }
    }

    pub(super) async fn query_set(
        &self,
        job: &JobLease,
        suffix: &str,
        admin: bool,
        stop: &CancellationToken,
    ) -> Result<UpstreamSnapshot, JobsError> {
        let value = self
            .query_value(
                job,
                if suffix.starts_with("post:") {
                    ApiQueryKind::ConsistencyCheck
                } else if job.row.kind == JobKind::Import {
                    ApiQueryKind::UploadValidate
                } else {
                    ApiQueryKind::SetLookup
                },
                suffix,
                admin,
                stop,
            )
            .await?;
        Ok(serde_json::from_value(value)?)
    }
}

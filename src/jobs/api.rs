use std::collections::HashMap;

use rosu_v2::error::OsuError;
use time::{Duration, OffsetDateTime};
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use super::{Jobs, error::JobsError};
use crate::{
    db::*,
    mirror::{model::UpstreamSnapshot, upstream},
};

const MAX_BATCH_BEATMAPS: usize = 50;

fn extract_batch_ids(query: &ApiQueryRow) -> Option<Vec<u32>> {
    if query.kind != ApiQueryKind::SetLookup {
        return None;
    }
    let arr = query.metadata.get("beatmap_ids")?.as_array()?;
    if arr.is_empty() || arr.len() > MAX_BATCH_BEATMAPS {
        return None;
    }
    let mut ids = Vec::with_capacity(arr.len());
    for v in arr {
        let id = u32::try_from(v.as_u64()?).ok()?;
        if id == 0 {
            return None;
        }
        ids.push(id);
    }
    Some(ids)
}

fn query_official_set_id(query: &ApiQueryRow) -> Option<u32> {
    query
        .metadata
        .get("official_set_id")
        .and_then(|id| id.as_u64())
        .and_then(|id| u32::try_from(id).ok())
        .filter(|id| *id > 0)
}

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
                .is_some_and(|until| until > OffsetDateTime::now_utc())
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
                            OffsetDateTime::now_utc()
                                + Duration::try_from(retry_after).unwrap_or(Duration::hours(1)),
                            "waiting for API quota",
                        )
                        .await?;
                    continue;
                }
            };
            let lease = Duration::seconds(self.config.osu_api.timeout_seconds as i64 + 120);
            if let Some(first_ids) = extract_batch_ids(&query) {
                // 跨 beatmapset 拼批, 严格保证单次请求不超过 50 张 beatmap.
                let mut batch = vec![(query, first_ids)];
                let mut remaining = MAX_BATCH_BEATMAPS.saturating_sub(batch[0].1.len());
                while remaining > 0 {
                    let Some(extra) = self
                        .mirror
                        .db
                        .claim_batchable_api_query(lease, remaining as i32)
                        .await?
                    else {
                        break;
                    };
                    if let Some(ids) = extract_batch_ids(&extra)
                        && ids.len() <= remaining
                    {
                        remaining -= ids.len();
                        batch.push((extra, ids));
                    } else {
                        let _ = self
                            .mirror
                            .db
                            .requeue_api_query(
                                extra.id,
                                extra.fencing,
                                OffsetDateTime::now_utc(),
                                "batch size mismatch",
                            )
                            .await;
                        break;
                    }
                }
                let all_ids: Vec<u32> = batch
                    .iter()
                    .flat_map(|(_, ids)| ids.iter().copied())
                    .collect();
                let batch_sets = batch.len();
                let batch_maps = all_ids.len();
                let result = tokio::select! {
                    _ = stop.cancelled() => {
                        self.mirror.db.record_api_event(event_id, ApiEventState::Unknown).await?;
                        for (q, _) in &batch {
                            let _ = self.mirror.db.requeue_api_query(q.id, q.fencing, OffsetDateTime::now_utc(), "service stopping").await;
                        }
                        return Ok(());
                    }
                    result = tokio::time::timeout(
                        std::time::Duration::from_secs(self.config.osu_api.timeout_seconds),
                        self.api.beatmapsets(all_ids).instrument(tracing::debug_span!("api_batch_query", sets = batch_sets, beatmaps = batch_maps)),
                    ) => match result {
                        Ok(Ok(maps)) => Ok(maps),
                        Ok(Err(err)) => Err(JobsError::Api(err)),
                        Err(_) => Err(JobsError::Api(OsuError::RequestTimeout)),
                    },
                };
                match result {
                    Ok(maps) => {
                        self.mirror
                            .db
                            .record_api_event(event_id, ApiEventState::Sent)
                            .await?;
                        let mut grouped: HashMap<u32, Vec<&rosu_v2::model::beatmap::Beatmap>> =
                            HashMap::new();
                        for map in &maps {
                            grouped.entry(map.mapset_id).or_default().push(map);
                        }
                        for (q, ids) in &batch {
                            let finish = match query_official_set_id(q) {
                                Some(set_id) => {
                                    match grouped.get(&set_id) {
                                        Some(set_maps) if set_maps.len() == ids.len() => {
                                            let fallback_updated = q
                                            .metadata
                                            .get("last_updated")
                                            .and_then(|v| v.as_str())
                                            .and_then(|s| OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok())
                                            .map(|dt| dt.to_offset(time::UtcOffset::UTC))
                                            .unwrap_or_else(OffsetDateTime::now_utc);
                                            let fallback_storyboard = q
                                                .metadata
                                                .get("storyboard")
                                                .and_then(|v| v.as_bool())
                                                .unwrap_or(false);
                                            match upstream::snapshot_from_beatmaps(
                                                set_id,
                                                set_maps,
                                                fallback_updated,
                                                fallback_storyboard,
                                            )
                                            .and_then(|snap| {
                                                serde_json::to_string(&snap).map_err(|_| {
                                                    crate::mirror::error::MirrorError::Invalid(
                                                        "snapshot serialize failed".into(),
                                                    )
                                                })
                                            }) {
                                                Ok(summary) => ApiQueryFinish::Done {
                                                    summary: Some(summary),
                                                },
                                                Err(_) => ApiQueryFinish::Failed {
                                                    error: "invalid batch snapshot".into(),
                                                },
                                            }
                                        }
                                        _ => {
                                            // 难度被移除不代表整个谱面集不存在.
                                            tracing::info!(
                                                set_id,
                                                query_id = q.id,
                                                "incomplete batch result; retrying by set id"
                                            );
                                            self.mirror
                                                .db
                                                .retry_as_set_lookup(q.id, q.fencing)
                                                .await?;
                                            continue;
                                        }
                                    }
                                }
                                None => ApiQueryFinish::Failed {
                                    error: "invalid set query".into(),
                                },
                            };
                            let _ = self
                                .mirror
                                .db
                                .finish_api_query(q.id, q.fencing, finish)
                                .await;
                        }
                    }
                    Err(error) => {
                        let limited = matches!(
                            &error,
                            JobsError::Api(
                                OsuError::ServiceUnavailable { .. } | OsuError::Parsing { .. }
                            )
                        ) || matches!(&error, JobsError::Api(OsuError::Response {status,..}) if status.as_u16() == 429 || status.as_u16() == 503);
                        tracing::warn!(
                            sets = batch_sets,
                            beatmaps = batch_maps,
                            limited,
                            "api batch query failed"
                        );
                        self.mirror
                            .db
                            .record_api_event(event_id, ApiEventState::Failed)
                            .await?;
                        if limited {
                            self.mirror
                                .db
                                .upsert_service_cooldown(
                                    "api",
                                    OffsetDateTime::now_utc()
                                        + Duration::seconds(
                                            self.config.osu_api.retry_seconds as i64,
                                        ),
                                    1,
                                    "upstream API unavailable",
                                )
                                .await?;
                        }
                        for (q, _) in &batch {
                            let _ = self
                                .mirror
                                .db
                                .finish_api_query(
                                    q.id,
                                    q.fencing,
                                    ApiQueryFinish::Failed {
                                        error: "upstream API query failed".into(),
                                    },
                                )
                                .await;
                        }
                    }
                }
                continue;
            }
            let result = tokio::select! {
                _ = stop.cancelled() => {
                    self.mirror.db.record_api_event(event_id,ApiEventState::Unknown).await?;
                    self.mirror.db.requeue_api_query(query.id,query.fencing,OffsetDateTime::now_utc(),"service stopping").await?;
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
                                until: OffsetDateTime::now_utc()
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
                                OffsetDateTime::now_utc()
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
        let id = self.find_or_enqueue_query(job, kind, suffix, admin).await?;
        self.wait_for_query(id, stop).await
    }

    async fn find_or_enqueue_query(
        &self,
        job: &JobLease,
        kind: ApiQueryKind,
        suffix: &str,
        admin: bool,
    ) -> Result<i64, JobsError> {
        let key = match kind {
            ApiQueryKind::BeatmapResolve => format!("resolve:{}", job.row.metadata["beatmap_id"]),
            _ => format!("job:{}:{suffix}", job.row.id),
        };
        if let Some(query) = self.mirror.db.find_api_query(&key).await?
            && can_reuse_query(&query)
        {
            return Ok(query.id);
        }

        let mut spec = ApiQuerySpec::new(kind, key);
        spec.set_id = job.row.beatmapset_id;
        spec.job_id = Some(job.row.id);
        spec.beatmap_id = job.row.metadata.get("beatmap_id").and_then(|v| v.as_i64());
        spec.metadata = job.row.metadata.clone();
        if kind == ApiQueryKind::SetLookup
            && suffix.starts_with("pre:")
            && job.row.kind == JobKind::CheckUpdate
            && let Some(set_id) = job.row.beatmapset_id
        {
            self.add_batch_metadata(set_id, &mut spec.metadata).await?;
        }

        // claim 已把 attempts 加一, 首次执行时为 1, 之后的重试不再享受管理员额度豁免.
        spec.priority = if admin && job.row.attempts <= 1 {
            100
        } else {
            0
        };
        Ok(self.mirror.db.enqueue_api_query(&spec).await?.job_id)
    }

    async fn add_batch_metadata(
        &self,
        set_id: i64,
        metadata: &mut serde_json::Value,
    ) -> Result<(), JobsError> {
        let ids = self.mirror.db.list_active_beatmap_ids(set_id).await?;
        if !(1..=MAX_BATCH_BEATMAPS).contains(&ids.len()) {
            return Ok(());
        }
        let Some(obj) = metadata.as_object_mut() else {
            return Ok(());
        };
        obj.insert("beatmap_ids".into(), serde_json::json!(ids));

        let Some(set) = self.mirror.db.get_set(set_id).await? else {
            return Ok(());
        };
        if let Some(updated) = set.last_updated {
            obj.insert(
                "last_updated".into(),
                serde_json::json!(
                    updated
                        .format(&time::format_description::well_known::Rfc3339)
                        .map_err(|e| JobsError::Invalid(e.to_string()))?
                ),
            );
        }
        if let Some(storyboard) = set.metadata.get("storyboard").and_then(|v| v.as_bool()) {
            obj.insert("storyboard".into(), serde_json::json!(storyboard));
        }
        Ok(())
    }

    async fn wait_for_query(
        &self,
        id: i64,
        stop: &CancellationToken,
    ) -> Result<serde_json::Value, JobsError> {
        loop {
            let query = self
                .mirror
                .db
                .get_api_query(id)
                .await?
                .ok_or_else(|| JobsError::Invalid("query disappeared".into()))?;
            match query.state {
                ApiQueryState::Done => return query_result(&query),
                ApiQueryState::Failed | ApiQueryState::Cancelled => {
                    return Err(JobsError::QueryFailed);
                }
                ApiQueryState::Queued | ApiQueryState::Running => {}
            }
            tokio::select! {
                _ = stop.cancelled() => return Err(JobsError::Cancelled),
                _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}
            }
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

fn can_reuse_query(query: &ApiQueryRow) -> bool {
    match query.state {
        ApiQueryState::Queued | ApiQueryState::Running => true,
        ApiQueryState::Failed | ApiQueryState::Cancelled => false,
        ApiQueryState::Done => query
            .known_missing_until
            .is_none_or(|until| until > OffsetDateTime::now_utc()),
    }
}

fn query_result(query: &ApiQueryRow) -> Result<serde_json::Value, JobsError> {
    if query
        .known_missing_until
        .is_some_and(|until| until > OffsetDateTime::now_utc())
    {
        return Err(JobsError::Api(OsuError::NotFound));
    }
    let summary = query
        .result_summary
        .as_deref()
        .ok_or_else(|| JobsError::Invalid("query has no result".into()))?;
    Ok(serde_json::from_str(summary)?)
}

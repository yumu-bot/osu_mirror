use std::collections::{HashMap, HashSet};

use rosu_v2::error::OsuError;
use time::{Duration, OffsetDateTime};
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use super::{Jobs, error::JobsError};
use crate::{
    db::*,
    mirror::{model::UpstreamSnapshot, upstream},
    osu_api::UserApiError,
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
        let mut next_backfill = tokio::time::Instant::now();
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
                if self.api.cache_idle() && tokio::time::Instant::now() >= next_backfill {
                    let queued = sqlx::query(include_str!("../../db/backfill.sql"))
                        .bind(self.config.osu_api.retry_seconds.max(1) as f64)
                        .execute(&self.mirror.db.pool)
                        .await
                        .map_err(DbError::from)?;
                    if queued.rows_affected() > 0 {
                        continue;
                    }
                    next_backfill =
                        tokio::time::Instant::now() + std::time::Duration::from_secs(60);
                }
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
                    let extras = self
                        .mirror
                        .db
                        .claim_batchable_api_queries(lease, remaining as i32)
                        .await?;
                    if extras.is_empty() {
                        break;
                    }
                    let mut mismatch = false;
                    for extra in extras {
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
                            mismatch = true;
                        }
                    }
                    if mismatch {
                        break;
                    }
                }
                let mut all_ids = Vec::with_capacity(MAX_BATCH_BEATMAPS - remaining);
                for (_, ids) in &batch {
                    all_ids.extend_from_slice(ids);
                }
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
                        self.api.beatmaps(&all_ids).instrument(tracing::debug_span!("api_batch_query", sets = batch_sets, beatmaps = batch_maps)),
                    ) => result.unwrap_or(Err(UserApiError::Unavailable { retry_after: None })),
                };
                match result {
                    Ok(maps) => {
                        self.mirror
                            .db
                            .record_api_event(event_id, ApiEventState::Sent)
                            .await?;
                        let has_backfill = batch
                            .iter()
                            .any(|(q, _)| q.metadata.get("backfill").is_some());
                        let has_normal = batch
                            .iter()
                            .any(|(q, _)| q.metadata.get("backfill").is_none());
                        let returned_ids: HashSet<u32> = if has_backfill {
                            maps.iter().map(|m| m.id).collect()
                        } else {
                            HashSet::new()
                        };
                        let mut grouped: HashMap<u32, Vec<_>> = if has_normal {
                            HashMap::with_capacity(batch.len())
                        } else {
                            HashMap::new()
                        };
                        if has_normal {
                            for map in &maps {
                                grouped.entry(map.beatmapset_id).or_default().push(map);
                            }
                        }
                        let mut fin_ids = Vec::with_capacity(batch.len());
                        let mut fin_fencings = Vec::with_capacity(batch.len());
                        let mut fin_states = Vec::with_capacity(batch.len());
                        let mut fin_summaries = Vec::with_capacity(batch.len());
                        for (q, ids) in &batch {
                            if q.metadata.get("backfill").is_some() {
                                let (state, summary) =
                                    if ids.iter().all(|id| returned_ids.contains(id)) {
                                        ("done", None)
                                    } else {
                                        ("failed", Some("incomplete metadata batch".to_owned()))
                                    };
                                fin_ids.push(q.id);
                                fin_fencings.push(q.fencing);
                                fin_states.push(state);
                                fin_summaries.push(summary);
                                continue;
                            }
                            let outcome = match query_official_set_id(q) {
                                Some(set_id) => {
                                    match grouped.get(&set_id) {
                                        Some(set_maps) if set_maps.len() == ids.len() => {
                                            let fallback_updated = q
                                                .metadata
                                                .get("last_updated")
                                                .and_then(|v| v.as_str())
                                                .and_then(|s| {
                                                    OffsetDateTime::parse(
                                                        s,
                                                        &time::format_description::well_known::Rfc3339,
                                                    )
                                                    .ok()
                                                })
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
                                                Ok(summary) => ("done", Some(summary)),
                                                Err(_) => (
                                                    "failed",
                                                    Some("invalid batch snapshot".to_owned()),
                                                ),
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
                                None => ("failed", Some("invalid set query".to_owned())),
                            };
                            fin_ids.push(q.id);
                            fin_fencings.push(q.fencing);
                            fin_states.push(outcome.0);
                            fin_summaries.push(outcome.1);
                        }
                        self.mirror
                            .db
                            .finish_api_queries_batch(
                                &fin_ids,
                                &fin_fencings,
                                &fin_states,
                                &fin_summaries,
                            )
                            .await?;
                    }
                    Err(error) => {
                        let retry_after = match error {
                            UserApiError::RateLimited { retry_after } => Some(retry_after),
                            UserApiError::Unavailable { retry_after } => retry_after,
                            UserApiError::UserNotFound => None,
                        };
                        tracing::warn!(
                            sets = batch_sets,
                            beatmaps = batch_maps,
                            limited = retry_after.is_some(),
                            "api batch query failed"
                        );
                        self.mirror
                            .db
                            .record_api_event(event_id, ApiEventState::Failed)
                            .await?;
                        if let Some(wait) = retry_after {
                            self.mirror
                                .db
                                .upsert_service_cooldown(
                                    "api",
                                    OffsetDateTime::now_utc() + wait,
                                    1,
                                    "upstream API unavailable",
                                )
                                .await?;
                        }
                        let fin_ids: Vec<i64> = batch.iter().map(|(q, _)| q.id).collect();
                        let fin_fencings: Vec<i64> = batch.iter().map(|(q, _)| q.fencing).collect();
                        let fin_states = vec!["failed"; batch.len()];
                        let fin_summaries =
                            vec![Some("upstream API query failed".to_owned()); batch.len()];
                        let _ = self
                            .mirror
                            .db
                            .finish_api_queries_batch(
                                &fin_ids,
                                &fin_fencings,
                                &fin_states,
                                &fin_summaries,
                            )
                            .await;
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
                                summary: Some(value),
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

    async fn execute_query(&self, query: &ApiQueryRow) -> Result<String, JobsError> {
        match query.kind {
            ApiQueryKind::BeatmapResolve => {
                let id = query
                    .beatmap_id
                    .and_then(|id| u32::try_from(id).ok())
                    .filter(|id| *id > 0)
                    .ok_or_else(|| JobsError::Invalid("invalid beatmap query".into()))?;
                let map = self.api.beatmap(id).await?;
                Ok(format!("{{\"set_id\":{}}}", map.mapset_id))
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
                if query.metadata.get("backfill").is_some() {
                    return Ok("null".to_owned());
                }
                Ok(serde_json::to_string(&upstream::snapshot(&set)?)?)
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
        let id = self
            .find_or_enqueue_query(job, kind, suffix, admin, None)
            .await?;
        self.wait_for_query(id, stop).await
    }

    async fn find_or_enqueue_query(
        &self,
        job: &JobLease,
        kind: ApiQueryKind,
        suffix: &str,
        admin: bool,
        known_set: Option<&BeatmapsetRow>,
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
            self.add_batch_metadata(set_id, known_set, &mut spec.metadata)
                .await?;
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
        known_set: Option<&BeatmapsetRow>,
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

        let fetched;
        let set = match known_set.filter(|row| row.id == set_id) {
            Some(row) => row,
            None => {
                let Some(row) = self.mirror.db.get_set(set_id).await? else {
                    return Ok(());
                };
                fetched = row;
                &fetched
            }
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

    async fn wait_for_query<T: serde::de::DeserializeOwned>(
        &self,
        id: i64,
        stop: &CancellationToken,
    ) -> Result<T, JobsError> {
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
        known_set: Option<&BeatmapsetRow>,
        suffix: &str,
        admin: bool,
        stop: &CancellationToken,
    ) -> Result<UpstreamSnapshot, JobsError> {
        let kind = if suffix.starts_with("post:") {
            ApiQueryKind::ConsistencyCheck
        } else if job.row.kind == JobKind::Import {
            ApiQueryKind::UploadValidate
        } else {
            ApiQueryKind::SetLookup
        };
        let id = self
            .find_or_enqueue_query(job, kind, suffix, admin, known_set)
            .await?;
        self.wait_for_query(id, stop).await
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

fn query_result<T: serde::de::DeserializeOwned>(query: &ApiQueryRow) -> Result<T, JobsError> {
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

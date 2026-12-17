use serde_json::json;

use super::{
    Jobs,
    error::JobsError,
    model::{CacheOutcome, CacheState, RedownloadOutcome},
};
use crate::db::{DbError, JobKind, JobSpec, JobState, SetSource};

impl Jobs {
    pub async fn cache_set(&self, official_id: u32) -> Result<CacheOutcome, JobsError> {
        if official_id == 0 {
            return Err(JobsError::Invalid("invalid set id".into()));
        }
        if let Some(set) = self
            .mirror
            .db
            .get_set_by_official(official_id as i64)
            .await?
        {
            if set.is_disabled() {
                return Err(JobsError::Invalid("beatmapset is disabled".into()));
            }
            if set.ready {
                return Ok(CacheOutcome {
                    set_id: set.id,
                    official_set_id: official_id,
                    job_id: None,
                    reused: true,
                    state: CacheState::Ready,
                });
            }
            if set.source == SetSource::Upload && !set.update_enabled {
                return Err(JobsError::Invalid("upload update disabled".into()));
            }
        }

        let mut spec = JobSpec::new(JobKind::PrepareSet, format!("prepare:{official_id}"), None);
        spec.priority = 100;
        spec.metadata = json!({"official_set_id": official_id, "admin": true});
        let (set, outcome) = self
            .mirror
            .db
            .prepare_set_stub_bounded(official_id as i64, &spec, self.config.scheduler.max_queued)
            .await?;
        if set.is_disabled() {
            return Err(JobsError::Invalid("beatmapset is disabled".into()));
        }
        Ok(CacheOutcome {
            set_id: set.id,
            official_set_id: official_id,
            job_id: Some(outcome.job_id),
            reused: outcome.reused,
            state: CacheState::Queued,
        })
    }

    pub async fn force_redownload(&self, official_id: u32) -> Result<RedownloadOutcome, JobsError> {
        if official_id == 0 {
            return Err(JobsError::Invalid("invalid set id".into()));
        }
        let set = self
            .mirror
            .db
            .get_set_by_official(official_id as i64)
            .await?
            .ok_or_else(|| JobsError::Invalid("set not collected".into()))?;
        if set.is_disabled() {
            return Err(JobsError::Invalid("beatmapset is disabled".into()));
        }
        if set.source == SetSource::Upload && !set.update_enabled {
            return Err(JobsError::Invalid("upload update disabled".into()));
        }

        if let Some((job_id, status)) = self.active_force_job(set.id).await? {
            return Ok(RedownloadOutcome {
                set_id: set.id,
                official_set_id: official_id,
                job_id,
                reused: true,
                status,
            });
        }

        let mut spec = JobSpec::new(
            JobKind::CheckUpdate,
            format!("check:{official_id}"),
            Some(set.id),
        );
        spec.priority = 100;
        spec.metadata = json!({
            "official_set_id": official_id,
            "admin": true,
            "force": true,
        });
        let outcome = self
            .mirror
            .db
            .enqueue_job_bounded(&spec, self.config.scheduler.max_queued)
            .await?;
        if !outcome.reused {
            return Ok(RedownloadOutcome {
                set_id: set.id,
                official_set_id: official_id,
                job_id: outcome.job_id,
                reused: false,
                status: "queued".into(),
            });
        }

        let active = self
            .mirror
            .db
            .job(outcome.job_id)
            .await?
            .ok_or_else(|| JobsError::Invalid("job disappeared".into()))?;

        if matches!(active.state, JobState::Queued | JobState::Running)
            && active
                .metadata
                .get("force")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
        {
            return Ok(RedownloadOutcome {
                set_id: set.id,
                official_set_id: official_id,
                job_id: active.id,
                reused: true,
                status: if active.state == JobState::Running {
                    "running"
                } else {
                    "queued"
                }
                .into(),
            });
        }

        if active.state == JobState::Queued {
            let upgraded = sqlx::query_as::<_, (i64,)>(
                "UPDATE jobs
                 SET metadata = jsonb_set(metadata, '{force}', 'true'::jsonb),
                     priority = GREATEST(priority, 100),
                     run_after = now()
                 WHERE id = $1 AND state = 'queued'
                 RETURNING id",
            )
            .bind(active.id)
            .fetch_optional(&self.mirror.db.pool)
            .await
            .map_err(DbError::from)?;
            if upgraded.is_some() {
                self.mirror.db.signals.wake(active.kind, 100);
                return Ok(RedownloadOutcome {
                    set_id: set.id,
                    official_set_id: official_id,
                    job_id: active.id,
                    reused: true,
                    status: "queued".into(),
                });
            }
        }

        // 原任务可能已进入 running, 改投独立去重键的 force 任务等待 set 级互斥.
        let mut follow = JobSpec::new(
            JobKind::CheckUpdate,
            format!("redownload:{official_id}"),
            Some(set.id),
        );
        follow.priority = 100;
        follow.metadata = json!({
            "official_set_id": official_id,
            "admin": true,
            "force": true,
        });
        let follow = self
            .mirror
            .db
            .enqueue_job_bounded(&follow, self.config.scheduler.max_queued)
            .await?;
        Ok(RedownloadOutcome {
            set_id: set.id,
            official_set_id: official_id,
            job_id: follow.job_id,
            reused: follow.reused,
            status: "queued_after_running".into(),
        })
    }

    async fn active_force_job(&self, set_id: i64) -> Result<Option<(i64, String)>, JobsError> {
        let row = sqlx::query_as::<_, (i64, String)>(
            "SELECT id, state FROM jobs
             WHERE beatmapset_id = $1 AND kind = 'check_update'
               AND state IN ('queued', 'running')
               AND metadata ? 'force'
             ORDER BY CASE WHEN state = 'running' THEN 0 ELSE 1 END, id
             LIMIT 1",
        )
        .bind(set_id)
        .fetch_optional(&self.mirror.db.pool)
        .await
        .map_err(DbError::from)?;
        Ok(row.map(|(job_id, state)| {
            (
                job_id,
                if state == "running" {
                    "running"
                } else {
                    "queued"
                }
                .to_owned(),
            )
        }))
    }
}

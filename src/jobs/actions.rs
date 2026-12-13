use serde_json::json;

use super::{
    Jobs,
    error::JobsError,
    model::{CacheOutcome, CacheState, RedownloadOutcome},
};
use crate::db::{DbError, JobKind, JobSpec, JobState, SetSource};

impl Jobs {
    /// 主动缓存: 已就绪直接返回; 未建档或未就绪时提交 prepare 任务.
    /// 复用 `prepare:{id}` 去重键, 并遵循 scheduler.max_queued 队列上限.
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
            // 上传且关闭更新时不得被官方包隐式覆盖, 与发布保护保持一致.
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

    /// 强制重新下载: 在普通 update_check 语义上携带 force 标记.
    /// 只重新拉取并走原有 CAS 发布流程, 不清空 ready, 不提前删除旧文件.
    /// 与普通检查共用 `check:{id}` 去重键; 若正在运行的普通任务无法被提级,
    /// 则改投 `redownload:{id}` 后续任务, 保证 force 不被静默丢弃.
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

        // 已有 force 任务时不重复投递, 直接复用其执行进度.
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

        // 并发请求可能已投递/复用 force 任务, 直接沿用.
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

        // 复用了已排队任务: 在启动前合并 force, 不创建第二个任务.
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
                return Ok(RedownloadOutcome {
                    set_id: set.id,
                    official_set_id: official_id,
                    job_id: active.id,
                    reused: true,
                    status: "queued".into(),
                });
            }
        }

        // 竞态下任务可能已进入 running 并开始解析旧 metadata; 再投递一个带
        // 独立去重键的 force 任务, 由 set 级领取互斥保证不并发执行.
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

    /// 返回该 set 上仍在队列/执行中的 force 检查任务.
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

use std::borrow::Cow;

use time::OffsetDateTime;

use super::model::*;
use super::{Db, DbError};

/// API 滑动额度事务串行化用的 advisory lock 常量.
const API_QUOTA_LOCK: i64 = 771_001;
/// 有界入队计数串行化用的 advisory lock 常量.
const JOB_QUEUE_LOCK: i64 = 771_002;
/// set 级领取互斥的 advisory lock 基址, 键 = 基址 wrapping_add(set_id).
const SET_CLAIM_LOCK: i64 = 771_000_000_000;

/// 管理员入队 (priority >= 100) 复用活跃任务时升级: queued 立即执行, running 只补 admin 标记
/// (不改 lease, 已发请求不重发); 该任务已排队的 set_lookup 查询同步提级, 仅首次尝试且未消费时
/// 标记额度豁免, consistency_check 不提.
async fn upgrade_if_admin(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    job_id: i64,
    spec: &JobSpec,
) -> Result<(), DbError> {
    if spec.priority < 100 {
        return Ok(());
    }
    sqlx::query(
        "UPDATE jobs
         SET priority = GREATEST(priority, $2),
             run_after = CASE WHEN state = 'queued' THEN now() ELSE run_after END,
             metadata = jsonb_set(metadata, '{admin}', 'true')
         WHERE id = $1 AND state IN ('queued', 'running')",
    )
    .bind(job_id)
    .bind(spec.priority)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE api_queries
         SET priority = 100,
             run_after = now(),
             metadata = CASE
                 WHEN NOT (metadata ? 'admin_quota_exempt_used')
                  AND EXISTS (SELECT 1 FROM jobs WHERE id = $1 AND attempts <= 1)
                 THEN jsonb_set(metadata, '{admin_quota_exempt}', 'true'::jsonb)
                 ELSE metadata
             END
         WHERE job_id = $1 AND state = 'queued' AND kind = 'set_lookup'",
    )
    .bind(job_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn insert_job<'e, E>(
    executor: E,
    spec: &JobSpec,
    beatmapset_id: Option<i64>,
) -> Result<Option<i64>, DbError>
where
    E: sqlx::PgExecutor<'e>,
{
    let inserted = sqlx::query_as::<_, (i64,)>(
        "INSERT INTO jobs (kind, dedup_key, beatmapset_id, run_after, priority, metadata)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (dedup_key) WHERE state IN ('queued', 'running') DO NOTHING
         RETURNING id",
    )
    .bind(spec.kind)
    .bind(&spec.dedup_key)
    .bind(beatmapset_id)
    .bind(spec.run_after)
    .bind(spec.priority)
    .bind(&spec.metadata)
    .fetch_optional(executor)
    .await?;

    Ok(inserted.map(|(id,)| id))
}

/// 有界入队: 先复用活跃任务, 再以活跃任务总数限额, 满则 QueueFull.
/// 须在事务内调用, 依赖 advisory xact lock 串行化.
async fn bounded_enqueue(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    spec: &JobSpec,
    beatmapset_id: Option<i64>,
    max_queued: i64,
) -> Result<EnqueueOutcome, DbError> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(JOB_QUEUE_LOCK)
        .execute(&mut **tx)
        .await?;

    let active = sqlx::query_as::<_, (i64,)>(
        "SELECT id FROM jobs WHERE dedup_key = $1 AND state IN ('queued', 'running') LIMIT 1",
    )
    .bind(&spec.dedup_key)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((job_id,)) = active {
        upgrade_if_admin(tx, job_id, spec).await?;
        return Ok(EnqueueOutcome {
            job_id,
            reused: true,
        });
    }

    let (count,) = sqlx::query_as::<_, (i64,)>(
        "SELECT count(*) FROM jobs WHERE state IN ('queued', 'running')",
    )
    .fetch_one(&mut **tx)
    .await?;
    if count >= max_queued {
        return Err(DbError::QueueFull);
    }

    if let Some(job_id) = insert_job(&mut **tx, spec, beatmapset_id).await? {
        return Ok(EnqueueOutcome {
            job_id,
            reused: false,
        });
    }
    let row = sqlx::query_as::<_, (i64,)>(
        "SELECT id FROM jobs WHERE dedup_key = $1 AND state IN ('queued', 'running') LIMIT 1",
    )
    .bind(&spec.dedup_key)
    .fetch_optional(&mut **tx)
    .await?;
    let (job_id,) = row.ok_or_else(|| DbError::DedupConflict(spec.dedup_key.clone()))?;
    upgrade_if_admin(tx, job_id, spec).await?;
    Ok(EnqueueOutcome {
        job_id,
        reused: true,
    })
}

impl Db {
    pub async fn wake_due_workers(&self) -> Result<(), DbError> {
        let due = sqlx::query_as::<_, (JobKind, i16)>(
            "SELECT kind, max(priority) FROM jobs
             WHERE state = 'queued' AND run_after <= now() AND priority >= 0
             GROUP BY kind",
        )
        .fetch_all(&self.pool)
        .await?;
        for (kind, priority) in due {
            self.signals.wake(kind, priority);
        }
        Ok(())
    }

    pub async fn enqueue_job(&self, spec: &JobSpec) -> Result<EnqueueOutcome, DbError> {
        if let Some(job_id) = insert_job(&self.pool, spec, spec.beatmapset_id).await? {
            self.signals.enqueued(spec, false);
            return Ok(EnqueueOutcome {
                job_id,
                reused: false,
            });
        }
        let row = sqlx::query_as::<_, (i64,)>(
            "SELECT id FROM jobs WHERE dedup_key = $1 AND state IN ('queued', 'running') LIMIT 1",
        )
        .bind(&spec.dedup_key)
        .fetch_optional(&self.pool)
        .await?;
        let (job_id,) = row.ok_or_else(|| DbError::DedupConflict(spec.dedup_key.clone()))?;
        if spec.priority >= 100 {
            let mut tx = self.pool.begin().await?;
            upgrade_if_admin(&mut tx, job_id, spec).await?;
            tx.commit().await?;
        }
        self.signals.enqueued(spec, true);
        Ok(EnqueueOutcome {
            job_id,
            reused: true,
        })
    }

    /// 有界入队, 活跃任务数达 max_queued 时返回 QueueFull.
    pub async fn enqueue_job_bounded(
        &self,
        spec: &JobSpec,
        max_queued: i64,
    ) -> Result<EnqueueOutcome, DbError> {
        let mut tx = self.pool.begin().await?;
        let outcome = bounded_enqueue(&mut tx, spec, spec.beatmapset_id, max_queued).await?;
        tx.commit().await?;
        self.signals.enqueued(spec, outcome.reused);
        Ok(outcome)
    }

    pub(crate) async fn enqueue_job_bounded_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        spec: &JobSpec,
        beatmapset_id: Option<i64>,
        max_queued: i64,
    ) -> Result<EnqueueOutcome, DbError> {
        bounded_enqueue(tx, spec, beatmapset_id, max_queued).await
    }
    pub(crate) async fn enqueue_job_in_tx(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        spec: &JobSpec,
        beatmapset_id: Option<i64>,
    ) -> Result<EnqueueOutcome, DbError> {
        if let Some(job_id) = insert_job(&mut **tx, spec, beatmapset_id).await? {
            return Ok(EnqueueOutcome {
                job_id,
                reused: false,
            });
        }
        let row = sqlx::query_as::<_, (i64,)>(
            "SELECT id FROM jobs WHERE dedup_key = $1 AND state IN ('queued', 'running') LIMIT 1",
        )
        .bind(&spec.dedup_key)
        .fetch_optional(&mut **tx)
        .await?;
        let (job_id,) = row.ok_or_else(|| DbError::DedupConflict(spec.dedup_key.clone()))?;
        upgrade_if_admin(tx, job_id, spec).await?;
        Ok(EnqueueOutcome {
            job_id,
            reused: true,
        })
    }

    pub async fn claim_next_job<const N: usize>(
        &self,
        kinds: &[JobKind; N],
        worker: &str,
        lease: time::Duration,
    ) -> Result<Option<JobLease>, DbError> {
        self.claim_job(kinds, worker, lease, 0).await
    }

    /// 管理员专用: 只领 priority >= 100 的任务, 不被普通 worker 的额度等待阻塞.
    pub async fn claim_next_admin_job<const N: usize>(
        &self,
        kinds: &[JobKind; N],
        worker: &str,
        lease: time::Duration,
    ) -> Result<Option<JobLease>, DbError> {
        self.claim_job(kinds, worker, lease, 100).await
    }

    async fn claim_job<const N: usize>(
        &self,
        kinds: &[JobKind; N],
        worker: &str,
        lease: time::Duration,
        min_priority: i16,
    ) -> Result<Option<JobLease>, DbError> {
        let mut tx = self.pool.begin().await?;
        let kind_strs = kinds.map(JobKind::as_str);
        let pending = sqlx::query_scalar::<_, i64>(
            "SELECT id, pg_advisory_xact_lock($3::bigint + beatmapset_id)
             FROM (
                 SELECT id, beatmapset_id FROM jobs
                 WHERE state = 'queued' AND run_after <= now() AND kind = ANY($1)
                   AND priority >= $2
                   AND NOT EXISTS (
                       SELECT 1 FROM jobs r
                       WHERE r.beatmapset_id = jobs.beatmapset_id AND r.state = 'running')
                 ORDER BY priority DESC, run_after, id
                 FOR UPDATE SKIP LOCKED
                 LIMIT 1
             ) AS candidate",
        )
        .bind(kind_strs.as_slice())
        .bind(min_priority)
        .bind(SET_CLAIM_LOCK)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(pending) = pending else {
            tx.commit().await?;
            return Ok(None);
        };

        // 等待同谱面锁后需要新语句快照，才能看到前一个领取者刚提交的 running 状态。
        let updated = sqlx::query_as::<_, JobRow>(
            "UPDATE jobs
             SET state = 'running', lease_owner = $1, lease_expires_at = $2,
                 fencing = fencing + 1, attempts = attempts + 1, started_at = now()
             WHERE id = $3 AND state = 'queued'
               AND NOT EXISTS (
                   SELECT 1 FROM jobs r
                   WHERE r.beatmapset_id = jobs.beatmapset_id AND r.state = 'running')
             RETURNING *",
        )
        .bind(worker)
        .bind(OffsetDateTime::now_utc() + lease)
        .bind(pending)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(updated.map(|updated| JobLease {
            token: LeaseToken {
                job_id: updated.id,
                fencing: updated.fencing,
            },
            row: updated,
        }))
    }

    /// 批量将到期谱面集入队为 check_update 任务, 单条 SQL 替代逐条查询与入队.
    pub async fn enqueue_due_check_jobs(
        &self,
        cutoff: OffsetDateTime,
        limit: i64,
    ) -> Result<u64, DbError> {
        let inserted = sqlx::query(
            "WITH due AS (
                 SELECT s.id, s.official_set_id
                 FROM beatmapsets s
                 WHERE (s.update_enabled OR s.source = 'upload')
                   AND s.ready
                   AND s.disabled_at IS NULL
                   AND s.next_check_at IS NOT NULL
                   AND s.next_check_at <= $1
                   AND NOT EXISTS (
                       SELECT 1 FROM jobs j
                       WHERE j.beatmapset_id = s.id AND j.kind = 'check_update'
                         AND j.state IN ('queued', 'running'))
                 ORDER BY s.next_check_at
                 LIMIT $2
             )
             INSERT INTO jobs (kind, dedup_key, beatmapset_id, run_after, priority, metadata)
             SELECT 'check_update',
                    'check:' || due.official_set_id::text,
                    due.id,
                    now(),
                    0,
                    jsonb_build_object('official_set_id', due.official_set_id, 'admin', false)
             FROM due
             ON CONFLICT (dedup_key) WHERE state IN ('queued', 'running') DO NOTHING",
        )
        .bind(cutoff)
        .bind(limit)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if inserted > 0 {
            self.signals.wake(JobKind::CheckUpdate, 0);
        }
        Ok(inserted)
    }

    /// 读取租约: 无业务 worker, 由 router/归档读取持有, heartbeat 续约, finish 释放.
    /// state 直接 running 且 fencing=1, worker 的 queued 领取不会选中.
    pub async fn begin_read_lease(&self, ttl: time::Duration) -> Result<JobLease, DbError> {
        let row = sqlx::query_as::<_, JobRow>(
            "INSERT INTO jobs
                 (kind, dedup_key, state, priority, run_after, fencing,
                  lease_owner, lease_expires_at, started_at)
             VALUES ('read', 'read:' || txid_current()::text, 'running', 0, now(), 1,
                     'read', $1, now())
             RETURNING *",
        )
        .bind(OffsetDateTime::now_utc() + ttl)
        .fetch_one(&self.pool)
        .await?;
        Ok(JobLease {
            token: LeaseToken {
                job_id: row.id,
                fencing: row.fencing,
            },
            row,
        })
    }

    pub async fn heartbeat_job(
        &self,
        token: LeaseToken,
        lease: time::Duration,
    ) -> Result<Heartbeat, DbError> {
        let row = sqlx::query_as::<_, (bool,)>(
            "UPDATE jobs SET lease_expires_at = $1
             WHERE id = $2 AND fencing = $3 AND state = 'running' AND lease_expires_at > now()
             RETURNING cancel_requested",
        )
        .bind(OffsetDateTime::now_utc() + lease)
        .bind(token.job_id)
        .bind(token.fencing)
        .fetch_optional(&self.pool)
        .await?;

        Ok(match row {
            None => Heartbeat::Lost,
            Some((true,)) => Heartbeat::CancelRequested,
            Some((false,)) => Heartbeat::Alive,
        })
    }

    /// 无配额/冷却/有界重试的推迟执行, 不记为失败.
    pub async fn requeue_job(
        &self,
        token: LeaseToken,
        run_after: OffsetDateTime,
        error: &str,
    ) -> Result<(), DbError> {
        let done = sqlx::query(
            "UPDATE jobs
             SET state = 'queued', run_after = $1, error_summary = $2,
                 lease_owner = NULL, lease_expires_at = NULL
             WHERE id = $3 AND fencing = $4 AND state = 'running' AND lease_expires_at > now()",
        )
        .bind(run_after)
        .bind(error)
        .bind(token.job_id)
        .bind(token.fencing)
        .execute(&self.pool)
        .await?;

        if done.rows_affected() != 1 {
            return Err(DbError::LeaseLost {
                job_id: token.job_id,
            });
        }
        Ok(())
    }

    /// Deferred 等待 (无账号额度/冷却) 或优雅停机中断的推迟执行: 回退 attempts, 不耗费有界重试.
    pub async fn requeue_waiting_job(
        &self,
        token: LeaseToken,
        run_after: OffsetDateTime,
        error: &str,
    ) -> Result<(), DbError> {
        let done = sqlx::query(
            "UPDATE jobs
             SET state = 'queued', run_after = $1, error_summary = $2,
                 attempts = GREATEST(attempts - 1, 0),
                 lease_owner = NULL, lease_expires_at = NULL
             WHERE id = $3 AND fencing = $4 AND state = 'running' AND lease_expires_at > now()",
        )
        .bind(run_after)
        .bind(error)
        .bind(token.job_id)
        .bind(token.fencing)
        .execute(&self.pool)
        .await?;

        if done.rows_affected() != 1 {
            return Err(DbError::LeaseLost {
                job_id: token.job_id,
            });
        }
        Ok(())
    }

    pub async fn finish_job(&self, token: LeaseToken, finish: JobFinish) -> Result<(), DbError> {
        let (state, error_summary) = match &finish {
            JobFinish::Succeeded { summary } => (JobState::Succeeded, summary.as_deref()),
            JobFinish::Failed { error } => (JobState::Failed, Some(error.as_str())),
            JobFinish::Cancelled => (JobState::Cancelled, None),
        };

        let mut tx = self.pool.begin().await?;
        // Cancelled 只按 fencing 结算, 否则被取消的任务永远无法结束
        let done = if state == JobState::Cancelled {
            sqlx::query(
                "UPDATE jobs
                 SET state = $1, error_summary = $2, finished_at = now(),
                     lease_owner = NULL, lease_expires_at = NULL
                 WHERE id = $3 AND fencing = $4 AND state = 'running'",
            )
            .bind(state)
            .bind(error_summary)
            .bind(token.job_id)
            .bind(token.fencing)
            .execute(&mut *tx)
            .await?
        } else {
            sqlx::query(
                "UPDATE jobs
                 SET state = $1, error_summary = $2, finished_at = now(),
                     lease_owner = NULL, lease_expires_at = NULL
                 WHERE id = $3 AND fencing = $4 AND state = 'running'
                   AND lease_expires_at > now() AND NOT cancel_requested",
            )
            .bind(state)
            .bind(error_summary)
            .bind(token.job_id)
            .bind(token.fencing)
            .execute(&mut *tx)
            .await?
        };

        if done.rows_affected() != 1 {
            tx.rollback().await?;
            return Err(DbError::LeaseLost {
                job_id: token.job_id,
            });
        }
        sqlx::query("DELETE FROM job_blob_refs WHERE job_id = $1")
            .bind(token.job_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// 清理报告持久化到 jobs.metadata.cleanup_report, 不新增列.
    /// 与 finish_job 相同的 fencing/租约/取消前置条件, 不符即 LeaseLost, 不写入.
    pub async fn record_cleanup_report(
        &self,
        token: LeaseToken,
        report: &serde_json::Value,
    ) -> Result<(), DbError> {
        let done = sqlx::query(
            "UPDATE jobs
             SET metadata = jsonb_set(metadata, '{cleanup_report}', $1, true)
             WHERE id = $2 AND fencing = $3 AND state = 'running'
               AND lease_expires_at > now() AND NOT cancel_requested",
        )
        .bind(report)
        .bind(token.job_id)
        .bind(token.fencing)
        .execute(&self.pool)
        .await?;
        if done.rows_affected() != 1 {
            return Err(DbError::LeaseLost {
                job_id: token.job_id,
            });
        }
        Ok(())
    }

    /// 重领过期租约, 清理过期临时引用; 启动与定时任务都调用.
    /// 过期读取租约直接取消并清引用, 不重排队 (无业务 worker 执行).
    pub async fn expire_jobs(&self) -> Result<Expired, DbError> {
        let mut tx = self.pool.begin().await?;
        let expired_reads: Vec<(i64,)> = sqlx::query_as::<_, (i64,)>(
            "UPDATE jobs
             SET state = 'cancelled', finished_at = now(),
                 lease_owner = NULL, lease_expires_at = NULL
             WHERE state = 'running' AND kind = 'read' AND lease_expires_at < now()
             RETURNING id",
        )
        .fetch_all(&mut *tx)
        .await?;
        let read_ids: Vec<i64> = expired_reads.into_iter().map(|(id,)| id).collect();
        let cancelled_reads = read_ids.len() as u64;
        if !read_ids.is_empty() {
            sqlx::query("DELETE FROM job_blob_refs WHERE job_id = ANY($1)")
                .bind(&read_ids)
                .execute(&mut *tx)
                .await?;
        }
        let requeued_jobs = sqlx::query(
            "UPDATE jobs
             SET state = 'queued', lease_owner = NULL, lease_expires_at = NULL, run_after = now()
             WHERE state = 'running' AND lease_expires_at < now()",
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        let requeued_queries = sqlx::query(
            "UPDATE api_queries
             SET state = 'queued', started_at = NULL, lease_expires_at = NULL, run_after = now()
             WHERE state = 'running' AND lease_expires_at < now()",
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        let dropped_refs = sqlx::query("DELETE FROM job_blob_refs WHERE expires_at < now()")
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        Ok(Expired {
            requeued_jobs,
            requeued_queries,
            cancelled_reads,
            dropped_refs,
        })
    }

    /// 崩溃后不确定是否发出的预占保守计为 unknown, 保留到窗口过期.
    pub async fn settle_startup_reservations(&self) -> Result<(), DbError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("UPDATE api_request_events SET state = 'unknown' WHERE state = 'reserved'")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE account_download_events SET state = 'unknown' WHERE state = 'reserved'",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// 返回是否找到任务; running 任务只标记取消, 由执行者在心跳/发布前重查.
    pub async fn cancel_job(&self, job_id: i64) -> Result<bool, DbError> {
        let affected = sqlx::query(
            "UPDATE jobs
             SET state = CASE WHEN state = 'queued' THEN 'cancelled' ELSE state END,
                 finished_at = CASE WHEN state = 'queued' THEN now() ELSE finished_at END,
                 cancel_requested = CASE WHEN state = 'running' THEN true ELSE cancel_requested END
             WHERE id = $1 AND state IN ('queued', 'running')",
        )
        .bind(job_id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(affected == 1)
    }

    pub async fn cancel_jobs_for_set(&self, set_id: i64) -> Result<u64, DbError> {
        let cancelled = sqlx::query_scalar::<_, i64>(
            "WITH updated AS (
                 UPDATE jobs
                 SET state = CASE WHEN state = 'queued' THEN 'cancelled' ELSE state END,
                     finished_at = CASE WHEN state = 'queued' THEN now() ELSE finished_at END,
                     cancel_requested = CASE WHEN state = 'running' THEN true ELSE cancel_requested END
                 WHERE beatmapset_id = $1 AND state IN ('queued', 'running')
                 RETURNING state
             )
             SELECT count(*) FROM updated WHERE state = 'cancelled'",
        )
        .bind(set_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(cancelled as u64)
    }

    pub async fn job(&self, job_id: i64) -> Result<Option<JobRow>, DbError> {
        let row = sqlx::query_as::<_, JobRow>("SELECT * FROM jobs WHERE id = $1")
            .bind(job_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row)
    }

    /// 公开任务状态用: 只返回准备/解析类的活跃任务, 同去重键取最新行.
    pub async fn active_public_job(&self, dedup_key: &str) -> Result<Option<JobRow>, DbError> {
        let row = sqlx::query_as::<_, JobRow>(
            "SELECT * FROM jobs
             WHERE dedup_key = $1 AND state IN ('queued', 'running')
               AND kind IN ('prepare_set', 'resolve_beatmap')
             ORDER BY id DESC
             LIMIT 1",
        )
        .bind(dedup_key)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// 负缓存命中或活跃去重时返回已有查询行, 不新建.
    pub async fn enqueue_api_query(&self, spec: &ApiQuerySpec) -> Result<EnqueueOutcome, DbError> {
        let cached = sqlx::query_as::<_, (i64,)>(
            "SELECT id FROM api_queries
             WHERE dedup_key = $1
               AND ((state IN ('queued', 'running')) OR (state = 'done' AND known_missing_until > now()))
             ORDER BY id DESC
             LIMIT 1",
        )
        .bind(&spec.dedup_key)
        .fetch_optional(&self.pool)
        .await?;
        if let Some((id,)) = cached {
            return Ok(EnqueueOutcome {
                job_id: id,
                reused: true,
            });
        }

        let mut tx = self.pool.begin().await?;
        // 管理员任务的 set_lookup 按 100 入队优先执行; 锁 owner 后按最新 priority/attempts
        // 决定本次查询是否首次豁免, 避免管理员提级落在 worker 读取任务之后.
        let mut priority = spec.priority;
        let mut metadata = Cow::Borrowed(&spec.metadata);
        if spec.kind == ApiQueryKind::SetLookup
            && let Some(job_id) = spec.job_id
        {
            if metadata.get("admin_quota_exempt").is_some()
                && let Some(obj) = metadata.to_mut().as_object_mut()
            {
                obj.remove("admin_quota_exempt");
            }
            let in_memory_used = metadata
                .get("admin_quota_exempt_used")
                .and_then(|value| value.as_bool())
                == Some(true);
            let exemption_used = in_memory_used
                || sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS (
                         SELECT 1 FROM api_queries
                         WHERE dedup_key = $1 AND metadata ? 'admin_quota_exempt_used'
                     )",
                )
                .bind(&spec.dedup_key)
                .fetch_one(&mut *tx)
                .await?;
            let owner = sqlx::query_as::<_, (i16, i32, JobKind)>(
                "SELECT priority, attempts, kind FROM jobs WHERE id = $1 FOR SHARE",
            )
            .bind(job_id)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some((owner_priority, attempts, kind)) = owner {
                let exempt = !exemption_used
                    && owner_priority >= 100
                    && attempts <= 1
                    && kind == JobKind::CheckUpdate;
                if owner_priority >= 100 {
                    priority = 100;
                }
                if ((exemption_used && !in_memory_used) || exempt)
                    && let Some(obj) = metadata.to_mut().as_object_mut()
                {
                    if exemption_used {
                        obj.insert(
                            "admin_quota_exempt_used".to_string(),
                            serde_json::Value::Bool(true),
                        );
                    }
                    if exempt {
                        obj.insert(
                            "admin_quota_exempt".to_string(),
                            serde_json::Value::Bool(true),
                        );
                    }
                }
            }
        }

        let inserted = sqlx::query_as::<_, (i64,)>(
            "INSERT INTO api_queries (kind, dedup_key, job_id, set_id, beatmap_id, priority, metadata)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (dedup_key) WHERE state IN ('queued', 'running') DO NOTHING
             RETURNING id",
        )
        .bind(spec.kind)
        .bind(&spec.dedup_key)
        .bind(spec.job_id)
        .bind(spec.set_id)
        .bind(spec.beatmap_id)
        .bind(priority)
        .bind(&*metadata)
        .fetch_optional(&mut *tx)
        .await?;

        if let Some((id,)) = inserted {
            tx.commit().await?;
            return Ok(EnqueueOutcome {
                job_id: id,
                reused: false,
            });
        }
        let row = sqlx::query_as::<_, (i64,)>(
            "SELECT id FROM api_queries WHERE dedup_key = $1 AND state IN ('queued', 'running') LIMIT 1",
        )
        .bind(&spec.dedup_key)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        let (id,) = row.ok_or_else(|| DbError::DedupConflict(spec.dedup_key.clone()))?;
        Ok(EnqueueOutcome {
            job_id: id,
            reused: true,
        })
    }

    pub async fn get_api_query(&self, query_id: i64) -> Result<Option<ApiQueryRow>, DbError> {
        let row = sqlx::query_as::<_, ApiQueryRow>("SELECT * FROM api_queries WHERE id = $1")
            .bind(query_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row)
    }

    /// 最新一行, 含 done 与负缓存行.
    pub async fn find_api_query(&self, dedup_key: &str) -> Result<Option<ApiQueryRow>, DbError> {
        let row = sqlx::query_as::<_, ApiQueryRow>(
            "SELECT * FROM api_queries WHERE dedup_key = $1 ORDER BY id DESC LIMIT 1",
        )
        .bind(dedup_key)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    pub async fn queued_job_count(&self) -> Result<i64, DbError> {
        let (count,) =
            sqlx::query_as::<_, (i64,)>("SELECT count(*) FROM jobs WHERE state = 'queued'")
                .fetch_one(&self.pool)
                .await?;
        Ok(count)
    }

    /// 单语句原子领取, 带租约, 过期由 expire_jobs 回收.
    /// 所属任务已 cancelled/failed 的未发查询先取消, 领取时也排除.
    pub async fn claim_next_api_query(
        &self,
        lease: time::Duration,
    ) -> Result<Option<ApiQueryRow>, DbError> {
        sqlx::query(
            "UPDATE api_queries
             SET state = 'cancelled', finished_at = now()
             WHERE state = 'queued' AND job_id IS NOT NULL
               AND EXISTS (SELECT 1 FROM jobs j
                           WHERE j.id = api_queries.job_id AND j.state IN ('cancelled', 'failed'))",
        )
        .execute(&self.pool)
        .await?;

        let row = sqlx::query_as::<_, ApiQueryRow>(
            "UPDATE api_queries
             SET state = 'running', started_at = now(), lease_expires_at = $1,
                 fencing = fencing + 1
             WHERE id = (
                 SELECT id FROM api_queries
                 WHERE state = 'queued' AND run_after <= now()
                   AND (job_id IS NULL OR NOT EXISTS (
                       SELECT 1 FROM jobs j
                       WHERE j.id = api_queries.job_id AND j.state IN ('cancelled', 'failed')))
                 ORDER BY priority DESC, run_after, id
                 FOR UPDATE SKIP LOCKED
                 LIMIT 1
             )
             RETURNING *",
        )
        .bind(OffsetDateTime::now_utc() + lease)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// 批量领取可拼批的 set_lookup 查询, 严格保证返回行 beatmap_ids 总数 <= max_ids.
    pub async fn claim_batchable_api_queries(
        &self,
        lease: time::Duration,
        max_ids: i32,
    ) -> Result<Vec<ApiQueryRow>, DbError> {
        if max_ids <= 0 {
            return Ok(Vec::new());
        }
        let rows = sqlx::query_as::<_, ApiQueryRow>(
            "WITH locked AS (
                 SELECT id, jsonb_array_length(metadata->'beatmap_ids') AS cnt,
                        priority, run_after
                 FROM api_queries
                 WHERE state = 'queued' AND run_after <= now()
                   AND kind = 'set_lookup'
                   AND jsonb_typeof(metadata->'beatmap_ids') = 'array'
                   AND jsonb_array_length(metadata->'beatmap_ids') BETWEEN 1 AND $2
                   AND (job_id IS NULL OR NOT EXISTS (
                       SELECT 1 FROM jobs j
                       WHERE j.id = api_queries.job_id AND j.state IN ('cancelled', 'failed')))
                 ORDER BY priority DESC, run_after, id
                 FOR UPDATE SKIP LOCKED
                 LIMIT $2
             ),
             picked AS (
                 SELECT id, SUM(cnt) OVER (ORDER BY priority DESC, run_after, id) AS total
                 FROM locked
             )
             UPDATE api_queries
             SET state = 'running', started_at = now(), lease_expires_at = $1,
                 fencing = fencing + 1
             WHERE id IN (SELECT id FROM picked WHERE total <= $2)
             RETURNING *",
        )
        .bind(OffsetDateTime::now_utc() + lease)
        .bind(max_ids)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn finish_api_queries_batch(
        &self,
        ids: &[i64],
        fencings: &[i64],
        states: &[&str],
        summaries: &[Option<String>],
    ) -> Result<(), DbError> {
        if ids.is_empty() {
            return Ok(());
        }
        sqlx::query(
            "UPDATE api_queries AS q
             SET state = v.state,
                 result_summary = v.summary,
                 known_missing_until = NULL,
                 finished_at = now(),
                 lease_expires_at = NULL
             FROM UNNEST($1::bigint[], $2::bigint[], $3::text[], $4::text[])
                 AS v(id, fencing, state, summary)
             WHERE q.id = v.id AND q.fencing = v.fencing AND q.state = 'running'",
        )
        .bind(ids)
        .bind(fencings)
        .bind(states)
        .bind(summaries)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn retry_as_set_lookup(&self, id: i64, fencing: i64) -> Result<(), DbError> {
        sqlx::query(
            "UPDATE api_queries
             SET state = 'queued', run_after = now(), metadata = metadata - 'beatmap_ids',
                 started_at = NULL, lease_expires_at = NULL
             WHERE id = $1 AND fencing = $2 AND state = 'running'",
        )
        .bind(id)
        .bind(fencing)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// quota 满/冷却等推迟, 不记为失败; fencing 不符说明已被重新领取.
    pub async fn requeue_api_query(
        &self,
        query_id: i64,
        fencing: i64,
        run_after: OffsetDateTime,
        error: &str,
    ) -> Result<(), DbError> {
        let done = sqlx::query(
            "UPDATE api_queries
             SET state = 'queued', run_after = $1, result_summary = $2,
                 started_at = NULL, lease_expires_at = NULL
             WHERE id = $3 AND fencing = $4 AND state = 'running'",
        )
        .bind(run_after)
        .bind(error)
        .bind(query_id)
        .bind(fencing)
        .execute(&self.pool)
        .await?;

        if done.rows_affected() != 1 {
            return Err(DbError::QueryFenceLost(query_id));
        }
        Ok(())
    }

    /// summary 存 JSON 字符串, 由调用方解析; fencing 不符说明已被重新领取.
    pub async fn finish_api_query(
        &self,
        query_id: i64,
        fencing: i64,
        finish: ApiQueryFinish,
    ) -> Result<(), DbError> {
        let (state, summary, missing_until) = match &finish {
            ApiQueryFinish::Done { summary } => (ApiQueryState::Done, summary.as_deref(), None),
            ApiQueryFinish::Failed { error } => (ApiQueryState::Failed, Some(error.as_str()), None),
            ApiQueryFinish::Missing { until } => {
                (ApiQueryState::Done, Some("missing"), Some(*until))
            }
        };
        let done = sqlx::query(
            "UPDATE api_queries
             SET state = $1, result_summary = $2, known_missing_until = $3,
                 finished_at = now(), lease_expires_at = NULL
             WHERE id = $4 AND fencing = $5 AND state = 'running'",
        )
        .bind(state)
        .bind(summary)
        .bind(missing_until)
        .bind(query_id)
        .bind(fencing)
        .execute(&self.pool)
        .await?;
        if done.rows_affected() != 1 {
            return Err(DbError::QueryFenceLost(query_id));
        }
        Ok(())
    }

    /// 滑动窗口原子预占; admin 跳过上限但仍写入事件, 并消费首次豁免标记.
    pub async fn reserve_api_slot(
        &self,
        quota: QuotaWindow,
        query_id: Option<i64>,
        source: ApiSource,
    ) -> Result<ApiSlot, DbError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(API_QUOTA_LOCK)
            .execute(&mut *tx)
            .await?;

        // 冷却与额度同事务判定, 防止其它 worker 在冷却生效后发出请求
        let cooling = sqlx::query_as::<_, (OffsetDateTime,)>(
            "SELECT until FROM service_cooldowns WHERE scope = 'api' AND until > now()",
        )
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((until,)) = cooling {
            let retry_after = (until - OffsetDateTime::now_utc())
                .try_into()
                .unwrap_or_default();
            tx.commit().await?;
            return Ok(ApiSlot::WindowFull { retry_after });
        }

        if source != ApiSource::Admin {
            let cutoff = OffsetDateTime::now_utc() - quota.window;
            let (used, oldest) = sqlx::query_as::<_, (i64, Option<OffsetDateTime>)>(
                "SELECT count(*), min(reserved_at) FROM api_request_events
                 WHERE reserved_at > $1 AND state <> 'not_sent'",
            )
            .bind(cutoff)
            .fetch_one(&mut *tx)
            .await?;

            if used >= quota.limit {
                let free_at = oldest
                    .map(|at| at + quota.window)
                    .unwrap_or_else(OffsetDateTime::now_utc);
                let retry_after = (free_at - OffsetDateTime::now_utc())
                    .try_into()
                    .unwrap_or_default();
                tx.commit().await?;
                return Ok(ApiSlot::WindowFull { retry_after });
            }
        }

        // 豁免在真正预占发送名额时消费; 同一查询因未知结果或停机重排时不再重复豁免.
        if source == ApiSource::Admin
            && let Some(query_id) = query_id
        {
            sqlx::query(
                "UPDATE api_queries
                 SET metadata = (metadata - 'admin_quota_exempt')
                                || jsonb_build_object('admin_quota_exempt_used', true)
                 WHERE id = $1",
            )
            .bind(query_id)
            .execute(&mut *tx)
            .await?;
        }

        let (event_id,) = sqlx::query_as::<_, (i64,)>(
            "INSERT INTO api_request_events (query_id, source, state)
             VALUES ($1, $2, 'reserved')
             RETURNING id",
        )
        .bind(query_id)
        .bind(source)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(ApiSlot::Granted { event_id })
    }

    pub async fn record_api_event(
        &self,
        event_id: i64,
        state: ApiEventState,
    ) -> Result<(), DbError> {
        sqlx::query(
            "UPDATE api_request_events
             SET state = $1, finished_at = now()
             WHERE id = $2 AND state = 'reserved'",
        )
        .bind(state)
        .bind(event_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn api_request_events_since(
        &self,
        since: OffsetDateTime,
    ) -> Result<Vec<ApiRequestEventRow>, DbError> {
        let rows = sqlx::query_as::<_, ApiRequestEventRow>(
            "SELECT * FROM api_request_events WHERE reserved_at > $1 ORDER BY reserved_at",
        )
        .bind(since)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }
}

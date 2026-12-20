use time::OffsetDateTime;

use crate::http_client::OsuCookie;

use super::model::*;
use super::{Db, DbError, assert_lease};

const DOWNLOAD_QUOTA_LOCK: i64 = 771_003;
const DOWNLOAD_WINDOW_HOURS: i64 = 24;

fn serialize_session(session: anyhow::Result<OsuCookie>) -> Result<Vec<u8>, DbError> {
    session
        .and_then(|cookie| cookie.to_bytea())
        .map_err(|error| DbError::Sqlx(sqlx::Error::InvalidArgument(error.to_string())))
}

async fn wake_waiting_downloads(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE jobs SET run_after = now()
         WHERE state = 'queued' AND error_summary = 'waiting for capacity'
           AND run_after > now()",
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

impl Db {
    /// 加权公平轮换 + 24 小时滑动额度原子预占.
    /// 按窗口占用比例升序选账号, 同比例再按最近选择时间, 高额度账号获得更多请求且低额度账号不会饥饿.
    /// 全忙或耗尽返回 None 由调用方排队. ip 冷却到期且存在退避记录时仅放行本次探测 (is_probe),
    /// until 延至 probe_lease 其后请求继续等待.
    pub async fn acquire_download_slot(
        &self,
        beatmapset_id: i64,
        job: LeaseToken,
        window: time::Duration,
        probe_lease: time::Duration,
    ) -> Result<Option<AccountSlot>, DbError> {
        let mut tx = self.pool.begin().await?;
        assert_lease(&mut *tx, job).await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(DOWNLOAD_QUOTA_LOCK)
            .execute(&mut *tx)
            .await?;
        let now = OffsetDateTime::now_utc();
        let cutoff = now - window;

        // 冷却行加锁, 与 note_download_limit 的 upsert 串行化; 行不存在时由 advisory lock 兜底
        let cooldown = sqlx::query_as::<_, (OffsetDateTime, i32)>(
            "SELECT until, backoff_level FROM service_cooldowns WHERE scope = 'ip' FOR UPDATE",
        )
        .fetch_optional(&mut *tx)
        .await?;
        let mut is_probe = false;
        if let Some((until, level)) = cooldown {
            if until > now {
                tx.commit().await?;
                return Ok(None);
            }
            if level > 0 {
                sqlx::query(
                    "UPDATE service_cooldowns SET until = $1, updated_at = now()
                     WHERE scope = 'ip'",
                )
                .bind(now + probe_lease)
                .execute(&mut *tx)
                .await?;
                is_probe = true;
            }
        }

        // 只锁定选中的一个候选, 避免并发事务同时锁住多个可用账号
        let account = sqlx::query_as::<_, AccountRow>(
            "SELECT a.* FROM download_accounts a
             CROSS JOIN LATERAL (
                 SELECT count(*) AS used FROM account_download_events e
                 WHERE e.account_id = a.id AND e.reserved_at > $1 AND e.state <> 'not_sent'
             ) usage
             WHERE a.enabled AND a.osu_session IS NOT NULL
               AND octet_length(a.osu_session) > 0
               AND (a.cooldown_until IS NULL OR a.cooldown_until <= now())
               AND usage.used < a.daily_limit
             ORDER BY usage.used::double precision / a.daily_limit::double precision,
                      a.last_selected_at ASC NULLS FIRST, a.id
             LIMIT 1
             FOR UPDATE OF a SKIP LOCKED",
        )
        .bind(cutoff)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(account) = account else {
            // 撤销 is_probe 先行延后的冷却, 避免空等 probe_lease
            tx.rollback().await?;
            return Ok(None);
        };

        let (used,) = sqlx::query_as::<_, (i64,)>(
            "SELECT count(*) FROM account_download_events
             WHERE account_id = $1 AND reserved_at > $2 AND state <> 'not_sent'",
        )
        .bind(account.id)
        .bind(cutoff)
        .fetch_one(&mut *tx)
        .await?;
        if used >= i64::from(account.daily_limit) {
            tx.rollback().await?;
            return Ok(None);
        }

        let Some(session) = account
            .osu_session
            .clone()
            .filter(|session| !session.is_empty())
        else {
            tx.rollback().await?;
            return Err(DbError::AccountNotFound(account.id));
        };

        let (event_id,) = sqlx::query_as::<_, (i64,)>(
            "INSERT INTO account_download_events (account_id, beatmapset_id, job_id, state, probe)
             VALUES ($1, $2, $3, 'reserved', $4)
             RETURNING id",
        )
        .bind(account.id)
        .bind(beatmapset_id)
        .bind(job.job_id)
        .bind(is_probe)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query("UPDATE download_accounts SET last_selected_at = now() WHERE id = $1")
            .bind(account.id)
            .execute(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(Some(AccountSlot {
            event_id,
            account_id: account.id,
            name: account.name,
            session_rev: account.session_rev,
            session,
            is_probe,
        }))
    }

    /// 无额度或冷却时计算最早可能恢复下载的时间.
    /// 账号恢复取额度滑出窗口与账号冷却的较晚者; 存在 ip 冷却时再与 ip 冷却取较晚者.
    /// None 表示没有 enabled 且有 session 的账号, 只能等管理员处理.
    pub async fn next_download_at(&self) -> Result<Option<OffsetDateTime>, DbError> {
        let now = OffsetDateTime::now_utc();
        let window = time::Duration::hours(DOWNLOAD_WINDOW_HOURS);
        let cutoff = now - window;

        let accounts = sqlx::query_as::<_, (Option<OffsetDateTime>, Option<OffsetDateTime>)>(
            "SELECT a.cooldown_until,
                    CASE WHEN usage.used < a.daily_limit THEN NULL
                         ELSE (SELECT e.reserved_at FROM account_download_events e
                               WHERE e.account_id = a.id AND e.reserved_at > $1
                                 AND e.state <> 'not_sent'
                               ORDER BY e.reserved_at
                               LIMIT 1 OFFSET (usage.used - a.daily_limit))
                    END
             FROM download_accounts a
             CROSS JOIN LATERAL (
                 SELECT count(*) AS used FROM account_download_events e
                 WHERE e.account_id = a.id AND e.reserved_at > $1 AND e.state <> 'not_sent'
             ) usage
             WHERE a.enabled AND a.osu_session IS NOT NULL
               AND octet_length(a.osu_session) > 0",
        )
        .bind(cutoff)
        .fetch_all(&self.pool)
        .await?;

        let mut next = None;
        for (cooldown_until, overflowing_at) in accounts {
            let mut ready = cooldown_until.unwrap_or(now).max(now);
            if let Some(reserved_at) = overflowing_at {
                ready = ready.max(reserved_at + window);
            }
            next = Some(next.map_or(ready, |current: OffsetDateTime| current.min(ready)));
        }
        let Some(mut next) = next else {
            return Ok(None);
        };
        if let Some(until) = self.service_cooldown_until("ip").await? {
            next = next.max(until);
        }
        Ok(Some(next))
    }

    /// not_sent 释放额度, unknown 保守计数.
    pub async fn finish_download_event(
        &self,
        event_id: i64,
        state: DownloadState,
        bytes: Option<i64>,
    ) -> Result<(), DbError> {
        sqlx::query(
            "UPDATE account_download_events
             SET state = $1, bytes = $2, finished_at = now()
             WHERE id = $3",
        )
        .bind(state)
        .bind(bytes)
        .bind(event_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 探测成功清 ip 退避: 仅当该预占为 probe 且其后无新的冷却更新时 CAS 清除,
    /// 避免误清并发新 429/503 刚设置的冷却. 返回是否实际清除.
    pub async fn complete_download_probe(&self, event_id: i64) -> Result<bool, DbError> {
        let mut tx = self.pool.begin().await?;
        let done = sqlx::query(
            "UPDATE service_cooldowns
             SET backoff_level = 0, until = now(),
                 reason = 'probe succeeded', updated_at = now()
             WHERE scope = 'ip'
               AND EXISTS (SELECT 1 FROM account_download_events e
                           WHERE e.id = $1 AND e.probe
                             AND service_cooldowns.updated_at <= e.reserved_at)",
        )
        .bind(event_id)
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 1 {
            wake_waiting_downloads(&mut tx).await?;
        }
        tx.commit().await?;
        Ok(done.rows_affected() == 1)
    }

    pub async fn account_download_events_since(
        &self,
        account_id: i64,
        since: OffsetDateTime,
    ) -> Result<Vec<AccountDownloadEventRow>, DbError> {
        let rows = sqlx::query_as::<_, AccountDownloadEventRow>(
            "SELECT * FROM account_download_events
             WHERE account_id = $1 AND reserved_at > $2
             ORDER BY reserved_at",
        )
        .bind(account_id)
        .bind(since)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// 入参为原始 session 值, 校验后统一存为 OsuCookie bytea.
    pub async fn create_account(
        &self,
        name: &str,
        session: &[u8],
        daily_limit: i32,
    ) -> Result<AccountRow, DbError> {
        let session = serialize_session(OsuCookie::from_session(session))?;
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query_as::<_, AccountRow>(
            "INSERT INTO download_accounts (name, osu_session, daily_limit, session_updated_at)
             VALUES ($1, $2, $3, now())
             RETURNING *",
        )
        .bind(name)
        .bind(&session)
        .bind(daily_limit)
        .fetch_one(&mut *tx)
        .await?;
        wake_waiting_downloads(&mut tx).await?;
        tx.commit().await?;
        Ok(row)
    }

    pub async fn list_accounts(&self) -> Result<Vec<AccountRow>, DbError> {
        let rows = sqlx::query_as::<_, AccountRow>("SELECT * FROM download_accounts ORDER BY id")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows)
    }

    pub async fn get_account(&self, account_id: i64) -> Result<Option<AccountRow>, DbError> {
        let row = sqlx::query_as::<_, AccountRow>("SELECT * FROM download_accounts WHERE id = $1")
            .bind(account_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row)
    }

    /// 管理员更新 session, 入参为原始值, 校验后统一存为 OsuCookie bytea.
    /// 无条件递增序号, 使在途响应回写 CAS 失效.
    pub async fn set_account_session(
        &self,
        account_id: i64,
        session: &[u8],
    ) -> Result<i64, DbError> {
        let session = serialize_session(OsuCookie::from_session(session))?;
        let row = sqlx::query_as::<_, (i64,)>(
            "UPDATE download_accounts
             SET osu_session = $2, session_rev = session_rev + 1, session_updated_at = now(),
                 last_error = NULL, updated_at = now()
             WHERE id = $1
             RETURNING session_rev",
        )
        .bind(account_id)
        .bind(&session)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(DbError::AccountNotFound(account_id))?;
        Ok(row.0)
    }

    /// 下载响应 Cookie 刷新的 CAS 回写; 旧序号返回 false, 不覆盖管理员新 session.
    /// 入参可为已编码 OsuCookie 或旧明文, 统一校验后存为编码值.
    pub async fn refresh_session_from_response(
        &self,
        account_id: i64,
        expected_rev: i64,
        session: &[u8],
    ) -> Result<bool, DbError> {
        let session = serialize_session(OsuCookie::from_stored(session))?;
        let done = sqlx::query(
            "UPDATE download_accounts
             SET osu_session = $3, session_rev = session_rev + 1, session_updated_at = now(),
                 updated_at = now()
             WHERE id = $1 AND session_rev = $2",
        )
        .bind(account_id)
        .bind(expected_rev)
        .bind(&session)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// 失效凭据 (401/登录页) 的 CAS 停用: 序号已变说明管理员换了新 session, 不停用.
    pub async fn invalidate_account_session(
        &self,
        account_id: i64,
        expected_rev: i64,
    ) -> Result<bool, DbError> {
        let done = sqlx::query(
            "UPDATE download_accounts
             SET enabled = false, updated_at = now()
             WHERE id = $1 AND session_rev = $2",
        )
        .bind(account_id)
        .bind(expected_rev)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// 更新限额或启用状态; 遗留的远期排队任务在账号可用后立即唤醒.
    pub async fn update_account(
        &self,
        account_id: i64,
        daily_limit: Option<i32>,
        enabled: Option<bool>,
    ) -> Result<AccountRow, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query_as::<_, AccountRow>(
            "UPDATE download_accounts
             SET daily_limit = COALESCE($2, daily_limit),
                 enabled = COALESCE($3, enabled),
                 updated_at = now()
             WHERE id = $1
             RETURNING *",
        )
        .bind(account_id)
        .bind(daily_limit)
        .bind(enabled)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(DbError::AccountNotFound(account_id))?;
        if row.enabled {
            wake_waiting_downloads(&mut tx).await?;
        }
        tx.commit().await?;
        Ok(row)
    }

    pub async fn set_account_cooldown(
        &self,
        account_id: i64,
        until: Option<OffsetDateTime>,
        error: &str,
    ) -> Result<(), DbError> {
        let done = sqlx::query(
            "UPDATE download_accounts
             SET cooldown_until = $2, last_error = $3, updated_at = now()
             WHERE id = $1",
        )
        .bind(account_id)
        .bind(until)
        .bind(error)
        .execute(&self.pool)
        .await?;
        if done.rows_affected() != 1 {
            return Err(DbError::AccountNotFound(account_id));
        }
        Ok(())
    }

    /// 停用并清除凭据, 保留额度事件与审计身份.
    pub async fn delete_account(&self, account_id: i64) -> Result<(), DbError> {
        let done = sqlx::query(
            "UPDATE download_accounts
             SET enabled = false, osu_session = NULL, session_rev = session_rev + 1,
                 session_updated_at = now(), updated_at = now()
             WHERE id = $1",
        )
        .bind(account_id)
        .execute(&self.pool)
        .await?;
        if done.rows_affected() != 1 {
            return Err(DbError::AccountNotFound(account_id));
        }
        Ok(())
    }

    /// 记录一次限流事件并决定是否升级共享冷却.
    /// 探测失败或窗口内不同账号 >= 2 时按指数退避暂停全体下载;
    /// until 综合当前退避与上游 Retry-After 取更长值, 恢复后由 complete_download_probe 重置.
    pub async fn note_download_limit(
        &self,
        event_id: i64,
        window: time::Duration,
        base_cooldown: std::time::Duration,
        retry_after: Option<OffsetDateTime>,
    ) -> Result<(), DbError> {
        const SERVICE_SCOPE: &str = "ip";
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(DOWNLOAD_QUOTA_LOCK)
            .execute(&mut *tx)
            .await?;

        let (account_id, probe) = sqlx::query_as::<_, (i64, bool)>(
            "SELECT account_id, probe FROM account_download_events WHERE id = $1",
        )
        .bind(event_id)
        .fetch_one(&mut *tx)
        .await?;

        sqlx::query("INSERT INTO account_rate_events (account_id) VALUES ($1)")
            .bind(account_id)
            .execute(&mut *tx)
            .await?;
        // 判定窗口最长 24h, 之外的事件无用
        sqlx::query("DELETE FROM account_rate_events WHERE at < now() - interval '1 day'")
            .execute(&mut *tx)
            .await?;

        let cutoff = OffsetDateTime::now_utc() - window;
        let (accounts, latest_cooldown) = sqlx::query_as::<_, (i64, Option<OffsetDateTime>)>(
            "SELECT count(DISTINCT e.account_id), max(a.cooldown_until)
             FROM account_rate_events e JOIN download_accounts a ON a.id = e.account_id
             WHERE e.at > $1",
        )
        .bind(cutoff)
        .fetch_one(&mut *tx)
        .await?;

        if probe || accounts >= 2 {
            let level = sqlx::query_scalar::<_, i32>(
                "SELECT coalesce(max(backoff_level), 0) FROM service_cooldowns WHERE scope = $1",
            )
            .bind(SERVICE_SCOPE)
            .fetch_one(&mut *tx)
            .await?
            .saturating_add(1)
            .min(16);
            let delay = base_cooldown.saturating_mul(1u32 << level);
            let backoff_until = OffsetDateTime::now_utc()
                + time::Duration::try_from(delay).unwrap_or_else(|_| time::Duration::hours(24));
            let until = retry_after
                .max(latest_cooldown)
                .map_or(backoff_until, |time| time.max(backoff_until));
            let reason = if probe {
                "download probe failed"
            } else {
                "multiple accounts rate limited"
            };
            sqlx::query(
                "INSERT INTO service_cooldowns (scope, until, backoff_level, reason, updated_at)
                 VALUES ($1, $2, $3, $4, now())
                 ON CONFLICT (scope) DO UPDATE
                 SET until = GREATEST(service_cooldowns.until, EXCLUDED.until),
                     backoff_level = GREATEST(service_cooldowns.backoff_level, EXCLUDED.backoff_level),
                     reason = EXCLUDED.reason,
                     updated_at = now()",
            )
            .bind(SERVICE_SCOPE)
            .bind(until)
            .bind(level)
            .bind(reason)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// IP/共享出口冷却, 取更长的 until 与更大退避.
    pub async fn upsert_service_cooldown(
        &self,
        scope: &str,
        until: OffsetDateTime,
        backoff_level: i32,
        reason: &str,
    ) -> Result<(), DbError> {
        sqlx::query(
            "INSERT INTO service_cooldowns (scope, until, backoff_level, reason, updated_at)
             VALUES ($1, $2, $3, $4, now())
             ON CONFLICT (scope) DO UPDATE
             SET until = GREATEST(service_cooldowns.until, EXCLUDED.until),
                 backoff_level = GREATEST(service_cooldowns.backoff_level, EXCLUDED.backoff_level),
                 reason = EXCLUDED.reason,
                 updated_at = now()",
        )
        .bind(scope)
        .bind(until)
        .bind(backoff_level)
        .bind(reason)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn service_cooldown_until(
        &self,
        scope: &str,
    ) -> Result<Option<OffsetDateTime>, DbError> {
        let row = sqlx::query_as::<_, (OffsetDateTime,)>(
            "SELECT until FROM service_cooldowns WHERE scope = $1",
        )
        .bind(scope)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(until,)| until))
    }

    pub async fn clear_service_cooldown(&self, scope: &str) -> Result<(), DbError> {
        sqlx::query("DELETE FROM service_cooldowns WHERE scope = $1")
            .bind(scope)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// 不记录任何凭据内容.
    pub async fn record_admin_event(
        &self,
        action: &str,
        object_type: &str,
        object_id: Option<i64>,
        result: &str,
        detail: Option<&str>,
    ) -> Result<(), DbError> {
        sqlx::query(
            "INSERT INTO admin_events (action, object_type, object_id, result, detail)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(action)
        .bind(object_type)
        .bind(object_id)
        .bind(result)
        .bind(detail)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

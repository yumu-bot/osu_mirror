use time::OffsetDateTime;

use super::model::*;
use super::{Db, DbError, assert_lease};

#[derive(sqlx::FromRow)]
struct BlockedCandidate {
    current_ref: bool,
    job_ref: bool,
}

#[derive(sqlx::FromRow)]
struct RecoverCandidate {
    #[sqlx(flatten)]
    row: BlobRow,
    current_ref: bool,
    job_ref: bool,
}

/// 删除守卫: 持有 blob 行锁直到状态迁移提交, 使 unlink 与复活互斥.
/// 调用方在持有守卫期间只做一次本地 unlink, 不含网络请求.
pub struct BlobDeletion {
    tx: sqlx::Transaction<'static, sqlx::Postgres>,
    hash: String,
}

impl BlobDeletion {
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// 磁盘删除成功或确认不存在后提交.
    pub async fn confirm_deleted(mut self) -> Result<(), DbError> {
        let done = sqlx::query(
            "UPDATE blobs SET status = 'deleted', deleted_at = now()
             WHERE hash = $1 AND status = 'deleting'",
        )
        .bind(&self.hash)
        .execute(&mut *self.tx)
        .await?;
        if done.rows_affected() != 1 {
            self.tx.rollback().await?;
            return Err(DbError::BlobStateConflict(self.hash));
        }
        self.tx.commit().await?;
        Ok(())
    }

    /// 磁盘删除失败: 标为 error 留错误, 以后重试, 避免将未发布或孤儿对象误标为 present.
    pub async fn cancel(mut self, error: &str) -> Result<(), DbError> {
        let done = sqlx::query(
            "UPDATE blobs SET status = 'error', last_error = $2
             WHERE hash = $1 AND status = 'deleting'",
        )
        .bind(&self.hash)
        .bind(error)
        .execute(&mut *self.tx)
        .await?;
        if done.rows_affected() != 1 {
            self.tx.rollback().await?;
            return Err(DbError::BlobStateConflict(self.hash));
        }
        self.tx.commit().await?;
        Ok(())
    }
}

impl Db {
    pub async fn register_blob(&self, digest: &BlobDigest) -> Result<BlobRow, DbError> {
        let inserted = sqlx::query_as::<_, BlobRow>(
            "INSERT INTO blobs (hash, size, crc32) VALUES ($1, $2, $3)
             ON CONFLICT (hash) DO NOTHING
             RETURNING *",
        )
        .bind(&digest.hash)
        .bind(digest.size)
        .bind(digest.crc32)
        .fetch_optional(&self.pool)
        .await?;

        match inserted {
            Some(row) => Ok(row),
            None => self
                .get_blob(&digest.hash)
                .await?
                .ok_or_else(|| DbError::BlobNotReady(digest.hash.clone())),
        }
    }

    pub async fn get_blob(&self, hash: &str) -> Result<Option<BlobRow>, DbError> {
        let row = sqlx::query_as::<_, BlobRow>("SELECT * FROM blobs WHERE hash = $1")
            .bind(hash)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row)
    }

    pub async fn get_blobs(&self, hashes: &[&str]) -> Result<Vec<BlobRow>, DbError> {
        if hashes.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query_as::<_, BlobRow>("SELECT * FROM blobs WHERE hash = ANY($1)")
            .bind(hashes)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows)
    }

    /// 磁盘对账发现的规范 blob 路径孤儿: 只留档不宣称 present.
    /// 调用方先流式核算实际 size/CRC; 无引用且超过宽限后由 GC 回收.
    /// 已记为 deleted 的行在文件重新出现时被接管为 error, 不留无主文件.
    pub async fn register_orphan_blob(
        &self,
        digest: &BlobDigest,
        unreferenced_since: OffsetDateTime,
    ) -> Result<BlobRow, DbError> {
        let revived = sqlx::query_as::<_, BlobRow>(
            "UPDATE blobs
             SET status = 'error', size = $2, crc32 = $3, unreferenced_since = $4,
                 deleted_at = NULL, last_error = 'blob reappeared after deletion'
             WHERE hash = $1 AND status = 'deleted'
             RETURNING *",
        )
        .bind(&digest.hash)
        .bind(digest.size)
        .bind(digest.crc32)
        .bind(unreferenced_since)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(row) = revived {
            return Ok(row);
        }

        let inserted = sqlx::query_as::<_, BlobRow>(
            "INSERT INTO blobs (hash, size, crc32, status, unreferenced_since)
             VALUES ($1, $2, $3, 'error', $4)
             ON CONFLICT (hash) DO NOTHING
             RETURNING *",
        )
        .bind(&digest.hash)
        .bind(digest.size)
        .bind(digest.crc32)
        .bind(unreferenced_since)
        .fetch_optional(&self.pool)
        .await?;

        match inserted {
            Some(row) => Ok(row),
            None => self
                .get_blob(&digest.hash)
                .await?
                .ok_or_else(|| DbError::BlobNotReady(digest.hash.clone())),
        }
    }

    pub async fn list_blobs(
        &self,
        status: BlobStatus,
        limit: i64,
    ) -> Result<Vec<BlobRow>, DbError> {
        let rows = sqlx::query_as::<_, BlobRow>(
            "SELECT * FROM blobs WHERE status = $1 ORDER BY created_at LIMIT $2",
        )
        .bind(status)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn list_blobs_after(&self, after: &str, limit: i64) -> Result<Vec<BlobRow>, DbError> {
        let rows = sqlx::query_as::<_, BlobRow>(
            "SELECT * FROM blobs WHERE hash > $1 ORDER BY hash LIMIT $2",
        )
        .bind(after)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// 发布 blob 内容: present 复用, deleted/error/pending 恢复, deleting 等 GC 结束后重试.
    /// 调用方须持有该任务的 import 引用且磁盘 hardlink 已就绪.
    pub async fn publish_blob(
        &self,
        token: LeaseToken,
        digest: &BlobDigest,
    ) -> Result<BlobRow, DbError> {
        let mut tx = self.pool.begin().await?;
        assert_lease(&mut *tx, token).await?;
        let row = sqlx::query_as::<_, BlobRow>("SELECT * FROM blobs WHERE hash = $1 FOR UPDATE")
            .bind(&digest.hash)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| DbError::BlobNotReady(digest.hash.clone()))?;

        match row.status {
            BlobStatus::Present => {
                if row.size != digest.size || row.crc32 != digest.crc32 {
                    tx.rollback().await?;
                    return Err(DbError::BlobStateConflict(digest.hash.clone()));
                }
                if row.unreferenced_since.is_none() && row.last_error.is_none() {
                    tx.commit().await?;
                    return Ok(row);
                }
                // 复用后清除无引用标记, 由新的当前索引或任务引用接管保护.
                let updated = sqlx::query_as::<_, BlobRow>(
                    "UPDATE blobs SET unreferenced_since = NULL, last_error = NULL
                     WHERE hash = $1
                     RETURNING *",
                )
                .bind(&digest.hash)
                .fetch_one(&mut *tx)
                .await?;
                tx.commit().await?;
                Ok(updated)
            }
            BlobStatus::Deleting => {
                tx.rollback().await?;
                Err(DbError::BlobBusy(digest.hash.clone()))
            }
            _ => {
                let updated = sqlx::query_as::<_, BlobRow>(
                    "UPDATE blobs
                     SET status = 'present', size = $2, crc32 = $3,
                         unreferenced_since = NULL, deleted_at = NULL, last_error = NULL
                     WHERE hash = $1
                     RETURNING *",
                )
                .bind(&digest.hash)
                .bind(digest.size)
                .bind(digest.crc32)
                .fetch_one(&mut *tx)
                .await?;
                tx.commit().await?;
                Ok(updated)
            }
        }
    }

    /// 任务级临时引用, 防 GC 删除在途内容.
    /// import 允许 pending/present/error/deleted (自带 staging 副本可重发布), 拒绝 deleting;
    /// pack/read 只允许 present.
    pub async fn acquire_blob_refs(
        &self,
        token: LeaseToken,
        kind: BlobRefKind,
        ttl: time::Duration,
        mut wanted: Vec<&str>,
    ) -> Result<u64, DbError> {
        let mut tx = self.pool.begin().await?;
        assert_lease(&mut *tx, token).await?;

        wanted.sort_unstable();
        wanted.dedup();
        let rows = sqlx::query_as::<_, (String, BlobStatus)>(
            "SELECT hash, status FROM blobs WHERE hash = ANY($1) ORDER BY hash FOR UPDATE",
        )
        .bind(&wanted)
        .fetch_all(&mut *tx)
        .await?;

        for (hash, status) in &rows {
            match kind {
                BlobRefKind::Import => {
                    if *status == BlobStatus::Deleting {
                        tx.rollback().await?;
                        return Err(DbError::BlobBusy(hash.clone()));
                    }
                }
                BlobRefKind::Pack | BlobRefKind::Read => {
                    if *status != BlobStatus::Present {
                        tx.rollback().await?;
                        return Err(DbError::BlobNotReady(hash.clone()));
                    }
                }
            }
        }
        if rows.len() != wanted.len() {
            let known: std::collections::HashSet<&str> =
                rows.iter().map(|(hash, _)| hash.as_str()).collect();
            let missing = wanted
                .iter()
                .copied()
                .find(|hash| !known.contains(hash))
                .unwrap_or_default();
            tx.rollback().await?;
            return Err(DbError::BlobNotReady(missing.to_owned()));
        }

        let added = sqlx::query(
            "INSERT INTO job_blob_refs (job_id, blob_hash, kind, expires_at)
             SELECT $1, u.hash, $2, $3 FROM UNNEST($4::text[]) AS u(hash)
             ON CONFLICT (job_id, blob_hash, kind)
             DO UPDATE SET expires_at = GREATEST(job_blob_refs.expires_at, EXCLUDED.expires_at)",
        )
        .bind(token.job_id)
        .bind(kind)
        .bind(OffsetDateTime::now_utc() + ttl)
        .bind(&wanted)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(added)
    }

    pub async fn renew_blob_refs(
        &self,
        token: LeaseToken,
        ttl: time::Duration,
    ) -> Result<u64, DbError> {
        let mut tx = self.pool.begin().await?;
        assert_lease(&mut *tx, token).await?;
        let n = sqlx::query("UPDATE job_blob_refs SET expires_at = $1 WHERE job_id = $2")
            .bind(OffsetDateTime::now_utc() + ttl)
            .bind(token.job_id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        Ok(n)
    }

    pub async fn release_blob_refs(&self, token: LeaseToken) -> Result<u64, DbError> {
        let mut tx = self.pool.begin().await?;
        assert_lease(&mut *tx, token).await?;
        let n = sqlx::query("DELETE FROM job_blob_refs WHERE job_id = $1")
            .bind(token.job_id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        Ok(n)
    }

    /// 两步领取: 锁定候选后同事务重核当前索引与在途引用, 通过才标 deleting.
    /// present 以无引用宽限期为准; pending/error (孤儿留档) 以 unreferenced_since
    /// 或创建时间为准, 覆盖 register 与 publish 之间崩溃遗留的文件. deleting 后统一经守卫 unlink.
    /// 被引用拦下的候选行单独探测并计入 BlockedRefs, 不占用本批可删名额,
    /// 避免长期被引用的最旧候选每轮占满 batch 使其他候选饥饿.
    pub async fn claim_gc_candidates(
        &self,
        grace: time::Duration,
        limit: i64,
    ) -> Result<(Vec<BlobRow>, BlockedRefs), DbError> {
        let mut tx = self.pool.begin().await?;
        let cutoff = OffsetDateTime::now_utc() - grace;
        let blocked_rows = sqlx::query_as::<_, BlockedCandidate>(
            "SELECT
                 (EXISTS (SELECT 1 FROM beatmapset_files f WHERE f.blob_hash = b.hash)
                  OR EXISTS (SELECT 1 FROM beatmaps m
                             WHERE m.osu_blob_hash = b.hash AND m.active)) AS current_ref,
                 EXISTS (SELECT 1 FROM job_blob_refs r
                         WHERE r.blob_hash = b.hash AND r.expires_at > now()) AS job_ref
             FROM blobs b
             WHERE ((b.status = 'present' AND b.unreferenced_since IS NOT NULL
                     AND b.unreferenced_since < $1)
                 OR (b.status IN ('pending', 'error')
                     AND coalesce(b.unreferenced_since, b.created_at) < $1))
               AND (EXISTS (SELECT 1 FROM beatmapset_files f WHERE f.blob_hash = b.hash)
                 OR EXISTS (SELECT 1 FROM beatmaps m
                            WHERE m.osu_blob_hash = b.hash AND m.active)
                 OR EXISTS (SELECT 1 FROM job_blob_refs r
                            WHERE r.blob_hash = b.hash AND r.expires_at > now()))
             ORDER BY coalesce(b.unreferenced_since, b.created_at)
             FOR UPDATE SKIP LOCKED
             LIMIT $2",
        )
        .bind(cutoff)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;

        let mut blocked = BlockedRefs::default();
        for row in &blocked_rows {
            if row.current_ref {
                blocked.current += 1;
            } else if row.job_ref {
                blocked.job += 1;
            }
        }

        let marked = sqlx::query_as::<_, BlobRow>(
            "UPDATE blobs SET status = 'deleting'
             WHERE hash IN (
                 SELECT b.hash FROM blobs b
                 WHERE ((b.status = 'present' AND b.unreferenced_since IS NOT NULL
                         AND b.unreferenced_since < $1)
                     OR (b.status IN ('pending', 'error')
                         AND coalesce(b.unreferenced_since, b.created_at) < $1))
                   AND NOT EXISTS (SELECT 1 FROM beatmapset_files f WHERE f.blob_hash = b.hash)
                   AND NOT EXISTS (SELECT 1 FROM beatmaps m
                                   WHERE m.osu_blob_hash = b.hash AND m.active)
                   AND NOT EXISTS (SELECT 1 FROM job_blob_refs r
                                   WHERE r.blob_hash = b.hash AND r.expires_at > now())
                 ORDER BY coalesce(b.unreferenced_since, b.created_at)
                 FOR UPDATE SKIP LOCKED
                 LIMIT $2
             ) AND status IN ('present', 'pending', 'error')
             RETURNING *",
        )
        .bind(cutoff)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok((marked, blocked))
    }

    /// 接管崩溃残留的 deleting 行: 重核引用, 有引用安全取消删除,
    /// 无引用交回磁盘删除重试 (调用方重删后 confirm/cancel).
    /// 被引用拦下并恢复的行计入 BlockedRefs (与 claim 检查点的候选集互斥).
    pub async fn recover_deletions(
        &self,
        limit: i64,
    ) -> Result<(Vec<BlobRow>, BlockedRefs), DbError> {
        let mut tx = self.pool.begin().await?;
        let stuck = sqlx::query_as::<_, RecoverCandidate>(
            "SELECT b.*,
                    (EXISTS (SELECT 1 FROM beatmapset_files f WHERE f.blob_hash = b.hash)
                     OR EXISTS (SELECT 1 FROM beatmaps m
                                WHERE m.osu_blob_hash = b.hash AND m.active)) AS current_ref,
                    EXISTS (SELECT 1 FROM job_blob_refs r
                            WHERE r.blob_hash = b.hash AND r.expires_at > now()) AS job_ref
             FROM blobs b
             WHERE b.status = 'deleting'
             ORDER BY b.created_at
             FOR UPDATE SKIP LOCKED
             LIMIT $1",
        )
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;

        let mut retry = Vec::with_capacity(stuck.len());
        let mut restore = Vec::new();
        let mut blocked = BlockedRefs::default();
        for item in stuck {
            if item.current_ref || item.job_ref {
                if item.current_ref {
                    blocked.current += 1;
                } else {
                    blocked.job += 1;
                }
                restore.push(item.row.hash);
            } else {
                retry.push(item.row);
            }
        }

        if !restore.is_empty() {
            sqlx::query(
                "UPDATE blobs
                 SET status = 'present', unreferenced_since = NULL, last_error = NULL
                 WHERE hash = ANY($1) AND status = 'deleting'",
            )
            .bind(&restore)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok((retry, blocked))
    }

    /// 删除守卫入口: 锁定 blob 行, 仅 status='deleting' 返回守卫.
    /// claim/recover 只是候选, 真正 unlink 前必须持有守卫.
    pub async fn lock_blob_deletion(&self, hash: &str) -> Result<Option<BlobDeletion>, DbError> {
        let mut tx = self.pool.begin().await?;
        let status = sqlx::query_as::<_, (BlobStatus,)>(
            "SELECT status FROM blobs WHERE hash = $1 FOR UPDATE",
        )
        .bind(hash)
        .fetch_optional(&mut *tx)
        .await?;

        match status {
            Some((BlobStatus::Deleting,)) => Ok(Some(BlobDeletion {
                tx,
                hash: hash.to_string(),
            })),
            _ => {
                tx.commit().await?;
                Ok(None)
            }
        }
    }

    /// 磁盘删除成功或确认不存在后调用.
    pub async fn confirm_blob_deleted(&self, hash: &str) -> Result<(), DbError> {
        let done = sqlx::query(
            "UPDATE blobs SET status = 'deleted', deleted_at = now()
             WHERE hash = $1 AND status = 'deleting'",
        )
        .bind(hash)
        .execute(&self.pool)
        .await?;
        if done.rows_affected() != 1 {
            return Err(DbError::BlobStateConflict(hash.to_string()));
        }
        Ok(())
    }

    /// 磁盘删除失败: 标为 error 留错误, 以后重试, 避免将未发布或孤儿对象误标为 present.
    pub async fn cancel_blob_deletion(&self, hash: &str, error: &str) -> Result<(), DbError> {
        let done = sqlx::query(
            "UPDATE blobs SET status = 'error', last_error = $2
             WHERE hash = $1 AND status = 'deleting'",
        )
        .bind(hash)
        .bind(error)
        .execute(&self.pool)
        .await?;
        if done.rows_affected() != 1 {
            return Err(DbError::BlobStateConflict(hash.to_string()));
        }
        Ok(())
    }

    /// 对账: 档案在库但磁盘缺失时标记错误, 同事务使引用它的 set 不再报 ready.
    pub async fn mark_blob_error(&self, hash: &str, error: &str) -> Result<(), DbError> {
        let mut tx = self.pool.begin().await?;
        let done = sqlx::query(
            "UPDATE blobs SET status = 'error', last_error = $2
             WHERE hash = $1 AND status IN ('pending', 'present')",
        )
        .bind(hash)
        .bind(error)
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() != 1 {
            tx.rollback().await?;
            return Err(DbError::BlobStateConflict(hash.to_string()));
        }
        sqlx::query(
            "UPDATE beatmapsets SET ready = false, updated_at = now()
             WHERE ready
               AND (id IN (SELECT set_id FROM beatmapset_files WHERE blob_hash = $1)
                 OR id IN (SELECT set_id FROM beatmaps WHERE osu_blob_hash = $1 AND active))",
        )
        .bind(hash)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// 刷新无引用起始时间; GC 候选以该时间为宽限起点.
    pub async fn refresh_unreferenced_marks(&self) -> Result<UnreferencedSweep, DbError> {
        let mut tx = self.pool.begin().await?;
        let marked = sqlx::query(
            "UPDATE blobs SET unreferenced_since = now()
             WHERE status = 'present' AND unreferenced_since IS NULL
               AND NOT EXISTS (SELECT 1 FROM beatmapset_files WHERE blob_hash = blobs.hash)
               AND NOT EXISTS (SELECT 1 FROM beatmaps WHERE osu_blob_hash = blobs.hash AND active)
               AND NOT EXISTS (SELECT 1 FROM job_blob_refs
                               WHERE blob_hash = blobs.hash AND expires_at > now())",
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        let cleared = sqlx::query(
            "UPDATE blobs SET unreferenced_since = NULL
             WHERE status = 'present' AND unreferenced_since IS NOT NULL
               AND (EXISTS (SELECT 1 FROM beatmapset_files WHERE blob_hash = blobs.hash)
                 OR EXISTS (SELECT 1 FROM beatmaps WHERE osu_blob_hash = blobs.hash AND active)
                 OR EXISTS (SELECT 1 FROM job_blob_refs
                            WHERE blob_hash = blobs.hash AND expires_at > now()))",
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(UnreferencedSweep { marked, cleared })
    }

    pub async fn blob_refs(&self, job_id: i64) -> Result<Vec<JobBlobRefRow>, DbError> {
        let rows =
            sqlx::query_as::<_, JobBlobRefRow>("SELECT * FROM job_blob_refs WHERE job_id = $1")
                .bind(job_id)
                .fetch_all(&self.pool)
                .await?;
        Ok(rows)
    }
}

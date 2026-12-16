use chrono::{DateTime, Utc};

use super::model::*;
use super::{Db, DbError};

impl Db {
    /// 先登记计划路径再创建. 活跃路径冲突时复用现有行.
    pub async fn plan_managed_file(
        &self,
        rel_path: &str,
        category: ManagedCategory,
        owner_job_id: Option<i64>,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<ManagedFileRow, DbError> {
        let inserted = sqlx::query_as::<_, ManagedFileRow>(
            "INSERT INTO managed_files (rel_path, category, owner_job_id, status, expires_at)
             VALUES ($1, $2, $3, 'planned', $4)
             ON CONFLICT (rel_path) WHERE status IN ('planned', 'present', 'deleting') DO NOTHING
             RETURNING *",
        )
        .bind(rel_path)
        .bind(category)
        .bind(owner_job_id)
        .bind(expires_at)
        .fetch_optional(&self.pool)
        .await?;

        match inserted {
            Some(row) => Ok(row),
            None => self
                .get_managed_by_path(rel_path)
                .await?
                .ok_or_else(|| DbError::ManagedPathConflict(rel_path.to_string())),
        }
    }

    /// 只读查询活跃行, 不隐式改状态; 遗留文件的重新激活由 register_orphan 完成.
    pub async fn get_managed_by_path(
        &self,
        rel_path: &str,
    ) -> Result<Option<ManagedFileRow>, DbError> {
        let active = sqlx::query_as::<_, ManagedFileRow>(
            "SELECT * FROM managed_files
             WHERE rel_path = $1 AND status IN ('planned', 'present', 'deleting')
             ORDER BY id DESC
             LIMIT 1",
        )
        .bind(rel_path)
        .fetch_optional(&self.pool)
        .await?;
        Ok(active)
    }

    pub async fn get_managed_file(&self, id: i64) -> Result<Option<ManagedFileRow>, DbError> {
        let row = sqlx::query_as::<_, ManagedFileRow>("SELECT * FROM managed_files WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row)
    }

    pub async fn mark_managed_present(&self, id: i64, size: i64) -> Result<(), DbError> {
        let done = sqlx::query(
            "UPDATE managed_files SET status = 'present', size = $2
             WHERE id = $1 AND status = 'planned'",
        )
        .bind(id)
        .bind(size)
        .execute(&self.pool)
        .await?;
        if done.rows_affected() != 1 {
            return Err(DbError::ManagedFileNotFound(id));
        }
        Ok(())
    }

    pub async fn mark_managed_deleted(&self, id: i64) -> Result<(), DbError> {
        let done = sqlx::query(
            "UPDATE managed_files SET status = 'deleted', deleted_at = now()
             WHERE id = $1 AND status IN ('planned', 'present', 'deleting', 'error', 'deleted')",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        if done.rows_affected() != 1 {
            return Err(DbError::ManagedFileNotFound(id));
        }
        Ok(())
    }

    pub async fn mark_managed_error(&self, id: i64, error: &str) -> Result<(), DbError> {
        let done = sqlx::query(
            "UPDATE managed_files SET status = 'error', last_error = $2
             WHERE id = $1 AND status IN ('planned', 'present', 'deleting')",
        )
        .bind(id)
        .bind(error)
        .execute(&self.pool)
        .await?;
        if done.rows_affected() != 1 {
            return Err(DbError::ManagedFileNotFound(id));
        }
        Ok(())
    }

    /// 领取过期托管文件; 所属任务 queued 或 running 且租约有效的不领取
    /// (保护排队中的上传与 staging/{job_id}/{fencing}/ 下的下载分片);
    /// 已被正式 blobs 档案接管的共享对象路径也不领取.
    pub async fn claim_expired_managed(&self, limit: i64) -> Result<Vec<ManagedFileRow>, DbError> {
        let rows = sqlx::query_as::<_, ManagedFileRow>(
            "UPDATE managed_files
             SET status = 'deleting'
             WHERE id IN (
                 SELECT f.id FROM managed_files f
                 WHERE f.status IN ('planned', 'present', 'deleting')
                   AND f.expires_at IS NOT NULL AND f.expires_at < now()
                   AND NOT EXISTS (
                       SELECT 1 FROM jobs j
                       WHERE j.id = f.owner_job_id
                         AND (j.state = 'queued'
                           OR (j.state = 'running' AND j.lease_expires_at > now())
                           OR (j.kind = 'import' AND j.state IN ('running', 'failed')
                               AND f.category = 'staging' AND f.status = 'present'
                               AND j.metadata->>'upload_path' = f.rel_path)))
                   AND NOT EXISTS (
                       SELECT 1 FROM blobs b
                       WHERE f.rel_path LIKE 'blobs/%'
                         AND b.status <> 'deleted'
                         AND b.hash = reverse(split_part(reverse(f.rel_path), '/', 1)))
                 ORDER BY f.expires_at
                 FOR UPDATE SKIP LOCKED
                 LIMIT $1)
             RETURNING *",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// 磁盘对账: 磁盘存在但无活跃记录的文件登记为 orphan, 立即过期可回收.
    /// staging/{job_id}/{fencing}/ 下的文件回挂所属任务, 防止回收活跃分片.
    /// 已有 deleted/error 历史行时重新激活该行, 不新建重复档案.
    pub async fn register_orphan(
        &self,
        rel_path: &str,
        size: i64,
        expires_at: DateTime<Utc>,
    ) -> Result<ManagedFileRow, DbError> {
        let owner_job_id = staging_owner(&self.pool, rel_path).await?;

        let revived = sqlx::query_as::<_, ManagedFileRow>(
            "UPDATE managed_files
             SET status = 'present', size = $2, expires_at = $3,
                 owner_job_id = COALESCE($4, owner_job_id),
                 deleted_at = NULL, last_error = NULL
             WHERE id = (SELECT id FROM managed_files WHERE rel_path = $1 ORDER BY id DESC LIMIT 1)
               AND status IN ('deleted', 'error')
             RETURNING *",
        )
        .bind(rel_path)
        .bind(size)
        .bind(expires_at)
        .bind(owner_job_id)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(row) = revived {
            return Ok(row);
        }

        let row = sqlx::query_as::<_, ManagedFileRow>(
            "INSERT INTO managed_files
                 (rel_path, category, owner_job_id, status, size, expires_at)
             VALUES ($1, 'orphan', $3, 'present', $2, $4)
             ON CONFLICT (rel_path) WHERE status IN ('planned', 'present', 'deleting')
             DO UPDATE SET size = EXCLUDED.size
             RETURNING *",
        )
        .bind(rel_path)
        .bind(size)
        .bind(owner_job_id)
        .bind(expires_at)
        .fetch_one(&self.pool)
        .await?;
        Ok(row)
    }

    pub async fn claim_attempt_files(
        &self,
        token: LeaseToken,
    ) -> Result<Vec<ManagedFileRow>, DbError> {
        let rows = sqlx::query_as::<_, ManagedFileRow>(
            "UPDATE managed_files f SET status = 'deleting', expires_at = now() + interval '5 minutes'
             WHERE owner_job_id = $1 AND status IN ('planned', 'present', 'error')
               AND ((category IN ('extract', 'download') AND rel_path LIKE $2)
                 OR (category = 'staging' AND EXISTS (
                     SELECT 1 FROM jobs j WHERE j.id = $1 AND j.kind = 'import'
                       AND j.state = 'succeeded' AND j.fencing = $3
                       AND j.metadata->>'upload_path' = f.rel_path)))
             RETURNING f.*",
        )
        .bind(token.job_id)
        .bind(format!("staging/{}/{}/%", token.job_id, token.fencing))
        .bind(token.fencing)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// 按 id 分页列出全部档案 (含历史行), 供磁盘不存在时 mark_deleted 补全对账.
    pub async fn list_managed_after(
        &self,
        after: i64,
        limit: i64,
    ) -> Result<Vec<ManagedFileRow>, DbError> {
        let rows = sqlx::query_as::<_, ManagedFileRow>(
            "SELECT * FROM managed_files WHERE id > $1 ORDER BY id LIMIT $2",
        )
        .bind(after)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn list_managed_by_status(
        &self,
        status: ManagedStatus,
        limit: i64,
    ) -> Result<Vec<ManagedFileRow>, DbError> {
        let rows = sqlx::query_as::<_, ManagedFileRow>(
            "SELECT * FROM managed_files WHERE status = $1 ORDER BY id LIMIT $2",
        )
        .bind(status)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn managed_files_for_job(&self, job_id: i64) -> Result<Vec<ManagedFileRow>, DbError> {
        let rows = sqlx::query_as::<_, ManagedFileRow>(
            "SELECT * FROM managed_files WHERE owner_job_id = $1 ORDER BY id",
        )
        .bind(job_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }
}

/// staging/{job_id}/{fencing}/... 归属的活跃任务 id.
async fn staging_owner(pool: &sqlx::PgPool, rel_path: &str) -> Result<Option<i64>, DbError> {
    let mut parts = rel_path.split('/');
    if parts.next() != Some("staging") {
        return Ok(None);
    }
    let Some(job_id) = parts.next().and_then(|part| part.parse::<i64>().ok()) else {
        return Ok(None);
    };
    let owner = sqlx::query_scalar::<_, i64>("SELECT id FROM jobs WHERE id = $1")
        .bind(job_id)
        .fetch_optional(pool)
        .await?;
    Ok(owner)
}

use std::{io::Read, path::Path};

use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};

use super::{
    Storage,
    error::StorageError,
    model::{CleanupCategory, CleanupReport, ImportedPackage},
};
use crate::db::{
    BlobDigest, BlobRefKind, BlobStatus, BlockedRefs, Db, LeaseToken, ManagedCategory,
    ManagedFileRow, ManagedStatus,
};

#[derive(Debug, Default, Clone, Copy)]
pub struct ImmediateDeleteOutcome {
    pub deleted: u64,
    pub failed: u64,
}

impl Storage {
    pub async fn plan_file(
        &self,
        db: &Db,
        token: LeaseToken,
        name: &str,
        category: ManagedCategory,
        retention: Duration,
    ) -> Result<(i64, std::path::PathBuf), StorageError> {
        let name = super::normalize_path(name)?;
        let relative = format!("staging/{}/{}/{name}", token.job_id, token.fencing);
        let row = db
            .plan_managed_file(
                &relative,
                category,
                Some(token.job_id),
                Some(OffsetDateTime::now_utc() + retention),
            )
            .await?;
        let path = self.path(&relative)?;
        self.ensure_safe(&path).await?;
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        Ok((row.id, path))
    }

    pub async fn remove_managed(&self, db: &Db, file: &ManagedFileRow) -> Result<(), StorageError> {
        if file.status != ManagedStatus::Deleting || !file.rel_path.starts_with("staging/") {
            return Err(StorageError::Invalid("invalid staging deletion".into()));
        }
        self.remove_file(&file.rel_path).await?;
        db.mark_managed_deleted(file.id).await?;
        Ok(())
    }

    /// 立即删除事务内已认领为 deleting 的无引用 blob 与暂存文件, 并尽力清理空任务暂存目录.
    pub async fn delete_claimed(
        &self,
        db: &Db,
        blobs: &[String],
        staging_files: &[ManagedFileRow],
        staging_job_ids: &[i64],
    ) -> ImmediateDeleteOutcome {
        let mut outcome = ImmediateDeleteOutcome::default();
        for hash in blobs {
            let relative = match Self::blob_relative(hash) {
                Ok(relative) => relative,
                Err(error) => {
                    outcome.failed += 1;
                    tracing::warn!(
                        hash,
                        failure = error.error_code(),
                        "invalid blob hash during immediate deletion"
                    );
                    continue;
                }
            };
            let guard = match db.lock_blob_deletion(hash).await {
                Ok(Some(guard)) => guard,
                Ok(None) => continue,
                Err(error) => {
                    outcome.failed += 1;
                    tracing::warn!(hash, %error, "blob deletion lock failed");
                    continue;
                }
            };
            match self.remove_file(&relative).await {
                Ok(_) => match guard.confirm_deleted().await {
                    Ok(()) => outcome.deleted += 1,
                    Err(error) => {
                        outcome.failed += 1;
                        tracing::warn!(hash, %error, "blob deletion confirm failed");
                    }
                },
                Err(error) => {
                    outcome.failed += 1;
                    tracing::warn!(
                        hash,
                        failure = error.error_code(),
                        "immediate blob deletion failed"
                    );
                    if let Err(cancel_err) = guard.cancel("filesystem deletion failed").await {
                        tracing::warn!(hash, error = %cancel_err, "blob deletion cancel failed");
                    }
                }
            }
        }
        for file in staging_files {
            match self.remove_managed(db, file).await {
                Ok(()) => outcome.deleted += 1,
                Err(error) => {
                    outcome.failed += 1;
                    tracing::warn!(
                        file_id = file.id,
                        failure = error.error_code(),
                        "immediate staging deletion failed"
                    );
                }
            }
        }
        for &job_id in staging_job_ids {
            self.cleanup_empty_job_dir(job_id).await;
        }
        outcome
    }

    async fn cleanup_empty_job_dir(&self, job_id: i64) {
        let job_dir = self.root().join("staging").join(job_id.to_string());
        let Ok(Some(meta)) = self.ensure_safe(&job_dir).await else {
            return;
        };
        if !meta.is_dir() {
            return;
        }
        if let Ok(mut entries) = tokio::fs::read_dir(&job_dir).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let attempt = entry.path();
                if self
                    .ensure_safe(&attempt)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|m| m.is_dir())
                {
                    let extract = attempt.join("extract");
                    if self.ensure_safe(&extract).await.is_ok() {
                        let _ = tokio::fs::remove_dir(extract).await;
                    }
                    let _ = tokio::fs::remove_dir(attempt).await;
                }
            }
        }
        let _ = tokio::fs::remove_dir(job_dir).await;
    }

    pub async fn cleanup_attempt(&self, db: &Db, token: LeaseToken) {
        let files = match db.claim_attempt_files(token).await {
            Ok(files) => files,
            Err(error) => {
                tracing::warn!(job_id = token.job_id, %error, "staging cleanup deferred");
                return;
            }
        };
        if files.is_empty() {
            return;
        }
        for file in files {
            if let Err(error) = self.remove_managed(db, &file).await {
                tracing::warn!(
                    file_id = file.id,
                    error = error.error_code(),
                    "staging deletion deferred"
                );
            }
        }
        let job = self.root().join("staging").join(token.job_id.to_string());
        let attempt = job.join(token.fencing.to_string());
        let extract = attempt.join("extract");
        if self.ensure_safe(&extract).await.is_ok() {
            for directory in [extract, attempt, job] {
                let _ = tokio::fs::remove_dir(directory).await;
            }
        }
    }

    pub async fn import_package(
        &self,
        db: &Db,
        token: LeaseToken,
        package: std::path::PathBuf,
        set_id: u32,
        retention: Duration,
    ) -> Result<ImportedPackage, StorageError> {
        let files = self.inspect(package.clone(), set_id).await?;
        self.require_space(files.iter().map(|(_, size)| *size).sum())?;
        let extract_prefix = format!("staging/{}/{}/extract", token.job_id, token.fencing);
        let directory = self.path(&extract_prefix)?;
        self.ensure_safe(&directory).await?;
        tokio::fs::create_dir_all(&directory).await?;
        let expires_at = Some(OffsetDateTime::now_utc() + retention);
        let mut records = Vec::with_capacity(files.len());
        for index in 0..files.len() {
            let relative = format!("{extract_prefix}/{index}");
            let row = db
                .plan_managed_file(
                    &relative,
                    ManagedCategory::Extract,
                    Some(token.job_id),
                    expires_at,
                )
                .await?;
            records.push(row.id);
        }
        let imported = self.extract(package, directory.clone(), set_id).await?;
        for (index, file) in imported.files.iter().enumerate() {
            let size = i64::try_from(file.size).map_err(|_| StorageError::Overflow)?;
            db.mark_managed_present(records[index], size).await?;
            let digest = BlobDigest::new(&file.hash, file.size, file.crc32);
            db.register_blob(&digest).await?;
            db.acquire_blob_refs(
                token,
                BlobRefKind::Import,
                retention,
                vec![file.hash.as_str()],
            )
            .await?;
            self.publish_file(db, token, &digest, &directory.join(index.to_string()))
                .await?;
        }
        Ok(imported)
    }

    /// 在持有 import 引用后发布单个 blob: 已存在的有效对象直接复用,
    /// 已存在但大小/哈希不符时校验新内容后原子替换, deleting 交由 GC 结束后重试.
    async fn publish_file(
        &self,
        db: &Db,
        token: LeaseToken,
        digest: &BlobDigest,
        source: &Path,
    ) -> Result<(), StorageError> {
        let destination = self.blob_path(&digest.hash)?;
        self.ensure_safe(&destination).await?;
        tokio::fs::create_dir_all(destination.parent().ok_or(StorageError::Unavailable)?).await?;
        match tokio::fs::hard_link(source, &destination).await {
            Ok(()) => {
                db.publish_blob(token, digest).await?;
                Ok(())
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                match self.verify_blob(&digest.hash, digest.size as u64).await {
                    Ok(()) => {
                        db.publish_blob(token, digest).await?;
                        Ok(())
                    }
                    Err(StorageError::Invalid(_)) => {
                        self.verify_file(source, &digest.hash, digest.size as u64)
                            .await?;
                        tokio::fs::rename(source, &destination).await?;
                        self.clear_archive_crc_cache();
                        db.publish_blob(token, digest).await?;
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Err(error) => Err(error.into()),
        }
    }

    pub async fn verify_blob(&self, hash: &str, size: u64) -> Result<(), StorageError> {
        let path = self.blob_path(hash)?;
        self.ensure_safe(&path).await?;
        self.verify_file(&path, hash, size).await
    }

    /// 流式计算 SHA-256 与大小, 用于复用或原子恢复前确认实际字节.
    async fn verify_file(&self, path: &Path, hash: &str, size: u64) -> Result<(), StorageError> {
        let path = path.to_path_buf();
        let hash = hash.to_owned();
        tokio::task::spawn_blocking(move || {
            let mut file = std::fs::File::open(&path)?;
            if file.metadata()?.len() != size {
                return Err(StorageError::Invalid("blob size mismatch".into()));
            }
            let mut digest = Sha256::new();
            let mut buffer = [0u8; 65536];
            loop {
                let n = file.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                digest.update(&buffer[..n]);
            }
            if format!("{:x}", digest.finalize()) != hash {
                return Err(StorageError::Invalid("blob hash mismatch".into()));
            }
            Ok(())
        })
        .await?
    }

    /// 对账发现的孤儿 blob 的实测摘要, 用于留档后按规则回收.
    async fn orphan_digest(&self, path: &Path, hash: &str) -> Result<BlobDigest, StorageError> {
        let path = path.to_path_buf();
        let hash = hash.to_owned();
        tokio::task::spawn_blocking(move || {
            let mut file = std::fs::File::open(&path)?;
            let size = file.metadata()?.len();
            let mut crc = crc32fast::Hasher::new();
            let mut buffer = [0u8; 65536];
            loop {
                let n = file.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                crc.update(&buffer[..n]);
            }
            Ok(BlobDigest::new(&hash, size, crc.finalize()))
        })
        .await?
    }

    /// 一轮 GC: 恢复崩溃删除, 领取候选后经删除守卫 unlink.
    /// blocked_references 只统计两个真实引用检查点 (recover/claim) 拦下的候选行,
    /// 每行至多计一次; 托管文件过期领取不计入该计数.
    pub async fn collect(
        &self,
        db: &Db,
        grace: Duration,
        limit: i64,
        stop: &tokio_util::sync::CancellationToken,
    ) -> Result<CleanupReport, StorageError> {
        if stop.is_cancelled() {
            return Err(StorageError::Cancelled);
        }
        db.refresh_unreferenced_marks().await?;
        let (mut candidates, recover_blocked) = db.recover_deletions(limit).await?;
        let (claimed, claim_blocked) = db
            .claim_gc_candidates(grace, limit.saturating_sub(candidates.len() as i64))
            .await?;
        candidates.extend(claimed);
        let mut report = CleanupReport {
            blocked_references: BlockedRefs {
                current: recover_blocked
                    .current
                    .saturating_add(claim_blocked.current),
                job: recover_blocked.job.saturating_add(claim_blocked.job),
            },
            ..CleanupReport::default()
        };
        for blob in candidates {
            if stop.is_cancelled() {
                return Err(StorageError::Cancelled);
            }
            let relative = Self::blob_relative(&blob.hash)?;
            let Some(guard) = db.lock_blob_deletion(&blob.hash).await? else {
                continue;
            };
            match self.remove_file(&relative).await {
                Ok(size) => {
                    guard.confirm_deleted().await?;
                    report.deleted += 1;
                    report.released_bytes = report.released_bytes.saturating_add(size);
                }
                Err(error) => {
                    guard.cancel("filesystem deletion failed").await?;
                    report.record_failure(CleanupCategory::Blob, blob.hash.clone(), &error);
                }
            }
        }
        for file in db.claim_expired_managed(limit).await? {
            if stop.is_cancelled() {
                return Err(StorageError::Cancelled);
            }
            match self.remove_file(&file.rel_path).await {
                Ok(size) => {
                    db.mark_managed_deleted(file.id).await?;
                    report.deleted += 1;
                    report.released_bytes = report.released_bytes.saturating_add(size);
                }
                Err(error) => {
                    db.mark_managed_error(file.id, "filesystem deletion failed")
                        .await?;
                    report.record_failure(
                        CleanupCategory::ManagedFile,
                        file.id.to_string(),
                        &error,
                    );
                }
            }
        }
        Ok(report)
    }

    pub async fn reconcile(
        &self,
        db: &Db,
        retention: Duration,
        stop: &tokio_util::sync::CancellationToken,
    ) -> Result<u64, StorageError> {
        let mut directories = vec![self.root().join("blobs"), self.root().join("staging")];
        let mut scanned = 0;
        while let Some(directory) = directories.pop() {
            if stop.is_cancelled() {
                return Err(StorageError::Cancelled);
            }
            self.ensure_safe(&directory).await?;
            let mut entries = match tokio::fs::read_dir(&directory).await {
                Ok(entries) => entries,
                Err(error)
                    if error.kind() == std::io::ErrorKind::NotFound
                        && directory.starts_with(self.root().join("staging")) =>
                {
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            while let Some(entry) = entries.next_entry().await? {
                if stop.is_cancelled() {
                    return Err(StorageError::Cancelled);
                }
                let metadata = match entry.metadata().await {
                    Ok(metadata) => metadata,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error.into()),
                };
                if metadata.file_type().is_symlink() {
                    return Err(StorageError::Invalid(
                        "symlink encountered during reconciliation".into(),
                    ));
                }
                if metadata.is_dir() {
                    directories.push(entry.path());
                    continue;
                }
                if !metadata.is_file() {
                    return Err(StorageError::Invalid("special file in storage".into()));
                }
                scanned += 1;
                let relative = entry
                    .path()
                    .strip_prefix(self.root())
                    .map_err(|_| StorageError::Unavailable)?
                    .to_string_lossy()
                    .into_owned();
                let size = i64::try_from(metadata.len()).map_err(|_| StorageError::Overflow)?;
                if relative.starts_with("blobs/") {
                    let hash = entry.file_name().to_string_lossy().into_owned();
                    if Self::blob_relative(&hash).ok().as_deref() == Some(&relative) {
                        let take_over = match db.get_blob(&hash).await? {
                            None => true,
                            Some(blob) => blob.status == BlobStatus::Deleted,
                        };
                        if take_over {
                            let digest = self.orphan_digest(&entry.path(), &hash).await?;
                            db.register_orphan_blob(&digest, OffsetDateTime::now_utc())
                                .await?;
                        }
                        continue;
                    }
                }
                if db.get_managed_by_path(&relative).await?.is_none()
                    && tokio::fs::try_exists(entry.path()).await?
                {
                    db.register_orphan(&relative, size, OffsetDateTime::now_utc() + retention)
                        .await?;
                }
            }
        }
        // Database iteration is paginated by key so a large archive cannot hide missing objects.
        // 每轮按 hash 顺序校验约一个包的字节量, 避免每次对账重读整个镜像.
        let cursor = self
            .verify_after
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut budget = self.limits.max_package_bytes;
        let mut resume = String::new();
        let mut after = String::new();
        loop {
            if stop.is_cancelled() {
                return Err(StorageError::Cancelled);
            }
            let rows = db.list_blobs_after(&after, 1000).await?;
            if rows.is_empty() {
                break;
            }
            for blob in &rows {
                if stop.is_cancelled() {
                    return Err(StorageError::Cancelled);
                }
                if blob.status == BlobStatus::Present {
                    let path = self.blob_path(&blob.hash)?;
                    match self.ensure_safe(&path).await? {
                        Some(metadata)
                            if metadata.is_file() && metadata.len() == blob.size as u64 =>
                        {
                            if budget > 0 && blob.hash > cursor {
                                match self.verify_file(&path, &blob.hash, metadata.len()).await {
                                    Ok(()) => {}
                                    Err(StorageError::Invalid(_)) => {
                                        db.mark_blob_error(&blob.hash, "blob digest mismatch")
                                            .await?;
                                        self.clear_archive_crc_cache();
                                    }
                                    Err(StorageError::Io(err))
                                        if err.kind() == std::io::ErrorKind::NotFound =>
                                    {
                                        db.mark_blob_error(
                                            &blob.hash,
                                            "blob missing during reconciliation",
                                        )
                                        .await?;
                                    }
                                    Err(err) => return Err(err),
                                }
                                budget = budget.saturating_sub(metadata.len().max(1));
                                if budget == 0 {
                                    resume.clone_from(&blob.hash);
                                }
                            }
                        }
                        Some(_) => {
                            db.mark_blob_error(&blob.hash, "blob size/type mismatch")
                                .await?
                        }
                        None => {
                            db.mark_blob_error(&blob.hash, "blob missing during reconciliation")
                                .await?
                        }
                    }
                }
            }
            after = rows.last().ok_or(StorageError::Unavailable)?.hash.clone();
        }
        *self.verify_after.lock().unwrap_or_else(|e| e.into_inner()) = resume;
        let mut after = 0;
        loop {
            if stop.is_cancelled() {
                return Err(StorageError::Cancelled);
            }
            let rows = db.list_managed_after(after, 1000).await?;
            if rows.is_empty() {
                break;
            }
            for file in &rows {
                if stop.is_cancelled() {
                    return Err(StorageError::Cancelled);
                }
                if file.status == crate::db::ManagedStatus::Deleted
                    || (file.status == crate::db::ManagedStatus::Planned
                        && file
                            .expires_at
                            .is_none_or(|until| until > OffsetDateTime::now_utc()))
                {
                    continue;
                }
                let path = self.path(&file.rel_path)?;
                if self.ensure_safe(&path).await?.is_none() {
                    db.mark_managed_deleted(file.id).await?;
                }
            }
            after = rows.last().ok_or(StorageError::Unavailable)?.id;
        }
        Ok(scanned)
    }
}

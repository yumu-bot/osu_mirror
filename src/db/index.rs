use std::collections::HashMap;

use serde_json::Value as Json;
use time::OffsetDateTime;

use super::model::*;
use super::{Db, DbError, assert_lease};

fn meta_str<'a>(metadata: &'a Json, key: &str) -> Option<&'a str> {
    metadata.get(key).and_then(Json::as_str)
}

async fn upsert_set_stub(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    official_set_id: i64,
    source: SetSource,
) -> Result<BeatmapsetRow, DbError> {
    let row = sqlx::query_as::<_, BeatmapsetRow>(
        "INSERT INTO beatmapsets (official_set_id, source, update_enabled)
         VALUES ($1, $2, $2 = 'official')
         ON CONFLICT (official_set_id) DO UPDATE SET official_set_id = EXCLUDED.official_set_id
         RETURNING *",
    )
    .bind(official_set_id)
    .bind(source)
    .fetch_one(&mut **tx)
    .await?;
    Ok(row)
}

impl Db {
    pub async fn get_set(&self, set_id: i64) -> Result<Option<BeatmapsetRow>, DbError> {
        let row = sqlx::query_as::<_, BeatmapsetRow>("SELECT * FROM beatmapsets WHERE id = $1")
            .bind(set_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row)
    }

    pub async fn list_active_beatmap_ids(&self, set_id: i64) -> Result<Vec<u32>, DbError> {
        let rows: Vec<(i64,)> = sqlx::query_as(
            "SELECT beatmap_id FROM beatmaps
             WHERE set_id = $1 AND active
             ORDER BY beatmap_id",
        )
        .bind(set_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|(id,)| u32::try_from(id).ok())
            .filter(|id| *id > 0)
            .collect())
    }

    pub async fn get_set_by_official(
        &self,
        official_set_id: i64,
    ) -> Result<Option<BeatmapsetRow>, DbError> {
        let row = sqlx::query_as::<_, BeatmapsetRow>(
            "SELECT * FROM beatmapsets WHERE official_set_id = $1",
        )
        .bind(official_set_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    pub async fn get_set_by_beatmap(
        &self,
        beatmap_id: i64,
    ) -> Result<Option<BeatmapsetRow>, DbError> {
        let row = sqlx::query_as::<_, BeatmapsetRow>(
            "SELECT s.* FROM beatmapsets s
             JOIN beatmaps b ON b.set_id = s.id
             WHERE b.beatmap_id = $1 AND b.active",
        )
        .bind(beatmap_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    pub async fn resolve_beatmap(&self, beatmap_id: i64) -> Result<Option<BeatmapRow>, DbError> {
        let row = sqlx::query_as::<_, BeatmapRow>("SELECT * FROM beatmaps WHERE beatmap_id = $1")
            .bind(beatmap_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row)
    }

    pub async fn set_beatmaps(&self, set_id: i64) -> Result<Vec<BeatmapRow>, DbError> {
        let rows = sqlx::query_as::<_, BeatmapRow>(
            "SELECT * FROM beatmaps WHERE set_id = $1 ORDER BY beatmap_id",
        )
        .bind(set_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn set_files(&self, set_id: i64) -> Result<Vec<BeatmapsetFileRow>, DbError> {
        let rows = sqlx::query_as::<_, BeatmapsetFileRow>(
            "SELECT * FROM beatmapset_files WHERE set_id = $1 ORDER BY path",
        )
        .bind(set_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn generation(&self, set_id: i64) -> Result<Option<i64>, DbError> {
        let row = sqlx::query_as::<_, (i64,)>("SELECT generation FROM beatmapsets WHERE id = $1")
            .bind(set_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|(g,)| g))
    }

    /// 原包归属和任务同时提交, 避免 worker 在文件挂接前完成导入.
    pub async fn prepare_upload(
        &self,
        official_set_id: i64,
        spec: &JobSpec,
        file_id: i64,
    ) -> Result<(BeatmapsetRow, EnqueueOutcome), DbError> {
        let mut tx = self.pool.begin().await?;
        let row = upsert_set_stub(&mut tx, official_set_id, SetSource::Upload).await?;
        if row.disabled_at.is_some() {
            return Err(DbError::SetDisabled(row.id));
        }
        let outcome = self.enqueue_job_in_tx(&mut tx, spec, Some(row.id)).await?;
        if !outcome.reused {
            let updated = sqlx::query(
                "UPDATE managed_files SET owner_job_id = $2
                 WHERE id = $1 AND owner_job_id IS NULL AND category = 'staging' AND status = 'present'",
            )
            .bind(file_id)
            .bind(outcome.job_id)
            .execute(&mut *tx)
            .await?;
            if updated.rows_affected() != 1 {
                return Err(DbError::ManagedFileNotFound(file_id));
            }
        }
        tx.commit().await?;
        self.signals.enqueued(spec, outcome.reused);
        Ok((row, outcome))
    }

    /// PrepareSet 建档为 official; 活跃任务达 max_queued 时返回 QueueFull.
    pub async fn prepare_set_stub_bounded(
        &self,
        official_set_id: i64,
        spec: &JobSpec,
        max_queued: i64,
    ) -> Result<(BeatmapsetRow, EnqueueOutcome), DbError> {
        let mut tx = self.pool.begin().await?;
        let row = upsert_set_stub(&mut tx, official_set_id, SetSource::Official).await?;
        if row.disabled_at.is_some() {
            return Err(DbError::SetDisabled(row.id));
        }
        let outcome = self
            .enqueue_job_bounded_in_tx(&mut tx, spec, Some(row.id), max_queued)
            .await?;
        tx.commit().await?;
        self.signals.enqueued(spec, outcome.reused);
        Ok((row, outcome))
    }

    /// 短事务整体替换当前索引并推进 generation, 同时写入下次检查时间.
    /// title/artist/creator 从 metadata 内的快照 JSON 读取.
    pub async fn publish_set_index(
        &self,
        token: LeaseToken,
        publish: &PublishSet,
    ) -> Result<i64, DbError> {
        let mut tx = self.pool.begin().await?;
        assert_lease(&mut *tx, token).await?;

        // 前置校验为乐观读取, 权威 CAS 在事务末尾; 锁序: jobs -> blobs -> beatmaps/文件行 -> beatmapsets
        let (is_disabled, current_source, current_update_enabled, current_generation) =
            sqlx::query_as::<_, (bool, SetSource, bool, i64)>(
                "SELECT disabled_at IS NOT NULL, source, update_enabled, generation
                 FROM beatmapsets WHERE id = $1",
            )
            .bind(publish.set_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(DbError::SetNotFound(publish.set_id))?;
        if is_disabled {
            tx.rollback().await?;
            return Err(DbError::SetDisabled(publish.set_id));
        }
        // 上传内容默认不进入更新池, 官方包不得隐式覆盖; 需管理员显式启用 update_enabled.
        if publish.source == SetSource::Official
            && current_source == SetSource::Upload
            && !current_update_enabled
        {
            tx.rollback().await?;
            return Err(DbError::PublishConflict {
                set_id: publish.set_id,
            });
        }
        if current_generation != publish.expected_generation {
            tx.rollback().await?;
            return Err(DbError::PublishConflict {
                set_id: publish.set_id,
            });
        }
        let old_hashes = sqlx::query_scalar::<_, String>(
            "SELECT blob_hash FROM beatmapset_files WHERE set_id = $1",
        )
        .bind(publish.set_id)
        .fetch_all(&mut *tx)
        .await?;

        let mut new_hashes = Vec::with_capacity(publish.files.len() + publish.beatmaps.len());
        new_hashes.extend(publish.files.iter().map(|file| file.blob_hash.as_str()));
        new_hashes.extend(
            publish
                .beatmaps
                .iter()
                .map(|map| map.osu_blob_hash.as_str()),
        );
        new_hashes.sort_unstable();
        new_hashes.dedup();
        let mut hashes = Vec::with_capacity(new_hashes.len() + old_hashes.len());
        hashes.extend_from_slice(&new_hashes);
        hashes.extend(old_hashes.iter().map(String::as_str));
        hashes.sort_unstable();
        hashes.dedup();

        // 与 GC 以相同顺序锁 blob 行 (含旧 hash), 发布与回收互斥
        let blobs = sqlx::query_as::<_, (String, BlobStatus)>(
            "SELECT hash, status FROM blobs WHERE hash = ANY($1) ORDER BY hash FOR UPDATE",
        )
        .bind(&hashes)
        .fetch_all(&mut *tx)
        .await?;
        let blob_status: HashMap<&str, BlobStatus> = blobs
            .iter()
            .map(|(hash, status)| (hash.as_str(), *status))
            .collect();
        for hash in new_hashes {
            match blob_status.get(hash) {
                Some(BlobStatus::Present) => {}
                Some(BlobStatus::Deleting) => {
                    tx.rollback().await?;
                    return Err(DbError::BlobBusy(hash.to_owned()));
                }
                _ => {
                    tx.rollback().await?;
                    return Err(DbError::BlobNotReady(hash.to_owned()));
                }
            }
        }

        sqlx::query("DELETE FROM beatmaps WHERE set_id = $1")
            .bind(publish.set_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM beatmapset_files WHERE set_id = $1")
            .bind(publish.set_id)
            .execute(&mut *tx)
            .await?;

        let mut paths = Vec::with_capacity(publish.files.len());
        let mut file_hashes = Vec::with_capacity(publish.files.len());
        let mut sizes = Vec::with_capacity(publish.files.len());
        let mut roles = Vec::with_capacity(publish.files.len());
        let mut videos = Vec::with_capacity(publish.files.len());
        for file in &publish.files {
            paths.push(file.path.as_str());
            file_hashes.push(file.blob_hash.as_str());
            sizes.push(file.size);
            roles.push(file.role.as_str());
            videos.push(file.referenced_video);
        }

        sqlx::query(
            "INSERT INTO beatmapset_files (set_id, path, blob_hash, size, role, referenced_video)
             SELECT $1, u.path, u.blob_hash, u.size, u.role, u.referenced_video
             FROM UNNEST($2::text[], $3::text[], $4::bigint[], $5::text[], $6::boolean[])
               AS u(path, blob_hash, size, role, referenced_video)",
        )
        .bind(publish.set_id)
        .bind(&paths)
        .bind(&file_hashes)
        .bind(&sizes)
        .bind(&roles)
        .bind(&videos)
        .execute(&mut *tx)
        .await?;

        let mut beatmap_ids = Vec::with_capacity(publish.beatmaps.len());
        let mut checksums = Vec::with_capacity(publish.beatmaps.len());
        let mut difficulties = Vec::with_capacity(publish.beatmaps.len());
        let mut modes = Vec::with_capacity(publish.beatmaps.len());
        let mut osu_hashes = Vec::with_capacity(publish.beatmaps.len());
        let mut audio_paths = Vec::with_capacity(publish.beatmaps.len());
        let mut background_paths = Vec::with_capacity(publish.beatmaps.len());
        let mut video_paths = Vec::with_capacity(publish.beatmaps.len());
        let mut metadatas = Vec::with_capacity(publish.beatmaps.len());
        for beatmap in &publish.beatmaps {
            beatmap_ids.push(beatmap.beatmap_id);
            checksums.push(beatmap.checksum.as_deref());
            difficulties.push(beatmap.difficulty.as_str());
            modes.push(beatmap.mode);
            osu_hashes.push(beatmap.osu_blob_hash.as_str());
            audio_paths.push(beatmap.audio_path.as_deref());
            background_paths.push(beatmap.background_path.as_deref());
            video_paths.push(beatmap.video_path.as_deref());
            metadatas.push(&beatmap.metadata);
        }

        sqlx::query(
            "INSERT INTO beatmaps
                (set_id, beatmap_id, checksum, difficulty, mode, osu_blob_hash,
                 audio_path, background_path, video_path, metadata)
             SELECT $1, u.beatmap_id, u.checksum, u.difficulty, u.mode, u.osu_blob_hash,
                    u.audio_path, u.background_path, u.video_path, u.metadata
             FROM UNNEST($2::bigint[], $3::text[], $4::text[], $5::smallint[], $6::text[],
                         $7::text[], $8::text[], $9::text[], $10::jsonb[])
               AS u(beatmap_id, checksum, difficulty, mode, osu_blob_hash,
                    audio_path, background_path, video_path, metadata)",
        )
        .bind(publish.set_id)
        .bind(&beatmap_ids)
        .bind(&checksums)
        .bind(&difficulties)
        .bind(&modes)
        .bind(&osu_hashes)
        .bind(&audio_paths)
        .bind(&background_paths)
        .bind(&video_paths)
        .bind(&metadatas)
        .execute(&mut *tx)
        .await?;

        // 权威 CAS: generation 不变且未禁用才提交新索引; 到期检查与发布同事务.
        let updated = sqlx::query_as::<_, (i64,)>(
            "UPDATE beatmapsets
             SET generation = generation + 1, ready = true, source = $2,
                 status = $3, last_updated = $4, next_check_at = $10,
                 last_checked_at = now(), metadata = $5,
                 title = COALESCE($6, title), artist = COALESCE($7, artist),
                 creator = COALESCE($8, creator),
                 update_enabled = CASE
                     WHEN $2 = 'upload' THEN false
                     WHEN generation = 0 THEN true
                     ELSE update_enabled
                 END,
                 upstream_state = NULL, updated_at = now()
             WHERE id = $1 AND generation = $9 AND disabled_at IS NULL
               AND NOT (source = 'upload' AND NOT update_enabled AND $2 = 'official')
             RETURNING generation",
        )
        .bind(publish.set_id)
        .bind(publish.source)
        .bind(&publish.status)
        .bind(publish.last_updated)
        .bind(&publish.metadata)
        .bind(meta_str(&publish.metadata, "title"))
        .bind(meta_str(&publish.metadata, "artist"))
        .bind(meta_str(&publish.metadata, "creator"))
        .bind(publish.expected_generation)
        .bind(publish.next_check_at)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((generation,)) = updated else {
            tx.rollback().await?;
            return Err(match self.get_set(publish.set_id).await? {
                Some(row) if row.disabled_at.is_some() => DbError::SetDisabled(publish.set_id),
                _ => DbError::PublishConflict {
                    set_id: publish.set_id,
                },
            });
        };

        crate::osu_api::cache::project(&mut tx, &[publish.set_id]).await?;

        // 旧映射解除引用后标记回收起点
        if !old_hashes.is_empty() {
            sqlx::query(
                "UPDATE blobs SET unreferenced_since = now()
                 WHERE status = 'present' AND unreferenced_since IS NULL AND hash = ANY($1)
                   AND NOT EXISTS (SELECT 1 FROM beatmapset_files WHERE blob_hash = blobs.hash)
                   AND NOT EXISTS (SELECT 1 FROM beatmaps WHERE osu_blob_hash = blobs.hash AND active)
                   AND NOT EXISTS (SELECT 1 FROM job_blob_refs
                                   WHERE blob_hash = blobs.hash AND expires_at > now())",
            )
            .bind(&old_hashes)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(generation)
    }

    /// 手动禁用: 墓碑 + 失效布局 + 摘除引用 + 取消任务 + 认领待立即删除文件. 幂等.
    /// 锁序: jobs -> blobs -> beatmaps/文件行 -> beatmapsets.
    pub async fn disable_set(&self, set_id: i64, reason: &str) -> Result<i64, DbError> {
        Ok(self.disable_set_with_plan(set_id, reason).await?.generation)
    }

    pub async fn disable_set_with_plan(
        &self,
        set_id: i64,
        reason: &str,
    ) -> Result<RemoveSetPlan, DbError> {
        self.remove_set(set_id, Some(reason)).await
    }

    pub async fn purge_set(&self, set_id: i64) -> Result<(), DbError> {
        self.purge_set_with_plan(set_id).await?;
        Ok(())
    }

    pub async fn purge_set_with_plan(&self, set_id: i64) -> Result<RemoveSetPlan, DbError> {
        self.remove_set(set_id, None).await
    }

    async fn remove_set(
        &self,
        set_id: i64,
        disable_reason: Option<&str>,
    ) -> Result<RemoveSetPlan, DbError> {
        let mut tx = self.pool.begin().await?;
        let (is_disabled, current_generation) = sqlx::query_as::<_, (bool, i64)>(
            "SELECT disabled_at IS NOT NULL, generation FROM beatmapsets WHERE id = $1",
        )
        .bind(set_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(DbError::SetNotFound(set_id))?;

        let (staging_files, staging_job_ids) = if disable_reason.is_some() {
            sqlx::query(
                "UPDATE jobs
                 SET state = CASE WHEN state = 'queued' THEN 'cancelled' ELSE state END,
                     finished_at = CASE WHEN state = 'queued' THEN now() ELSE finished_at END,
                     cancel_requested = CASE WHEN state = 'running' THEN true ELSE cancel_requested END
                 WHERE beatmapset_id = $1 AND state IN ('queued', 'running')",
            )
            .bind(set_id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE api_queries SET state = 'cancelled', finished_at = now()
                 WHERE set_id = $1 AND state = 'queued'",
            )
            .bind(set_id)
            .execute(&mut *tx)
            .await?;
            let finished_jobs = sqlx::query_scalar::<_, i64>(
                "SELECT id FROM jobs
                 WHERE beatmapset_id = $1 AND state IN ('failed', 'cancelled', 'succeeded')
                 ORDER BY id FOR UPDATE",
            )
            .bind(set_id)
            .fetch_all(&mut *tx)
            .await?;
            let claimed = if finished_jobs.is_empty() {
                Vec::new()
            } else {
                sqlx::query_as::<_, ManagedFileRow>(
                    "UPDATE managed_files f
                     SET status = 'deleting', expires_at = now() + interval '5 minutes'
                     WHERE f.owner_job_id = ANY($1) AND f.rel_path LIKE 'staging/%'
                       AND f.status IN ('planned', 'present', 'error')
                       AND NOT EXISTS (
                           SELECT 1 FROM managed_files other
                           WHERE other.rel_path = f.rel_path AND other.id <> f.id
                             AND other.status IN ('planned', 'present', 'deleting'))
                     RETURNING f.*",
                )
                .bind(&finished_jobs)
                .fetch_all(&mut *tx)
                .await?
            };
            (claimed, finished_jobs)
        } else {
            let jobs = sqlx::query_scalar::<_, i64>(
                "SELECT id FROM jobs WHERE beatmapset_id = $1 ORDER BY id FOR UPDATE",
            )
            .bind(set_id)
            .fetch_all(&mut *tx)
            .await?;
            let queries = sqlx::query_scalar::<_, i64>(
                "SELECT id FROM api_queries WHERE set_id = $1 OR job_id = ANY($2) ORDER BY id FOR UPDATE",
            )
            .bind(set_id)
            .bind(&jobs)
            .fetch_all(&mut *tx)
            .await?;
            // 保留限流计数和临时文件清理凭据.
            if !queries.is_empty() {
                sqlx::query(
                    "UPDATE api_request_events SET query_id = NULL WHERE query_id = ANY($1)",
                )
                .bind(&queries)
                .execute(&mut *tx)
                .await?;
                sqlx::query("DELETE FROM api_queries WHERE id = ANY($1)")
                    .bind(&queries)
                    .execute(&mut *tx)
                    .await?;
            }
            let claimed = if jobs.is_empty() {
                Vec::new()
            } else {
                let claimed = sqlx::query_as::<_, ManagedFileRow>(
                    "UPDATE managed_files f
                     SET status = 'deleting', owner_job_id = NULL,
                         expires_at = now() + interval '5 minutes'
                     WHERE f.owner_job_id = ANY($1) AND f.rel_path LIKE 'staging/%'
                       AND f.status IN ('planned', 'present', 'error')
                       AND NOT EXISTS (
                           SELECT 1 FROM managed_files other
                           WHERE other.rel_path = f.rel_path AND other.id <> f.id
                             AND other.status IN ('planned', 'present', 'deleting'))
                     RETURNING f.*",
                )
                .bind(&jobs)
                .fetch_all(&mut *tx)
                .await?;
                sqlx::query(
                    "UPDATE managed_files SET owner_job_id = NULL, expires_at = now()
                     WHERE owner_job_id = ANY($1)",
                )
                .bind(&jobs)
                .execute(&mut *tx)
                .await?;
                sqlx::query("DELETE FROM job_blob_refs WHERE job_id = ANY($1)")
                    .bind(&jobs)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM jobs WHERE id = ANY($1)")
                    .bind(&jobs)
                    .execute(&mut *tx)
                    .await?;
                claimed
            };
            (claimed, jobs)
        };

        let old_hashes = sqlx::query_scalar::<_, String>(
            "SELECT blob_hash FROM beatmapset_files WHERE set_id = $1
             UNION
             SELECT osu_blob_hash FROM beatmaps WHERE set_id = $1 AND osu_blob_hash IS NOT NULL",
        )
        .bind(set_id)
        .fetch_all(&mut *tx)
        .await?;
        if !old_hashes.is_empty() {
            sqlx::query("SELECT hash FROM blobs WHERE hash = ANY($1) ORDER BY hash FOR UPDATE")
                .bind(&old_hashes)
                .execute(&mut *tx)
                .await?;
        }

        sqlx::query("DELETE FROM beatmaps WHERE set_id = $1")
            .bind(set_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM beatmapset_files WHERE set_id = $1")
            .bind(set_id)
            .execute(&mut *tx)
            .await?;
        let blobs = if old_hashes.is_empty() {
            Vec::new()
        } else {
            sqlx::query_scalar::<_, String>(
                "UPDATE blobs
                 SET status = 'deleting', unreferenced_since = COALESCE(unreferenced_since, now())
                 WHERE status IN ('present', 'pending', 'error') AND hash = ANY($1)
                   AND NOT EXISTS (SELECT 1 FROM beatmapset_files WHERE blob_hash = blobs.hash)
                   AND NOT EXISTS (SELECT 1 FROM beatmaps WHERE osu_blob_hash = blobs.hash AND active)
                   AND NOT EXISTS (SELECT 1 FROM job_blob_refs
                                   WHERE blob_hash = blobs.hash AND expires_at > now())
                 RETURNING hash",
            )
            .bind(&old_hashes)
            .fetch_all(&mut *tx)
            .await?
        };

        let Some(reason) = disable_reason else {
            sqlx::query("DELETE FROM beatmapsets WHERE id = $1")
                .bind(set_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(RemoveSetPlan {
                generation: current_generation,
                blobs,
                staging_files,
                staging_job_ids,
            });
        };

        let generation = if is_disabled {
            sqlx::query(
                "UPDATE beatmapsets
                 SET ready = false, updated_at = now()
                 WHERE id = $1 AND ready",
            )
            .bind(set_id)
            .execute(&mut *tx)
            .await?;
            current_generation
        } else {
            let updated = sqlx::query_as::<_, (i64,)>(
                "UPDATE beatmapsets
                 SET disabled_at = now(), ready = false, generation = generation + 1,
                     metadata = jsonb_set(metadata, '{disable_reason}', to_jsonb($2::text)),
                     updated_at = now()
                 WHERE id = $1 AND disabled_at IS NULL
                 RETURNING generation",
            )
            .bind(set_id)
            .bind(reason)
            .fetch_optional(&mut *tx)
            .await?;
            match updated {
                Some((generation,)) => generation,
                None => current_generation,
            }
        };

        tx.commit().await?;
        Ok(RemoveSetPlan {
            generation,
            blobs,
            staging_files,
            staging_job_ids,
        })
    }

    /// 手动恢复; 内容已回收时保持未就绪, 由后续准备任务重建.
    pub async fn restore_set(&self, set_id: i64) -> Result<BeatmapsetRow, DbError> {
        let row = sqlx::query_as::<_, BeatmapsetRow>(
            "UPDATE beatmapsets SET disabled_at = NULL, updated_at = now()
             WHERE id = $1
             RETURNING *",
        )
        .bind(set_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(DbError::SetNotFound(set_id))?;
        Ok(row)
    }

    pub async fn patch_set(&self, set_id: i64, patch: &PatchSet) -> Result<BeatmapsetRow, DbError> {
        let row = sqlx::query_as::<_, BeatmapsetRow>(
            "UPDATE beatmapsets
             SET title_override = CASE WHEN $2 THEN $3 ELSE title_override END,
                 artist_override = CASE WHEN $4 THEN $5 ELSE artist_override END,
                 creator_override = CASE WHEN $6 THEN $7 ELSE creator_override END,
                 update_enabled = COALESCE($8, update_enabled),
                 updated_at = now()
             WHERE id = $1
             RETURNING *",
        )
        .bind(set_id)
        .bind(patch.title_override.is_some())
        .bind(patch.title_override.as_ref().and_then(|v| v.as_deref()))
        .bind(patch.artist_override.is_some())
        .bind(patch.artist_override.as_ref().and_then(|v| v.as_deref()))
        .bind(patch.creator_override.is_some())
        .bind(patch.creator_override.as_ref().and_then(|v| v.as_deref()))
        .bind(patch.update_enabled)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(DbError::SetNotFound(set_id))?;
        Ok(row)
    }

    pub async fn list_due_checks(
        &self,
        cutoff: OffsetDateTime,
        limit: i64,
    ) -> Result<Vec<BeatmapsetRow>, DbError> {
        let rows = sqlx::query_as::<_, BeatmapsetRow>(
            "SELECT * FROM beatmapsets s
             WHERE (s.update_enabled OR s.source = 'upload') AND s.ready AND s.disabled_at IS NULL
               AND s.next_check_at IS NOT NULL AND s.next_check_at <= $1
               AND NOT EXISTS (
                   SELECT 1 FROM jobs j
                   WHERE j.beatmapset_id = s.id AND j.kind = 'check_update'
                     AND j.state IN ('queued', 'running'))
             ORDER BY s.next_check_at
             LIMIT $2",
        )
        .bind(cutoff)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// generation 不匹配时返回 None, 调用方应把结果视为过时而不重试.
    pub async fn record_check_result(
        &self,
        token: LeaseToken,
        outcome: &CheckOutcome,
    ) -> Result<Option<BeatmapsetRow>, DbError> {
        let mut tx = self.pool.begin().await?;
        assert_lease(&mut *tx, token).await?;
        let row = sqlx::query_as::<_, BeatmapsetRow>(
            "UPDATE beatmapsets
             SET status = $2, last_updated = COALESCE($3, last_updated),
                 next_check_at = $4, upstream_state = $5,
                 metadata = COALESCE($6, metadata),
                 title = COALESCE($7, title), artist = COALESCE($8, artist),
                 creator = COALESCE($9, creator),
                 last_checked_at = now(), updated_at = now()
             WHERE id = $1 AND generation = $10 AND disabled_at IS NULL
             RETURNING *",
        )
        .bind(outcome.set_id)
        .bind(&outcome.status)
        .bind(outcome.last_updated)
        .bind(outcome.next_check_at)
        .bind(&outcome.upstream_state)
        .bind(&outcome.metadata)
        .bind(
            outcome
                .metadata
                .as_ref()
                .and_then(|metadata| meta_str(metadata, "title")),
        )
        .bind(
            outcome
                .metadata
                .as_ref()
                .and_then(|metadata| meta_str(metadata, "artist")),
        )
        .bind(
            outcome
                .metadata
                .as_ref()
                .and_then(|metadata| meta_str(metadata, "creator")),
        )
        .bind(outcome.expected_generation)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(row)
    }
}

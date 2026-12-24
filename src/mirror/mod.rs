pub mod error;
pub mod model;
pub mod upstream;

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use serde_json::json;
use time::{Duration, OffsetDateTime};

use crate::{
    config::SchedulerConfig,
    db::*,
    storage::{
        Storage,
        archive::{Archive, Entry, Source},
        model::ImportedPackage,
    },
};
use error::MirrorError;
use model::UpstreamSnapshot;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CacheAccess {
    ReadOnly,
    AllowQueue,
}

#[derive(Clone)]
pub struct Mirror {
    pub db: Db,
    pub storage: Storage,
    max_queued: i64,
}

impl Mirror {
    pub fn new(db: Db, storage: Storage, max_queued: i64) -> Self {
        Self {
            db,
            storage,
            max_queued,
        }
    }

    pub async fn request_set(
        &self,
        id: u32,
        access: CacheAccess,
    ) -> Result<BeatmapsetRow, MirrorError> {
        if id == 0 {
            return Err(MirrorError::Invalid("invalid set id".into()));
        }
        if let Some(set) = self.db.get_set_by_official(id as i64).await? {
            return self.resolve_existing_set(id, set, access).await;
        }
        self.enqueue_prepare_set(id, access).await
    }

    async fn resolve_existing_set(
        &self,
        id: u32,
        set: BeatmapsetRow,
        access: CacheAccess,
    ) -> Result<BeatmapsetRow, MirrorError> {
        if set.is_disabled() {
            return Err(MirrorError::Unavailable);
        }
        if set.ready {
            return Ok(set);
        }
        // 未就绪上传禁用更新时不得自动回退到官方包, 需管理员显式启用 update_enabled.
        if set.source == SetSource::Upload && !set.update_enabled {
            return Err(MirrorError::Unavailable);
        }
        self.enqueue_prepare_set(id, access).await
    }

    async fn enqueue_prepare_set(
        &self,
        id: u32,
        access: CacheAccess,
    ) -> Result<BeatmapsetRow, MirrorError> {
        if access == CacheAccess::ReadOnly {
            return Err(MirrorError::Unavailable);
        }
        let mut spec = JobSpec::new(JobKind::PrepareSet, format!("prepare:{id}"), None);
        spec.metadata = json!({"official_set_id":id,"admin":false});
        let (set, outcome) = self
            .db
            .prepare_set_stub_bounded(id as i64, &spec, self.max_queued)
            .await?;
        tracing::info!(
            set_id = id,
            job_id = outcome.job_id,
            reused = outcome.reused,
            "beatmapset preparation requested"
        );
        if set.is_disabled() || !set.ready {
            return Err(MirrorError::Unavailable);
        }
        Ok(set)
    }

    pub async fn request_beatmap(
        &self,
        id: u32,
        access: CacheAccess,
    ) -> Result<BeatmapsetRow, MirrorError> {
        if id == 0 {
            return Err(MirrorError::Invalid("invalid beatmap id".into()));
        }
        if let Some(set) = self.db.get_set_by_beatmap(id as i64).await? {
            let official_id = u32::try_from(set.official_set_id)
                .map_err(|_| MirrorError::Invalid("invalid stored set id".into()))?;
            return self.resolve_existing_set(official_id, set, access).await;
        }
        if access == CacheAccess::ReadOnly {
            return Err(MirrorError::Unavailable);
        }
        if let Some(query) = self.db.find_api_query(&format!("resolve:{id}")).await? {
            if query
                .known_missing_until
                .is_some_and(|until| until > OffsetDateTime::now_utc())
            {
                return Err(MirrorError::Unavailable);
            }
            if query.state == ApiQueryState::Done
                && query.known_missing_until.is_none()
                && let Some(set_id) = query
                    .result_summary
                    .as_deref()
                    .and_then(|value| serde_json::from_str::<serde_json::Value>(value).ok())
                    .and_then(|value| value["set_id"].as_u64())
                    .and_then(|id| u32::try_from(id).ok())
            {
                // 历史解析结果只能触发准备, 不能替代当前索引中的难度映射.
                self.request_set(set_id, access).await?;
                return Err(MirrorError::Unavailable);
            }
        }
        let mut spec = JobSpec::new(JobKind::ResolveBeatmap, format!("resolve:{id}"), None);
        spec.metadata = json!({"beatmap_id":id,"admin":false});
        self.db.enqueue_job_bounded(&spec, self.max_queued).await?;
        Err(MirrorError::Unavailable)
    }

    fn ends_with_ignore_ascii_case(path: &str, suffix: &[u8]) -> bool {
        path.len() >= suffix.len()
            && path.as_bytes()[path.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
    }

    fn build_publish_entries(
        package: ImportedPackage,
    ) -> Result<(Vec<PublishFile>, Vec<PublishBeatmap>), MirrorError> {
        let videos: HashSet<String> = package
            .beatmaps
            .iter()
            .filter_map(|map| map.video.clone())
            .collect();
        let audio: HashSet<String> = package
            .beatmaps
            .iter()
            .filter_map(|map| map.audio.clone())
            .collect();
        let backgrounds: HashSet<String> = package
            .beatmaps
            .iter()
            .filter_map(|map| map.background.clone())
            .collect();
        let mut osu_hashes: HashMap<String, String> =
            HashMap::with_capacity(package.beatmaps.len());
        let mut files = Vec::with_capacity(package.files.len());
        for file in package.files {
            let is_osu = Self::ends_with_ignore_ascii_case(&file.path, b".osu");
            let referenced_video = videos.contains(file.path.as_str());
            let role = if is_osu {
                osu_hashes.insert(file.path.clone(), file.hash.clone());
                FileRole::Osu
            } else if audio.contains(file.path.as_str()) {
                FileRole::Audio
            } else if backgrounds.contains(file.path.as_str()) {
                FileRole::Background
            } else if referenced_video {
                FileRole::Video
            } else if Self::ends_with_ignore_ascii_case(&file.path, b".osb") {
                FileRole::Storyboard
            } else {
                FileRole::Other
            };
            files.push(PublishFile {
                path: file.path,
                blob_hash: file.hash,
                size: i64::try_from(file.size)
                    .map_err(|_| MirrorError::Invalid("file too large".into()))?,
                role,
                referenced_video,
            });
        }
        let mut beatmaps = Vec::with_capacity(package.beatmaps.len());
        for map in package.beatmaps {
            let osu_blob_hash = osu_hashes
                .get(&map.path)
                .cloned()
                .ok_or_else(|| MirrorError::Invalid("osu blob missing".into()))?;
            beatmaps.push(PublishBeatmap {
                beatmap_id: map.id as i64,
                checksum: Some(map.checksum),
                difficulty: map.difficulty,
                mode: map.mode as i16,
                osu_blob_hash,
                audio_path: map.audio,
                background_path: map.background,
                video_path: map.video,
                metadata: json!({}),
            });
        }
        Ok((files, beatmaps))
    }

    pub async fn publish(
        &self,
        token: LeaseToken,
        set: &BeatmapsetRow,
        package: ImportedPackage,
        snapshot: &UpstreamSnapshot,
        source: SetSource,
        config: &SchedulerConfig,
    ) -> Result<i64, MirrorError> {
        if package.set_id as i64 != set.official_set_id || snapshot.set_id != package.set_id {
            return Err(MirrorError::Invalid("set identity mismatch".into()));
        }
        if package.beatmaps.iter().any(|map| {
            snapshot
                .beatmaps
                .binary_search_by_key(&map.id, |entry| entry.id)
                .is_err()
        }) {
            return Err(MirrorError::Invalid("unexpected beatmap id".into()));
        }
        let metadata = upstream::checked_metadata(
            snapshot,
            package.missing_resources,
            package
                .beatmaps
                .iter()
                .map(|map| (i64::from(map.id), Some(map.checksum.as_str()))),
        )?;
        let (files, beatmaps) = Self::build_publish_entries(package)?;
        let generation = self
            .db
            .publish_set_index(
                token,
                &PublishSet {
                    set_id: set.id,
                    expected_generation: set.generation,
                    source,
                    status: snapshot.status.clone(),
                    last_updated: Some(snapshot.last_updated),
                    next_check_at: upstream::next_check(
                        snapshot,
                        OffsetDateTime::now_utc(),
                        config,
                    ),
                    metadata,
                    files,
                    beatmaps,
                },
            )
            .await?;
        Ok(generation)
    }

    /// 离线归档本地上传的 .osz 包并立即置为就绪; 官方状态由后台 CheckUpdate 异步同步.
    pub async fn publish_upload(
        &self,
        token: LeaseToken,
        set: &BeatmapsetRow,
        package: ImportedPackage,
    ) -> Result<i64, MirrorError> {
        if package.set_id as i64 != set.official_set_id {
            return Err(MirrorError::Invalid("set identity mismatch".into()));
        }
        let metadata = json!({
            "missing_resources": package.missing_resources,
            "incomplete": package.missing_resources,
            "title": package.beatmaps.iter().find_map(|m| m.title.as_deref()),
            "artist": package.beatmaps.iter().find_map(|m| m.artist.as_deref()),
            "creator": package.beatmaps.iter().find_map(|m| m.creator.as_deref()),
        });
        let (files, beatmaps) = Self::build_publish_entries(package)?;
        let generation = self
            .db
            .publish_set_index(
                token,
                &PublishSet {
                    set_id: set.id,
                    expected_generation: set.generation,
                    source: SetSource::Upload,
                    status: "pending".into(),
                    last_updated: None,
                    next_check_at: Some(OffsetDateTime::now_utc()),
                    metadata,
                    files,
                    beatmaps,
                },
            )
            .await?;
        Ok(generation)
    }

    pub async fn renew_read(&self, token: LeaseToken, ttl: Duration) -> Result<(), MirrorError> {
        if self.db.heartbeat_job(token, ttl).await? != Heartbeat::Alive {
            return Err(MirrorError::Conflict);
        }
        self.db.renew_blob_refs(token, ttl).await?;
        Ok(())
    }

    /// 禁用谱面集并立即永久删除无引用的磁盘 blob 与暂存文件, 保留禁用记录供独立查询.
    pub async fn disable_set(&self, set_id: i64, reason: &str) -> Result<i64, MirrorError> {
        let plan = self.db.disable_set_with_plan(set_id, reason).await?;
        let outcome = self
            .storage
            .delete_claimed(
                &self.db,
                &plan.blobs,
                &plan.staging_files,
                &plan.staging_job_ids,
            )
            .await;
        if outcome.failed > 0 {
            tracing::warn!(
                set_id,
                deleted = outcome.deleted,
                failed = outcome.failed,
                "some files deferred to gc during disable_set"
            );
        }
        Ok(plan.generation)
    }

    /// 彻底移除谱面集记录并立即删除无引用的磁盘 blob 与暂存文件.
    pub async fn purge_set(&self, set_id: i64) -> Result<(), MirrorError> {
        let plan = self.db.purge_set_with_plan(set_id).await?;
        let outcome = self
            .storage
            .delete_claimed(
                &self.db,
                &plan.blobs,
                &plan.staging_files,
                &plan.staging_job_ids,
            )
            .await;
        if outcome.failed > 0 {
            tracing::warn!(
                set_id,
                deleted = outcome.deleted,
                failed = outcome.failed,
                "some files deferred to gc during purge_set"
            );
        }
        Ok(())
    }

    pub async fn archive(
        &self,
        token: LeaseToken,
        official_id: u32,
        video: bool,
        ttl: Duration,
    ) -> Result<Arc<Archive>, MirrorError> {
        let set = self.request_set(official_id, CacheAccess::ReadOnly).await?;
        self.archive_for_set(token, &set, official_id, video, ttl)
            .await
    }

    async fn archive_for_set(
        &self,
        token: LeaseToken,
        set: &BeatmapsetRow,
        official_id: u32,
        video: bool,
        ttl: Duration,
    ) -> Result<Arc<Archive>, MirrorError> {
        let files = self.db.set_files(set.id).await?;
        let selected: Vec<_> = files
            .into_iter()
            .filter(|file| video || !file.referenced_video || file.role != FileRole::Video)
            .collect();
        let hashes: Vec<&str> = selected
            .iter()
            .map(|file| file.blob_hash.as_str())
            .collect();
        self.db
            .acquire_blob_refs(token, BlobRefKind::Read, ttl, hashes.clone())
            .await?;
        let current = self
            .db
            .get_set(set.id)
            .await?
            .ok_or(MirrorError::Unavailable)?;
        if current.generation != set.generation || current.is_disabled() || !current.ready {
            return Err(MirrorError::Conflict);
        }
        let blob_rows = self.db.get_blobs(&hashes).await?;
        let blobs: HashMap<&str, &BlobRow> = blob_rows
            .iter()
            .map(|blob| (blob.hash.as_str(), blob))
            .collect();
        let mut entries = Vec::with_capacity(selected.len());
        let mut verify = Vec::with_capacity(selected.len());
        for file in selected {
            let blob = blobs
                .get(file.blob_hash.as_str())
                .copied()
                .ok_or(MirrorError::Unavailable)?;
            if blob.status != BlobStatus::Present || blob.size != file.size {
                return Err(MirrorError::Unavailable);
            }
            let path = self.storage.blob_path(&file.blob_hash)?;
            verify.push((path.clone(), blob.size as u64));
            entries.push(Entry {
                name: file.path,
                size: blob.size as u64,
                crc32: blob.crc32 as u32,
                identity: file.blob_hash,
                source: Source::File(path),
            });
        }
        if !self.storage.verify_files_safe(verify).await? {
            return Err(MirrorError::Unavailable);
        }
        Ok(self
            .storage
            .build_archive(entries, format!("set:{official_id}:video:{video}"))
            .await?)
    }

    pub async fn resource(
        &self,
        token: LeaseToken,
        beatmap_id: u32,
        kind: model::ResourceKind,
        ttl: Duration,
    ) -> Result<model::ResourceFile, MirrorError> {
        let set = self
            .request_beatmap(beatmap_id, CacheAccess::ReadOnly)
            .await?;
        let map = self
            .db
            .resolve_beatmap(beatmap_id as i64)
            .await?
            .filter(|map| map.active && map.set_id == set.id)
            .ok_or(MirrorError::Unavailable)?;
        let files = self.db.set_files(set.id).await?;
        let file = match kind {
            model::ResourceKind::Osu => files.iter().find(|file| {
                Some(&file.blob_hash) == map.osu_blob_hash.as_ref() && file.role == FileRole::Osu
            }),
            model::ResourceKind::Audio => files
                .iter()
                .find(|file| Some(&file.path) == map.audio_path.as_ref()),
            model::ResourceKind::Background => files
                .iter()
                .find(|file| Some(&file.path) == map.background_path.as_ref()),
            model::ResourceKind::Video => files
                .iter()
                .find(|file| Some(&file.path) == map.video_path.as_ref()),
        }
        .ok_or(MirrorError::Unavailable)?;
        self.load_resource_file(token, &set, file, ttl).await
    }

    pub async fn beatmap_file(
        &self,
        token: LeaseToken,
        beatmap_id: u32,
        name: &str,
        ttl: Duration,
    ) -> Result<model::ResourceFile, MirrorError> {
        let set = self
            .request_beatmap(beatmap_id, CacheAccess::ReadOnly)
            .await?;
        let map = self
            .db
            .resolve_beatmap(beatmap_id as i64)
            .await?
            .filter(|map| map.active && map.set_id == set.id)
            .ok_or(MirrorError::Unavailable)?;
        let files = self.db.set_files(set.id).await?;
        let target = name.to_lowercase();
        let file = files
            .iter()
            .find(|file| file.path == name)
            .or_else(|| files.iter().find(|file| file.path.to_lowercase() == target))
            .ok_or(MirrorError::Unavailable)?;
        let _ = map;
        self.load_resource_file(token, &set, file, ttl).await
    }

    async fn load_resource_file(
        &self,
        token: LeaseToken,
        set: &BeatmapsetRow,
        file: &BeatmapsetFileRow,
        ttl: Duration,
    ) -> Result<model::ResourceFile, MirrorError> {
        self.db
            .acquire_blob_refs(token, BlobRefKind::Read, ttl, vec![file.blob_hash.as_str()])
            .await?;
        let current = self
            .db
            .get_set(set.id)
            .await?
            .ok_or(MirrorError::Unavailable)?;
        if current.generation != set.generation || current.is_disabled() || !current.ready {
            return Err(MirrorError::Conflict);
        }
        let blob = self
            .db
            .get_blob(&file.blob_hash)
            .await?
            .filter(|blob| blob.status == BlobStatus::Present && blob.size == file.size)
            .ok_or(MirrorError::Unavailable)?;
        let path = self.storage.blob_path(&blob.hash)?;
        let metadata = self.storage.ensure_safe(&path).await?.ok_or_else(|| {
            crate::storage::error::StorageError::from(std::io::Error::from(
                std::io::ErrorKind::NotFound,
            ))
        })?;
        if metadata.len() != blob.size as u64 {
            return Err(MirrorError::Unavailable);
        }
        Ok(model::ResourceFile {
            name: file.path.clone(),
            path,
            hash: blob.hash,
            size: blob.size as u64,
            crc32: blob.crc32 as u32,
        })
    }

    pub async fn pack(
        &self,
        token: LeaseToken,
        ids: &[u32],
        access: CacheAccess,
        video: bool,
        ttl: Duration,
    ) -> Result<Arc<Archive>, MirrorError> {
        if ids.is_empty() || ids.len() > self.storage.limits.batch_count {
            return Err(MirrorError::Invalid("invalid pack count".into()));
        }
        let mut unique = HashSet::with_capacity(ids.len());
        if ids.iter().any(|&id| !unique.insert(id)) {
            return Err(MirrorError::Invalid("duplicate pack member".into()));
        }
        let mut sets = Vec::with_capacity(ids.len());
        let mut unavailable = false;
        for &id in ids {
            match self.request_set(id, access).await {
                Ok(set) => sets.push((id, set)),
                Err(MirrorError::Unavailable) => unavailable = true,
                Err(error) => return Err(error),
            }
        }
        if unavailable {
            return Err(MirrorError::Unavailable);
        }
        let mut entries = Vec::with_capacity(sets.len());
        let mut total = 0u64;
        for (id, set) in sets {
            let archive = self.archive_for_set(token, &set, id, video, ttl).await?;
            total = total
                .checked_add(archive.size)
                .ok_or_else(|| MirrorError::Invalid("pack size overflow".into()))?;
            if total > self.storage.limits.batch_bytes {
                return Err(MirrorError::Invalid("pack exceeds size limit".into()));
            }
            let crc32 = self.storage.archive_crc32(&archive).await?;
            entries.push(Entry {
                name: format!("{id}.osz"),
                size: archive.size,
                crc32,
                identity: archive.etag.clone(),
                source: Source::Archive(archive),
            });
        }
        Ok(self
            .storage
            .build_archive(entries, format!("pack:video:{video}"))
            .await?)
    }
}

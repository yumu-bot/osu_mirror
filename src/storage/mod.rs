pub mod archive;
pub mod error;
mod import;
pub mod model;
mod persistence;

use std::{
    collections::VecDeque,
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

use tokio::sync::Semaphore;

use crate::config::StorageConfig;
use error::StorageError;
pub use model::ImportedPackage;

#[derive(Clone)]
pub struct Storage {
    root: Arc<PathBuf>,
    pub limits: &'static StorageConfig,
    blocking: Arc<Semaphore>,
    /// 内层虚拟归档 CRC32 的有界复用缓存, 键为内容代数与确定性布局的强 ETag, 只存结果不存字节.
    crc_cache: Arc<Mutex<VecDeque<(u64, String, u32)>>>,
    crc_epoch: Arc<AtomicU64>,
    verify_after: Arc<Mutex<String>>,
}

pub fn normalize_path(value: &str) -> Result<String, StorageError> {
    let value = value.replace('\\', "/");
    if value.is_empty()
        || value.starts_with('/')
        || value.contains(':')
        || value.chars().any(|c| c.is_control())
    {
        return Err(StorageError::Invalid("unsafe package path".into()));
    }
    let trimmed = value.trim_end_matches('/');
    if trimmed.is_empty()
        || trimmed
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | "..") || part.ends_with([' ', '.']))
    {
        return Err(StorageError::Invalid(
            "unsafe package path component".into(),
        ));
    }
    if trimmed.len() > u16::MAX as usize {
        return Err(StorageError::Limit("filename length"));
    }
    Ok(trimmed.to_owned())
}

impl Storage {
    pub async fn open(limits: &'static StorageConfig) -> Result<Self, StorageError> {
        tokio::fs::create_dir_all(&limits.directory).await?;
        let root = tokio::fs::canonicalize(&limits.directory).await?;
        for name in ["blobs", "staging"] {
            let path = root.join(name);
            tokio::fs::create_dir_all(&path).await?;
            if tokio::fs::symlink_metadata(&path)
                .await?
                .file_type()
                .is_symlink()
            {
                return Err(StorageError::Invalid(
                    "managed directory is a symlink".into(),
                ));
            }
        }
        Ok(Self {
            root: Arc::new(root),
            blocking: Arc::new(Semaphore::new(limits.layout_concurrency)),
            crc_cache: Arc::new(Mutex::new(VecDeque::new())),
            crc_epoch: Arc::new(AtomicU64::new(0)),
            verify_after: Arc::new(Mutex::new(String::new())),
            limits,
        })
    }

    /// 内层虚拟归档按强 ETag 复用 CRC32; 只缓存结果, 不缓存归档或文件字节.
    pub async fn archive_crc32(&self, archive: &archive::Archive) -> Result<u32, StorageError> {
        let etag = archive.etag.as_str();
        let epoch = self.crc_epoch.load(Ordering::Acquire);
        if let Some(crc32) = self.cached_crc(epoch, etag) {
            return Ok(crc32);
        }
        let crc32 = archive.crc32().await?;
        let mut cache = self
            .crc_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(index) = cache
            .iter()
            .position(|(entry_epoch, key, _)| *entry_epoch == epoch && key == etag)
        {
            cache.remove(index);
        }
        while cache.len() >= self.limits.cache_entries.max(1) {
            cache.pop_front();
        }
        cache.push_back((epoch, etag.to_owned(), crc32));
        Ok(crc32)
    }

    fn cached_crc(&self, epoch: u64, etag: &str) -> Option<u32> {
        let mut cache = self
            .crc_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let index = cache
            .iter()
            .position(|(entry_epoch, key, _)| *entry_epoch == epoch && key == etag)?;
        let (entry_epoch, key, crc32) = cache.remove(index)?;
        cache.push_back((entry_epoch, key, crc32));
        Some(crc32)
    }

    /// 原子替换 blob 内容后旧字节算出的布局 CRC 不再可信, 递增代数使旧缓存失效.
    pub fn clear_archive_crc_cache(&self) {
        self.crc_epoch.fetch_add(1, Ordering::Release);
        self.crc_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    pub async fn build_archive(
        &self,
        entries: Vec<archive::Entry>,
        context: String,
    ) -> Result<Arc<archive::Archive>, StorageError> {
        let permit = self
            .blocking
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| StorageError::Unavailable)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            archive::Archive::build(entries, &context).map(Arc::new)
        })
        .await?
    }

    pub fn root(&self) -> &Path {
        self.root.as_ref()
    }

    pub fn require_space(&self, bytes: u64) -> Result<(), StorageError> {
        if fs2::available_space(self.root())? < bytes.saturating_add(64 * 1024 * 1024) {
            return Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into());
        }
        Ok(())
    }

    pub fn path(&self, relative: &str) -> Result<PathBuf, StorageError> {
        let path = Path::new(relative);
        if path.is_absolute()
            || path
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
            || relative.contains('\\')
        {
            return Err(StorageError::Invalid("invalid managed path".into()));
        }
        if !matches!(path.components().next(), Some(Component::Normal(name)) if name == "blobs" || name == "staging")
        {
            return Err(StorageError::Invalid("path outside managed trees".into()));
        }
        Ok(self.root.join(path))
    }

    pub fn blob_relative(hash: &str) -> Result<String, StorageError> {
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(StorageError::Invalid("invalid blob hash".into()));
        }
        Ok(format!("blobs/{}/{}/{hash}", &hash[..2], &hash[2..4]))
    }

    pub fn blob_path(&self, hash: &str) -> Result<PathBuf, StorageError> {
        self.path(&Self::blob_relative(hash)?)
    }

    pub async fn ensure_safe(&self, path: &Path) -> Result<(), StorageError> {
        let relative = path
            .strip_prefix(self.root())
            .map_err(|_| StorageError::Invalid("path outside storage".into()))?;
        let mut current = self.root().to_owned();
        for part in relative.components() {
            if !matches!(part, Component::Normal(_)) {
                return Err(StorageError::Invalid("unsafe managed component".into()));
            }
            current.push(part);
            match tokio::fs::symlink_metadata(&current).await {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    return Err(StorageError::Invalid("symlink in managed tree".into()));
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    pub async fn inspect(
        &self,
        package: PathBuf,
        set_id: u32,
    ) -> Result<Vec<(String, u64)>, StorageError> {
        self.ensure_safe(&package).await?;
        let limits = self.limits;
        let permit = self
            .blocking
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| StorageError::Unavailable)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            import::inspect(&package, set_id, limits)
        })
        .await?
    }

    pub async fn extract(
        &self,
        package: PathBuf,
        directory: PathBuf,
        set_id: u32,
    ) -> Result<ImportedPackage, StorageError> {
        self.ensure_safe(&package).await?;
        self.ensure_safe(&directory).await?;
        let limits = self.limits;
        let permit = self
            .blocking
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| StorageError::Unavailable)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            import::extract(&package, &directory, set_id, limits)
        })
        .await?
    }

    pub async fn remove_file(&self, relative: &str) -> Result<u64, StorageError> {
        let path = self.path(relative)?;
        self.ensure_safe(&path).await?;
        let metadata = match tokio::fs::symlink_metadata(&path).await {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error.into()),
        };
        if !metadata.is_file() {
            return Err(StorageError::Invalid(
                "cleanup target is not a regular file".into(),
            ));
        }
        // A hard-linked inode is not freed until its last link is removed.
        #[cfg(unix)]
        let released = if metadata.nlink() > 1 {
            0
        } else {
            metadata.len()
        };
        #[cfg(not(unix))]
        let released = metadata.len();
        // Cancellation must not release a deletion guard while an unlink is still pending.
        tokio::task::block_in_place(|| std::fs::remove_file(&path))?;
        Ok(released)
    }
}

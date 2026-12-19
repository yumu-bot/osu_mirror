use std::{
    io::Write,
    net::SocketAddr,
    path::{Path, PathBuf},
};

use serde::Deserialize;

const DEFAULTS: &str = r#"
[database]
max_connections = 64
timeout_seconds = 15

[log]
level = "info"
directory = "log"
console = true
file = true

[web]
listen = "127.0.0.1:3000"
body_limit = 1073741824
cors_origins = []
docs_path = "/docs"

[osu_api]
quota = 20
window_seconds = 3600
concurrency = 1
timeout_seconds = 30
retry_seconds = 60
max_attempts = 5
not_found_seconds = 900

[downloader]
concurrency = 16
requests_per_file = 4
timeout_seconds = 1800
max_attempts = 5
retry_seconds = 60
account_cooldown_seconds = 3600
shared_cooldown_seconds = 3600

[storage]
max_package_bytes = 1073741824
max_file_bytes = 1073741824
max_unpacked_bytes = 4294967296
max_files = 10000
max_compression_ratio = 200
layout_concurrency = 2
batch_count = 100
batch_bytes = 17179869184
cache_entries = 128

[scheduler]
poll_seconds = 5
lease_seconds = 120
max_queued = 10000
pending_seconds = [1800, 43200, 172800, 864000]
graveyard_seconds = [86400, 259200, 604800, 2592000]

[cleanup]
interval_seconds = 3600
grace_seconds = 86400
batch_size = 100
staging_seconds = 86400
reconcile_on_startup = false

[user_download]
cache_ttl_seconds = 180
cache_max_entries = 256
pack_max_bytes = 2147483648
max_beatmapset_pages = 20
max_beatmapsets = 1000
"#;

const REQUIRED_FIELDS: &[&str] = &[
    "database.url",
    "osu_api.client_id",
    "osu_api.client_secret",
    "storage.directory",
    "web.admin_token",
];

const TEMPLATE: &str = r#"# Fill the required values below, or provide OBD__SECTION__FIELD environment variables.
# Other settings use built-in defaults. Environment variables override this file.

[database]
url = ""

[osu_api]
client_id = 0
client_secret = ""

[storage]
directory = ""

[web]
admin_token = ""
"#;

#[derive(Deserialize)]
pub struct Config {
    pub database: DatabaseConfig,
    pub log: LogConfig,
    pub web: WebConfig,
    pub osu_api: OsuApiConfig,
    pub downloader: DownloadConfig,
    pub storage: StorageConfig,
    pub scheduler: SchedulerConfig,
    pub cleanup: CleanupConfig,
    pub user_download: UserDownloadConfig,
}

#[derive(Deserialize)]
pub struct DatabaseConfig {
    #[serde(default)]
    pub url: String,
    pub max_connections: u32,
    pub timeout_seconds: u64,
}

#[derive(Debug, Deserialize)]
pub struct LogConfig {
    pub level: String,
    pub directory: PathBuf,
    pub console: bool,
    pub file: bool,
}

#[derive(Deserialize)]
pub struct WebConfig {
    pub listen: SocketAddr,
    #[serde(default)]
    pub admin_token: String,
    pub body_limit: u64,
    pub cors_origins: Vec<String>,
    pub docs_path: String,
}

#[derive(Deserialize)]
pub struct OsuApiConfig {
    #[serde(default)]
    pub client_id: u64,
    #[serde(default)]
    pub client_secret: String,
    pub quota: u32,
    pub window_seconds: u64,
    pub concurrency: usize,
    pub timeout_seconds: u64,
    pub retry_seconds: u64,
    pub max_attempts: u32,
    pub not_found_seconds: u64,
}

#[derive(Debug, Deserialize)]
pub struct DownloadConfig {
    pub concurrency: usize,
    pub requests_per_file: usize,
    pub timeout_seconds: u64,
    pub max_attempts: u32,
    pub retry_seconds: u64,
    pub account_cooldown_seconds: u64,
    pub shared_cooldown_seconds: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StorageConfig {
    #[serde(default)]
    pub directory: PathBuf,
    pub max_package_bytes: u64,
    pub max_file_bytes: u64,
    pub max_unpacked_bytes: u64,
    pub max_files: usize,
    pub max_compression_ratio: u64,
    pub layout_concurrency: usize,
    pub batch_count: usize,
    pub batch_bytes: u64,
    pub cache_entries: usize,
}

#[derive(Debug, Deserialize)]
pub struct SchedulerConfig {
    pub poll_seconds: u64,
    pub lease_seconds: u64,
    pub max_queued: i64,
    pub pending_seconds: [u64; 4],
    pub graveyard_seconds: [u64; 4],
}

#[derive(Debug, Deserialize)]
pub struct CleanupConfig {
    pub interval_seconds: u64,
    pub grace_seconds: u64,
    pub batch_size: i64,
    pub staging_seconds: u64,
    #[serde(default)]
    pub reconcile_on_startup: bool,
}

/// 公开按用户下载 (BP / 作品) 的只读查询缓存, 分包与分页上限配置.
#[derive(Debug, Clone, Deserialize)]
pub struct UserDownloadConfig {
    /// 官方用户查询结果短时缓存有效期 (秒).
    pub cache_ttl_seconds: u64,
    /// 进程内用户解析缓存最大条目数.
    pub cache_max_entries: usize,
    /// 单个用户打包分卷的估算字节上限 (不得超过 `storage.batch_bytes`).
    pub pack_max_bytes: u64,
    /// 单次用户作品查询允许拉取的最大分页数.
    pub max_beatmapset_pages: usize,
    /// 单次用户作品查询允许收集的最大去重谱面集数量.
    pub max_beatmapsets: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("required environment variables are missing; configuration template created at {}", .0.display())]
    TemplateCreated(PathBuf),
    #[error("configuration file could not be inspected")]
    InspectFile(#[source] std::io::Error),
    #[error("configuration template could not be created")]
    CreateTemplate(#[source] std::io::Error),
    #[error("configuration could not be loaded or decoded")]
    Load,
    #[error("invalid configuration field: {0}")]
    Invalid(&'static str),
}

impl Config {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        let path = path.as_ref();
        let exists = match std::fs::metadata(path) {
            Ok(_) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(ConfigError::InspectFile(error)),
        };
        let mut builder = config::Config::builder()
            .add_source(config::File::from_str(DEFAULTS, config::FileFormat::Toml));
        if exists {
            builder = builder.add_source(config::File::from(path).required(true));
        }
        let settings = builder
            .add_source(
                config::Environment::with_prefix("OBD")
                    .prefix_separator("__")
                    .separator("__")
                    .try_parsing(true)
                    .list_separator(",")
                    .with_list_parse_key("web.cors_origins")
                    .with_list_parse_key("scheduler.pending_seconds")
                    .with_list_parse_key("scheduler.graveyard_seconds"),
            )
            .build()
            .map_err(|_| ConfigError::Load)?;
        if !exists
            && REQUIRED_FIELDS
                .iter()
                .any(|field| settings.get::<serde_json::Value>(field).is_err())
        {
            let mut template = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .map_err(ConfigError::CreateTemplate)?;
            template
                .write_all(TEMPLATE.as_bytes())
                .map_err(ConfigError::CreateTemplate)?;
            template.sync_all().map_err(ConfigError::CreateTemplate)?;
            return Err(ConfigError::TemplateCreated(path.to_owned()));
        }
        let value: Self = settings.try_deserialize().map_err(|_| ConfigError::Load)?;
        value.validate()?;
        Ok(value)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        let require = |ok, field| {
            if ok {
                Ok(())
            } else {
                Err(ConfigError::Invalid(field))
            }
        };
        require(
            self.database.url.starts_with("postgres://")
                || self.database.url.starts_with("postgresql://"),
            "database.url",
        )?;
        require(
            self.database.max_connections > 0 && self.database.timeout_seconds > 0,
            "database.pool",
        )?;
        require(
            !self.log.level.trim().is_empty() && (self.log.console || self.log.file),
            "log",
        )?;
        require(
            self.web.admin_token.chars().count() >= 1 && self.web.body_limit > 0,
            "web.admin_token/body_limit",
        )?;
        require(
            self.web.docs_path.starts_with('/') && !self.web.docs_path.contains(['?', '#']),
            "web.docs_path",
        )?;
        for origin in &self.web.cors_origins {
            let url = reqwest::Url::parse(origin)
                .map_err(|_| ConfigError::Invalid("web.cors_origins"))?;
            require(
                matches!(url.scheme(), "http" | "https")
                    && url.host_str().is_some()
                    && url.path() == "/"
                    && url.query().is_none()
                    && url.fragment().is_none()
                    && url.username().is_empty()
                    && url.password().is_none(),
                "web.cors_origins",
            )?;
        }
        require(
            self.osu_api.client_id > 0 && !self.osu_api.client_secret.trim().is_empty(),
            "osu_api.credentials",
        )?;
        require(
            self.osu_api.quota > 0
                && self.osu_api.window_seconds > 0
                && self.osu_api.concurrency > 0
                && self.osu_api.timeout_seconds > 0
                && self.osu_api.retry_seconds > 0
                && self.osu_api.max_attempts > 0
                && self.osu_api.not_found_seconds > 0,
            "osu_api.limits",
        )?;
        require(
            self.downloader.concurrency > 0
                && self.downloader.requests_per_file > 0
                && self.downloader.timeout_seconds > 0
                && self.downloader.max_attempts > 0
                && self.downloader.retry_seconds > 0
                && self.downloader.account_cooldown_seconds > 0
                && self.downloader.shared_cooldown_seconds > 0,
            "downloader",
        )?;
        let s = &self.storage;
        require(
            s.max_package_bytes > 0
                && s.max_file_bytes > 0
                && s.max_unpacked_bytes >= s.max_file_bytes
                && s.max_files > 0
                && s.max_compression_ratio > 0
                && s.layout_concurrency > 0
                && s.batch_count > 0
                && s.batch_bytes > 0
                && s.cache_entries > 0,
            "storage.limits",
        )?;
        require(
            self.scheduler.poll_seconds > 0
                && self.scheduler.lease_seconds >= 30
                && self.scheduler.max_queued > 0
                && self
                    .scheduler
                    .pending_seconds
                    .iter()
                    .chain(&self.scheduler.graveyard_seconds)
                    .all(|v| *v > 0),
            "scheduler",
        )?;
        require(
            self.cleanup.interval_seconds > 0
                && self.cleanup.grace_seconds > 0
                && self.cleanup.batch_size > 0
                && self.cleanup.staging_seconds >= self.scheduler.lease_seconds,
            "cleanup",
        )?;
        let u = &self.user_download;
        require(
            u.cache_ttl_seconds > 0
                && u.cache_ttl_seconds <= 86400
                && u.cache_max_entries > 0
                && u.cache_max_entries <= 10_000
                && u.pack_max_bytes > 0
                && u.pack_max_bytes <= s.batch_bytes
                && u.max_beatmapset_pages > 0
                && u.max_beatmapset_pages <= 200
                && u.max_beatmapsets > 0
                && u.max_beatmapsets <= 10_000,
            "user_download",
        )?;
        for (path, field) in [
            (&s.directory, "storage.directory"),
            (&self.log.directory, "log.directory"),
        ] {
            require(
                !path.as_os_str().is_empty()
                    && path != Path::new("/")
                    && !path
                        .components()
                        .any(|p| matches!(p, std::path::Component::ParentDir)),
                field,
            )?;
            if path.exists() {
                require(path.is_dir(), field)?;
            }
        }
        require(
            s.directory != self.log.directory
                && !self.log.directory.starts_with(&s.directory)
                && !s.directory.starts_with(&self.log.directory),
            "storage/log.directory",
        )?;
        require(
            [
                self.database.timeout_seconds,
                self.osu_api.window_seconds,
                self.osu_api.timeout_seconds,
                self.osu_api.retry_seconds,
                self.osu_api.not_found_seconds,
                self.downloader.timeout_seconds,
                self.downloader.retry_seconds,
                self.downloader.account_cooldown_seconds,
                self.downloader.shared_cooldown_seconds,
                self.scheduler.poll_seconds,
                self.scheduler.lease_seconds,
                self.cleanup.interval_seconds,
                self.cleanup.grace_seconds,
                self.cleanup.staging_seconds,
            ]
            .iter()
            .chain(self.scheduler.pending_seconds.iter())
            .chain(self.scheduler.graveyard_seconds.iter())
            .all(|v| *v <= 366 * 86400),
            "duration.range",
        )?;
        require(
            self.osu_api.concurrency <= 20
                && self.downloader.concurrency <= 1024
                && self.downloader.requests_per_file <= 1024
                && s.layout_concurrency <= 1024,
            "concurrency.range",
        )?;
        require(
            self.osu_api.max_attempts <= i32::MAX as u32
                && self.downloader.max_attempts <= i32::MAX as u32,
            "attempts.range",
        )?;
        require(
            s.max_package_bytes <= i64::MAX as u64
                && s.max_unpacked_bytes <= i64::MAX as u64
                && s.batch_bytes <= i64::MAX as u64,
            "storage.integer_range",
        )?;
        Ok(())
    }
}

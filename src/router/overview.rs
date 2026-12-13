use std::{
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use axum::{
    Json,
    extract::{Path, Query, State},
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};

use super::{
    AppState,
    error::WebError,
    model::{ErrorBody, MissingReason},
};

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 200;
const DASHBOARD_TTL: Duration = Duration::from_secs(5);
const DOWNLOAD_WINDOW_HOURS: i64 = 24;
const BLOB_STATUSES: [&str; 5] = ["pending", "present", "deleting", "deleted", "error"];
const MANAGED_STATUSES: [&str; 5] = ["planned", "present", "deleting", "deleted", "error"];
const MANAGED_CATEGORIES: [&str; 5] = ["staging", "download", "extract", "orphan", "other"];
const REFERENCE_KINDS: [&str; 3] = ["files", "beatmaps", "jobs"];
const DEFAULT_REFERENCE_KIND: &str = "files";

/// 注册本模块完整的 `/api/admin` 路径.
///
/// 鉴权由父路由统一挂载; 所有操作只读 OpenAPI 均声明 Bearer.
pub(super) fn router() -> OpenApiRouter<super::AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_dashboard))
        .routes(routes!(get_storage_stats))
        .routes(routes!(get_download_stats))
        .routes(routes!(get_job_stats))
        .routes(routes!(get_api_stats))
        .routes(routes!(list_blobs))
        .routes(routes!(get_blob))
        .routes(routes!(get_blob_references))
        .routes(routes!(list_managed_files))
        .routes(routes!(get_managed_file))
        .routes(routes!(preview_cleanup))
}

fn pool(state: &AppState) -> &sqlx::PgPool {
    &state.jobs.mirror.db.pool
}

fn ensure_allowed(value: Option<&str>, allowed: &[&str], field: &str) -> Result<(), WebError> {
    if let Some(value) = value
        && !allowed.contains(&value)
    {
        return Err(WebError::BadRequest(format!("invalid {field}")));
    }
    Ok(())
}

fn resolve_limit(limit: Option<u32>) -> Result<u32, WebError> {
    let limit = limit.unwrap_or(DEFAULT_LIMIT);
    if limit == 0 {
        return Err(WebError::BadRequest("limit must be positive".into()));
    }
    Ok(limit.min(MAX_LIMIT))
}

fn resolve_id_cursor(cursor: Option<&str>) -> Result<Option<i64>, WebError> {
    cursor
        .map(|value| {
            value
                .parse::<i64>()
                .map_err(|_| WebError::BadRequest("invalid cursor".into()))
        })
        .transpose()
}

enum ReferenceCursor {
    Id(i64),
    Job { job_id: i64, ref_kind: String },
}

fn resolve_reference_cursor(
    kind: &str,
    cursor: Option<&str>,
) -> Result<Option<ReferenceCursor>, WebError> {
    let Some(cursor) = cursor else {
        return Ok(None);
    };
    if kind == "jobs" {
        let (job_id, ref_kind) = cursor
            .split_once(':')
            .ok_or_else(|| WebError::BadRequest("invalid cursor".into()))?;
        let job_id = job_id
            .parse::<i64>()
            .map_err(|_| WebError::BadRequest("invalid cursor".into()))?;
        if !matches!(ref_kind, "import" | "pack" | "read") {
            return Err(WebError::BadRequest("invalid cursor".into()));
        }
        Ok(Some(ReferenceCursor::Job {
            job_id,
            ref_kind: ref_kind.to_owned(),
        }))
    } else {
        Ok(resolve_id_cursor(Some(cursor))?.map(ReferenceCursor::Id))
    }
}

fn validate_blob_hash(hash: &str) -> Result<(), WebError> {
    if hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(())
    } else {
        Err(WebError::BadRequest("invalid blob hash".into()))
    }
}

// ---------------------------------------------------------------------------
// Dashboard
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct OverviewPagination {
    pub limit: u32,
    pub has_more: bool,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct BeatmapsetOverview {
    pub total: i64,
    pub ready: i64,
    pub pending: i64,
    pub disabled: i64,
    pub update_enabled: i64,
    pub official: i64,
    pub upload: i64,
    pub due_checks: i64,
    pub last_updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct JobKindStats {
    pub kind: String,
    pub total: i64,
    pub queued: i64,
    pub running: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub cancelled: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct JobStats {
    pub generated_at: DateTime<Utc>,
    pub total: i64,
    pub queued: i64,
    pub running: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub cancelled: i64,
    pub oldest_queued_at: Option<DateTime<Utc>>,
    pub oldest_running_at: Option<DateTime<Utc>>,
    pub by_kind: Vec<JobKindStats>,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct AccountOverview {
    pub total: i64,
    pub enabled: i64,
    pub with_session: i64,
    pub cooling_down: i64,
    pub exhausted: i64,
    pub daily_capacity: i64,
    pub used_24h: i64,
    pub remaining_24h: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DownloadStats {
    pub generated_at: DateTime<Utc>,
    pub window_hours: u32,
    pub events_total: i64,
    pub reserved: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub not_sent: i64,
    pub unknown: i64,
    pub bytes_succeeded: i64,
    pub next_available_at: Option<DateTime<Utc>>,
    pub ip_cooldown_until: Option<DateTime<Utc>>,
    /// 账号额度聚合; 单个账号明细请使用分页的 `/api/admin/accounts`.
    pub accounts: AccountOverview,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct BlobStorageStats {
    pub total: i64,
    pub pending: i64,
    pub present: i64,
    pub deleting: i64,
    pub deleted: i64,
    pub error: i64,
    pub bytes_present: i64,
    pub bytes_pending_or_error: i64,
    pub unreferenced: i64,
    pub bytes_unreferenced: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct ManagedStorageStats {
    pub total: i64,
    pub planned: i64,
    pub present: i64,
    pub deleting: i64,
    pub deleted: i64,
    pub error: i64,
    pub active: i64,
    pub expired: i64,
    pub bytes_present: i64,
    pub bytes_expired: i64,
    pub unknown_size: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct ReferenceStorageStats {
    pub files: i64,
    pub file_bytes: i64,
    pub beatmaps: i64,
    pub referenced_blobs: i64,
    pub referenced_blob_bytes: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct StorageStats {
    pub generated_at: DateTime<Utc>,
    pub blobs: BlobStorageStats,
    pub managed_files: ManagedStorageStats,
    pub references: ReferenceStorageStats,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct ApiEventStats {
    pub total: i64,
    /// 计入滑动窗口额度的请求数 (not_sent 不占额度).
    pub counted: i64,
    pub reserved: i64,
    pub sent: i64,
    pub failed: i64,
    pub not_sent: i64,
    pub unknown: i64,
    pub background: i64,
    pub admin: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct ApiQueryStats {
    pub total: i64,
    pub queued: i64,
    pub running: i64,
    pub done: i64,
    pub failed: i64,
    pub cancelled: i64,
    pub known_missing: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ApiStats {
    pub generated_at: DateTime<Utc>,
    pub window_seconds: u64,
    pub quota: i64,
    pub counted: i64,
    pub remaining: i64,
    pub cooldown_until: Option<DateTime<Utc>>,
    pub events: ApiEventStats,
    pub queries: ApiQueryStats,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Dashboard {
    pub generated_at: DateTime<Utc>,
    pub cache_ttl_seconds: u64,
    pub beatmapsets: BeatmapsetOverview,
    pub jobs: JobStats,
    pub accounts: AccountOverview,
    pub downloads: DownloadStats,
    pub storage: StorageStats,
}

struct CachedDashboard {
    dashboard: Dashboard,
    stored_at: Instant,
}

static DASHBOARD_CACHE: OnceLock<Mutex<Option<CachedDashboard>>> = OnceLock::new();

fn dashboard_cache() -> &'static Mutex<Option<CachedDashboard>> {
    DASHBOARD_CACHE.get_or_init(|| Mutex::new(None))
}

fn cached_dashboard() -> Option<Dashboard> {
    let cache = dashboard_cache()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let cached = cache.as_ref()?;
    (cached.stored_at.elapsed() < DASHBOARD_TTL).then(|| cached.dashboard.clone())
}

fn store_dashboard(dashboard: &Dashboard) {
    let mut cache = dashboard_cache()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    *cache = Some(CachedDashboard {
        dashboard: dashboard.clone(),
        stored_at: Instant::now(),
    });
}

// ---------------------------------------------------------------------------
// List / detail models
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct BlobInfo {
    pub hash: String,
    pub size: i64,
    pub crc32: i64,
    pub status: String,
    pub unreferenced_since: Option<DateTime<Utc>>,
    pub deleted_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    /// 当前 `beatmapset_files` 引用数.
    pub file_refs: i64,
    /// 当前 active `beatmaps` 引用数.
    pub beatmap_refs: i64,
    /// 未过期的任务级临时引用数.
    pub job_refs: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BlobPage {
    pub items: Vec<BlobInfo>,
    pub pagination: OverviewPagination,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BlobReferenceItem {
    /// 引用种类: files / beatmaps / jobs.
    pub kind: String,
    /// 文件 id, 谱面 id 或任务 id, 同时作为数字游标.
    pub id: i64,
    pub set_id: Option<i64>,
    pub official_set_id: Option<i64>,
    pub path: Option<String>,
    pub size: Option<i64>,
    pub role: Option<String>,
    pub beatmap_id: Option<i64>,
    pub difficulty: Option<String>,
    pub active: Option<bool>,
    /// job_blob_refs.kind: import / pack / read.
    pub ref_kind: Option<String>,
    pub job_kind: Option<String>,
    pub job_state: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    /// 任务引用未过期时才阻止 GC.
    pub blocking: Option<bool>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BlobReferencePage {
    pub hash: String,
    /// 本次筛选的引用种类: files / beatmaps / jobs.
    pub kind: String,
    pub items: Vec<BlobReferenceItem>,
    pub pagination: OverviewPagination,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct ManagedFileInfo {
    pub id: i64,
    pub rel_path: String,
    pub category: String,
    pub owner_job_id: Option<i64>,
    pub status: String,
    pub size: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub deleted_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ManagedFilePage {
    pub items: Vec<ManagedFileInfo>,
    pub pagination: OverviewPagination,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct JobSummary {
    pub id: i64,
    pub kind: String,
    pub state: String,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ManagedFileDetail {
    pub file: ManagedFileInfo,
    pub owner_job: Option<JobSummary>,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct BlobCleanupPreview {
    pub candidates: i64,
    pub bytes: i64,
    pub blocked_current: i64,
    pub blocked_job: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct ManagedCleanupPreview {
    pub candidates: i64,
    pub bytes: i64,
    pub unknown_size: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CleanupPreview {
    /// 该接口只读, 不改变任何档案状态.
    pub dry_run: bool,
    pub generated_at: DateTime<Utc>,
    pub grace_seconds: u64,
    pub staging_seconds: u64,
    pub batch_size: i64,
    pub total_candidates: i64,
    pub total_bytes: i64,
    pub blobs: BlobCleanupPreview,
    pub managed_files: ManagedCleanupPreview,
}

// ---------------------------------------------------------------------------
// Query parameters
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, IntoParams)]
pub struct BlobListQuery {
    /// 上一页最后一项的 hash, 结果按 hash 倒序.
    pub cursor: Option<String>,
    /// 每页数量, 默认 50, 最大 200.
    pub limit: Option<u32>,
    /// 可选状态: pending / present / deleting / deleted / error.
    pub status: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct BlobReferenceQuery {
    /// 引用种类: files / beatmaps / jobs, 默认 files.
    pub kind: Option<String>,
    /// 上一页最后一项: files/beatmaps 为 id, jobs 为 job_id:ref_kind.
    pub cursor: Option<String>,
    /// 每页数量, 默认 50, 最大 200.
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ManagedFileListQuery {
    /// 上一页最后一项的 id, 结果按 id 倒序.
    pub cursor: Option<String>,
    /// 每页数量, 默认 50, 最大 200.
    pub limit: Option<u32>,
    /// 可选状态: planned / present / deleting / deleted / error.
    pub status: Option<String>,
    /// 可选分类: staging / download / extract / orphan / other.
    pub category: Option<String>,
}

// ---------------------------------------------------------------------------
// Aggregate loaders
// ---------------------------------------------------------------------------

async fn load_beatmapset_overview(state: &AppState) -> Result<BeatmapsetOverview, WebError> {
    let row = sqlx::query_as::<_, BeatmapsetOverview>(
        r#"
        SELECT
            count(*) AS total,
            count(*) FILTER (WHERE ready AND disabled_at IS NULL) AS ready,
            count(*) FILTER (WHERE NOT ready AND disabled_at IS NULL) AS pending,
            count(*) FILTER (WHERE disabled_at IS NOT NULL) AS disabled,
            count(*) FILTER (WHERE update_enabled AND disabled_at IS NULL) AS update_enabled,
            count(*) FILTER (WHERE source = 'official') AS official,
            count(*) FILTER (WHERE source = 'upload') AS upload,
            count(*) FILTER (
                WHERE update_enabled
                  AND ready
                  AND disabled_at IS NULL
                  AND next_check_at IS NOT NULL
                  AND next_check_at <= now()
            ) AS due_checks,
            max(last_updated) AS last_updated_at
        FROM beatmapsets
        "#,
    )
    .fetch_one(pool(state))
    .await?;
    Ok(row)
}

async fn load_job_stats(state: &AppState) -> Result<JobStats, WebError> {
    let totals = sqlx::query_as::<_, JobTotals>(
        r#"
        SELECT
            count(*) AS total,
            count(*) FILTER (WHERE state = 'queued') AS queued,
            count(*) FILTER (WHERE state = 'running') AS running,
            count(*) FILTER (WHERE state = 'succeeded') AS succeeded,
            count(*) FILTER (WHERE state = 'failed') AS failed,
            count(*) FILTER (WHERE state = 'cancelled') AS cancelled,
            min(run_after) FILTER (WHERE state = 'queued') AS oldest_queued_at,
            min(started_at) FILTER (WHERE state = 'running') AS oldest_running_at
        FROM jobs
        "#,
    )
    .fetch_one(pool(state))
    .await?;
    let by_kind = sqlx::query_as::<_, JobKindStats>(
        r#"
        SELECT
            kind,
            count(*) AS total,
            count(*) FILTER (WHERE state = 'queued') AS queued,
            count(*) FILTER (WHERE state = 'running') AS running,
            count(*) FILTER (WHERE state = 'succeeded') AS succeeded,
            count(*) FILTER (WHERE state = 'failed') AS failed,
            count(*) FILTER (WHERE state = 'cancelled') AS cancelled
        FROM jobs
        GROUP BY kind
        ORDER BY kind
        "#,
    )
    .fetch_all(pool(state))
    .await?;
    Ok(JobStats {
        generated_at: Utc::now(),
        total: totals.total,
        queued: totals.queued,
        running: totals.running,
        succeeded: totals.succeeded,
        failed: totals.failed,
        cancelled: totals.cancelled,
        oldest_queued_at: totals.oldest_queued_at,
        oldest_running_at: totals.oldest_running_at,
        by_kind,
    })
}

async fn load_account_overview(
    state: &AppState,
    cutoff: DateTime<Utc>,
) -> Result<AccountOverview, WebError> {
    let row = sqlx::query_as::<_, AccountOverview>(
        r#"
        WITH account_usage AS (
            SELECT
                e.account_id,
                count(*) FILTER (
                    WHERE e.reserved_at > $1 AND e.state <> 'not_sent'
                ) AS used
            FROM account_download_events e
            GROUP BY e.account_id
        )
        SELECT
            count(*) AS total,
            count(*) FILTER (WHERE a.enabled) AS enabled,
            count(*) FILTER (
                WHERE a.osu_session IS NOT NULL AND octet_length(a.osu_session) > 0
            ) AS with_session,
            count(*) FILTER (
                WHERE a.cooldown_until IS NOT NULL AND a.cooldown_until > now()
            ) AS cooling_down,
            count(*) FILTER (
                WHERE a.enabled
                  AND a.osu_session IS NOT NULL
                  AND octet_length(a.osu_session) > 0
                  AND (a.cooldown_until IS NULL OR a.cooldown_until <= now())
                  AND COALESCE(u.used, 0) >= a.daily_limit
            ) AS exhausted,
            COALESCE(sum(a.daily_limit) FILTER (
                WHERE a.enabled
                  AND a.osu_session IS NOT NULL
                  AND octet_length(a.osu_session) > 0
            ), 0)::bigint AS daily_capacity,
            COALESCE(sum(u.used) FILTER (
                WHERE a.enabled
                  AND a.osu_session IS NOT NULL
                  AND octet_length(a.osu_session) > 0
            ), 0)::bigint AS used_24h,
            GREATEST(
                COALESCE(sum(a.daily_limit) FILTER (
                    WHERE a.enabled
                      AND a.osu_session IS NOT NULL
                      AND octet_length(a.osu_session) > 0
                ), 0) - COALESCE(sum(u.used) FILTER (
                    WHERE a.enabled
                      AND a.osu_session IS NOT NULL
                      AND octet_length(a.osu_session) > 0
                ), 0),
                0
            )::bigint AS remaining_24h
        FROM download_accounts a
        LEFT JOIN account_usage u ON u.account_id = a.id
        "#,
    )
    .bind(cutoff)
    .fetch_one(pool(state))
    .await?;
    Ok(row)
}

async fn load_download_totals(
    state: &AppState,
    cutoff: DateTime<Utc>,
) -> Result<DownloadTotals, WebError> {
    let totals = sqlx::query_as::<_, DownloadTotals>(
        r#"
        SELECT
            count(*) AS events_total,
            count(*) FILTER (WHERE state = 'reserved') AS reserved,
            count(*) FILTER (WHERE state = 'succeeded') AS succeeded,
            count(*) FILTER (WHERE state = 'failed') AS failed,
            count(*) FILTER (WHERE state = 'not_sent') AS not_sent,
            count(*) FILTER (WHERE state = 'unknown') AS unknown,
            COALESCE(sum(bytes) FILTER (WHERE state = 'succeeded'), 0)::bigint AS bytes_succeeded
        FROM account_download_events
        WHERE reserved_at > $1
        "#,
    )
    .bind(cutoff)
    .fetch_one(pool(state))
    .await?;
    Ok(totals)
}

async fn load_download_stats(
    state: &AppState,
    cutoff: DateTime<Utc>,
) -> Result<DownloadStats, WebError> {
    let (totals, accounts) = tokio::try_join!(
        load_download_totals(state, cutoff),
        load_account_overview(state, cutoff),
    )?;
    let db = &state.jobs.mirror.db;
    let next_available_at = db.next_download_at().await?;
    let now = Utc::now();
    let ip_cooldown_until = match db.service_cooldown_until("ip").await? {
        Some(until) if until > now => Some(until),
        _ => None,
    };
    Ok(DownloadStats {
        generated_at: Utc::now(),
        window_hours: DOWNLOAD_WINDOW_HOURS as u32,
        events_total: totals.events_total,
        reserved: totals.reserved,
        succeeded: totals.succeeded,
        failed: totals.failed,
        not_sent: totals.not_sent,
        unknown: totals.unknown,
        bytes_succeeded: totals.bytes_succeeded,
        next_available_at,
        ip_cooldown_until,
        accounts,
    })
}

async fn load_storage_stats(state: &AppState) -> Result<StorageStats, WebError> {
    let blobs = sqlx::query_as::<_, BlobStorageStats>(
        r#"
        SELECT
            count(*) AS total,
            count(*) FILTER (WHERE status = 'pending') AS pending,
            count(*) FILTER (WHERE status = 'present') AS present,
            count(*) FILTER (WHERE status = 'deleting') AS deleting,
            count(*) FILTER (WHERE status = 'deleted') AS deleted,
            count(*) FILTER (WHERE status = 'error') AS error,
            COALESCE(sum(size) FILTER (WHERE status = 'present'), 0)::bigint AS bytes_present,
            COALESCE(sum(size) FILTER (WHERE status IN ('pending', 'error')), 0)::bigint
                AS bytes_pending_or_error,
            count(*) FILTER (
                WHERE status = 'present' AND unreferenced_since IS NOT NULL
            ) AS unreferenced,
            COALESCE(sum(size) FILTER (
                WHERE status = 'present' AND unreferenced_since IS NOT NULL
            ), 0)::bigint AS bytes_unreferenced
        FROM blobs
        "#,
    )
    .fetch_one(pool(state))
    .await?;
    let managed = sqlx::query_as::<_, ManagedStorageStats>(
        r#"
        SELECT
            count(*) AS total,
            count(*) FILTER (WHERE status = 'planned') AS planned,
            count(*) FILTER (WHERE status = 'present') AS present,
            count(*) FILTER (WHERE status = 'deleting') AS deleting,
            count(*) FILTER (WHERE status = 'deleted') AS deleted,
            count(*) FILTER (WHERE status = 'error') AS error,
            count(*) FILTER (WHERE status IN ('planned', 'present', 'deleting')) AS active,
            count(*) FILTER (
                WHERE status IN ('planned', 'present', 'deleting')
                  AND expires_at IS NOT NULL
                  AND expires_at < now()
            ) AS expired,
            COALESCE(sum(size) FILTER (WHERE status = 'present'), 0)::bigint AS bytes_present,
            COALESCE(sum(size) FILTER (
                WHERE status IN ('planned', 'present', 'deleting')
                  AND expires_at IS NOT NULL
                  AND expires_at < now()
            ), 0)::bigint AS bytes_expired,
            count(*) FILTER (
                WHERE status IN ('planned', 'present', 'deleting')
                  AND expires_at IS NOT NULL
                  AND expires_at < now()
                  AND size IS NULL
            ) AS unknown_size
        FROM managed_files
        "#,
    )
    .fetch_one(pool(state))
    .await?;
    let references = sqlx::query_as::<_, ReferenceStorageStats>(
        r#"
        SELECT
            (SELECT count(*) FROM beatmapset_files) AS files,
            (SELECT COALESCE(sum(size), 0)::bigint FROM beatmapset_files) AS file_bytes,
            (SELECT count(*) FROM beatmaps WHERE active) AS beatmaps,
            (
                SELECT count(*) FROM blobs b
                WHERE b.status = 'present'
                  AND (
                      EXISTS (SELECT 1 FROM beatmapset_files f WHERE f.blob_hash = b.hash)
                      OR EXISTS (
                          SELECT 1 FROM beatmaps m
                          WHERE m.osu_blob_hash = b.hash AND m.active
                      )
                  )
            ) AS referenced_blobs,
            (
                SELECT COALESCE(sum(b.size), 0)::bigint FROM blobs b
                WHERE b.status = 'present'
                  AND (
                      EXISTS (SELECT 1 FROM beatmapset_files f WHERE f.blob_hash = b.hash)
                      OR EXISTS (
                          SELECT 1 FROM beatmaps m
                          WHERE m.osu_blob_hash = b.hash AND m.active
                      )
                  )
            ) AS referenced_blob_bytes
        "#,
    )
    .fetch_one(pool(state))
    .await?;
    Ok(StorageStats {
        generated_at: Utc::now(),
        blobs,
        managed_files: managed,
        references,
    })
}

async fn load_api_stats(state: &AppState) -> Result<ApiStats, WebError> {
    let config = &state.jobs.config.osu_api;
    let window_seconds = config.window_seconds;
    let cutoff = Utc::now() - ChronoDuration::seconds(window_seconds as i64);
    let events = sqlx::query_as::<_, ApiEventStats>(
        r#"
        SELECT
            count(*) AS total,
            count(*) FILTER (WHERE state <> 'not_sent') AS counted,
            count(*) FILTER (WHERE state = 'reserved') AS reserved,
            count(*) FILTER (WHERE state = 'sent') AS sent,
            count(*) FILTER (WHERE state = 'failed') AS failed,
            count(*) FILTER (WHERE state = 'not_sent') AS not_sent,
            count(*) FILTER (WHERE state = 'unknown') AS unknown,
            count(*) FILTER (WHERE source = 'background') AS background,
            count(*) FILTER (WHERE source = 'admin') AS admin
        FROM api_request_events
        WHERE reserved_at > $1
        "#,
    )
    .bind(cutoff)
    .fetch_one(pool(state))
    .await?;
    let queries = sqlx::query_as::<_, ApiQueryStats>(
        r#"
        SELECT
            count(*) AS total,
            count(*) FILTER (WHERE state = 'queued') AS queued,
            count(*) FILTER (WHERE state = 'running') AS running,
            count(*) FILTER (WHERE state = 'done') AS done,
            count(*) FILTER (WHERE state = 'failed') AS failed,
            count(*) FILTER (WHERE state = 'cancelled') AS cancelled,
            count(*) FILTER (
                WHERE known_missing_until IS NOT NULL AND known_missing_until > now()
            ) AS known_missing
        FROM api_queries
        "#,
    )
    .fetch_one(pool(state))
    .await?;
    let db = &state.jobs.mirror.db;
    let now = Utc::now();
    let cooldown_until = match db.service_cooldown_until("api").await? {
        Some(until) if until > now => Some(until),
        _ => None,
    };
    let quota = i64::from(config.quota);
    Ok(ApiStats {
        generated_at: Utc::now(),
        window_seconds,
        quota,
        counted: events.counted,
        remaining: (quota - events.counted).max(0),
        cooldown_until,
        events,
        queries,
    })
}

// ---------------------------------------------------------------------------
// Detail loaders
// ---------------------------------------------------------------------------

async fn load_blob_info(state: &AppState, hash: &str) -> Result<Option<BlobInfo>, WebError> {
    let row = sqlx::query_as::<_, BlobInfo>(
        r#"
        SELECT
            b.hash,
            b.size,
            b.crc32,
            b.status,
            b.unreferenced_since,
            b.deleted_at,
            b.last_error,
            b.created_at,
            (
                SELECT count(*) FROM beatmapset_files f WHERE f.blob_hash = b.hash
            ) AS file_refs,
            (
                SELECT count(*) FROM beatmaps m
                WHERE m.osu_blob_hash = b.hash AND m.active
            ) AS beatmap_refs,
            (
                SELECT count(*) FROM job_blob_refs r
                WHERE r.blob_hash = b.hash AND r.expires_at > now()
            ) AS job_refs
        FROM blobs b
        WHERE b.hash = $1
        "#,
    )
    .bind(hash)
    .fetch_optional(pool(state))
    .await?;
    Ok(row)
}

async fn load_blob_reference_page(
    state: &AppState,
    hash: &str,
    kind: &str,
    cursor: Option<ReferenceCursor>,
    limit: u32,
) -> Result<Option<BlobReferencePage>, WebError> {
    let exists =
        sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM blobs WHERE hash = $1)")
            .bind(hash)
            .fetch_one(pool(state))
            .await?;
    if !exists {
        return Ok(None);
    }

    let (id_cursor, job_cursor, ref_kind_cursor) = match (kind, cursor) {
        ("files" | "beatmaps", None) | ("jobs", None) => (None, None, None),
        ("files" | "beatmaps", Some(ReferenceCursor::Id(id))) => (Some(id), None, None),
        ("jobs", Some(ReferenceCursor::Job { job_id, ref_kind })) => {
            (None, Some(job_id), Some(ref_kind))
        }
        _ => return Err(WebError::BadRequest("invalid cursor".into())),
    };

    let fetch = i64::from(limit) + 1;
    let mut items: Vec<BlobReferenceItem> = match kind {
        "files" => {
            let rows = sqlx::query_as::<_, BlobFileReferenceRow>(
                r#"
                SELECT f.id, f.set_id, s.official_set_id, f.path, f.size, f.role
                FROM beatmapset_files f
                JOIN beatmapsets s ON s.id = f.set_id
                WHERE f.blob_hash = $1
                  AND ($2::bigint IS NULL OR f.id < $2)
                ORDER BY f.id DESC
                LIMIT $3
                "#,
            )
            .bind(hash)
            .bind(id_cursor)
            .bind(fetch)
            .fetch_all(pool(state))
            .await?;
            rows.into_iter().map(file_reference_item).collect()
        }
        "beatmaps" => {
            let rows = sqlx::query_as::<_, BlobBeatmapReferenceRow>(
                r#"
                SELECT m.id, m.set_id, s.official_set_id, m.beatmap_id, m.difficulty, m.active
                FROM beatmaps m
                JOIN beatmapsets s ON s.id = m.set_id
                WHERE m.osu_blob_hash = $1
                  AND ($2::bigint IS NULL OR m.id < $2)
                ORDER BY m.id DESC
                LIMIT $3
                "#,
            )
            .bind(hash)
            .bind(id_cursor)
            .bind(fetch)
            .fetch_all(pool(state))
            .await?;
            rows.into_iter().map(beatmap_reference_item).collect()
        }
        "jobs" => {
            let rows = sqlx::query_as::<_, BlobJobReferenceRow>(
                r#"
                SELECT
                    r.job_id,
                    r.kind AS ref_kind,
                    j.kind AS job_kind,
                    j.state AS job_state,
                    r.expires_at,
                    (r.expires_at > now()) AS blocking
                FROM job_blob_refs r
                LEFT JOIN jobs j ON j.id = r.job_id
                WHERE r.blob_hash = $1
                  AND (
                      $2::bigint IS NULL
                      OR r.job_id < $2
                      OR (r.job_id = $2 AND r.kind < $3)
                  )
                ORDER BY r.job_id DESC, r.kind DESC
                LIMIT $4
                "#,
            )
            .bind(hash)
            .bind(job_cursor)
            .bind(ref_kind_cursor.as_deref())
            .bind(fetch)
            .fetch_all(pool(state))
            .await?;
            rows.into_iter().map(job_reference_item).collect()
        }
        _ => return Err(WebError::BadRequest("invalid kind".into())),
    };

    let has_more = items.len() > limit as usize;
    if has_more {
        items.truncate(limit as usize);
    }
    let next_cursor = if has_more {
        match kind {
            "jobs" => items.last().and_then(|item| {
                item.ref_kind
                    .as_ref()
                    .map(|ref_kind| format!("{}:{}", item.id, ref_kind))
            }),
            _ => items.last().map(|item| item.id.to_string()),
        }
    } else {
        None
    };
    Ok(Some(BlobReferencePage {
        hash: hash.to_owned(),
        kind: kind.to_owned(),
        items,
        pagination: OverviewPagination {
            limit,
            has_more,
            next_cursor,
        },
    }))
}

fn file_reference_item(row: BlobFileReferenceRow) -> BlobReferenceItem {
    BlobReferenceItem {
        kind: "files".into(),
        id: row.id,
        set_id: Some(row.set_id),
        official_set_id: Some(row.official_set_id),
        path: Some(row.path),
        size: Some(row.size),
        role: Some(row.role),
        beatmap_id: None,
        difficulty: None,
        active: None,
        ref_kind: None,
        job_kind: None,
        job_state: None,
        expires_at: None,
        blocking: None,
    }
}

fn beatmap_reference_item(row: BlobBeatmapReferenceRow) -> BlobReferenceItem {
    BlobReferenceItem {
        kind: "beatmaps".into(),
        id: row.id,
        set_id: Some(row.set_id),
        official_set_id: Some(row.official_set_id),
        path: None,
        size: None,
        role: None,
        beatmap_id: Some(row.beatmap_id),
        difficulty: Some(row.difficulty),
        active: Some(row.active),
        ref_kind: None,
        job_kind: None,
        job_state: None,
        expires_at: None,
        blocking: None,
    }
}

fn job_reference_item(row: BlobJobReferenceRow) -> BlobReferenceItem {
    BlobReferenceItem {
        kind: "jobs".into(),
        id: row.job_id,
        set_id: None,
        official_set_id: None,
        path: None,
        size: None,
        role: None,
        beatmap_id: None,
        difficulty: None,
        active: None,
        ref_kind: Some(row.ref_kind),
        job_kind: row.job_kind,
        job_state: row.job_state,
        expires_at: Some(row.expires_at),
        blocking: Some(row.blocking),
    }
}

async fn load_managed_file(
    state: &AppState,
    id: i64,
) -> Result<Option<ManagedFileDetail>, WebError> {
    let file = sqlx::query_as::<_, ManagedFileInfo>(
        r#"
        SELECT
            id, rel_path, category, owner_job_id, status, size,
            created_at, expires_at, deleted_at, last_error
        FROM managed_files
        WHERE id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(pool(state))
    .await?;
    let Some(file) = file else {
        return Ok(None);
    };
    let owner_job = match file.owner_job_id {
        Some(job_id) => {
            sqlx::query_as::<_, JobSummary>(
                r#"
                SELECT id, kind, state, created_at, started_at, finished_at
                FROM jobs
                WHERE id = $1
                "#,
            )
            .bind(job_id)
            .fetch_optional(pool(state))
            .await?
        }
        None => None,
    };
    Ok(Some(ManagedFileDetail { file, owner_job }))
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// 获取管理后台总览.
///
/// 谱面、任务、账号、下载和存储五个组件在进程内短缓存 5 秒;
/// 需要实时数据时使用对应的 `/api/admin/stats/*` 接口.
#[utoipa::path(
    get,
    path = "/api/admin/dashboard",
    tag = "admin",
    responses(
        (status = 200, body = Dashboard),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn get_dashboard(State(state): State<AppState>) -> Result<Json<Dashboard>, WebError> {
    if let Some(cached) = cached_dashboard() {
        return Ok(Json(cached));
    }
    let dashboard = build_dashboard(&state).await?;
    store_dashboard(&dashboard);
    Ok(Json(dashboard))
}

async fn build_dashboard(state: &AppState) -> Result<Dashboard, WebError> {
    let now = Utc::now();
    let cutoff = now - ChronoDuration::hours(DOWNLOAD_WINDOW_HOURS);
    let (beatmapsets, jobs, downloads, storage) = tokio::try_join!(
        load_beatmapset_overview(state),
        load_job_stats(state),
        load_download_stats(state, cutoff),
        load_storage_stats(state),
    )?;
    let accounts = downloads.accounts.clone();
    Ok(Dashboard {
        generated_at: Utc::now(),
        cache_ttl_seconds: DASHBOARD_TTL.as_secs(),
        beatmapsets,
        jobs,
        accounts,
        downloads,
        storage,
    })
}

/// 获取存储统计: blob 状态与字节、托管文件、索引引用规模.
#[utoipa::path(
    get,
    path = "/api/admin/stats/storage",
    tag = "admin",
    responses(
        (status = 200, body = StorageStats),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn get_storage_stats(
    State(state): State<AppState>,
) -> Result<Json<StorageStats>, WebError> {
    Ok(Json(load_storage_stats(&state).await?))
}

/// 获取最近 24 小时下载事件汇总、容量与账号额度聚合; 不返回账号列表.
///
/// 单个账号明细请使用分页的 `/api/admin/accounts` 与 `/api/admin/download-events`.
#[utoipa::path(
    get,
    path = "/api/admin/stats/downloads",
    tag = "admin",
    responses(
        (status = 200, body = DownloadStats),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn get_download_stats(
    State(state): State<AppState>,
) -> Result<Json<DownloadStats>, WebError> {
    let cutoff = Utc::now() - ChronoDuration::hours(DOWNLOAD_WINDOW_HOURS);
    Ok(Json(load_download_stats(&state, cutoff).await?))
}

/// 获取任务统计, 包含各状态汇总和按任务类型分组的计数.
#[utoipa::path(
    get,
    path = "/api/admin/stats/jobs",
    tag = "admin",
    responses(
        (status = 200, body = JobStats),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn get_job_stats(State(state): State<AppState>) -> Result<Json<JobStats>, WebError> {
    Ok(Json(load_job_stats(&state).await?))
}

/// 获取上游 API 统计: 当前滑动窗口额度、事件结果和查询队列状态.
#[utoipa::path(
    get,
    path = "/api/admin/stats/api",
    tag = "admin",
    responses(
        (status = 200, body = ApiStats),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn get_api_stats(State(state): State<AppState>) -> Result<Json<ApiStats>, WebError> {
    Ok(Json(load_api_stats(&state).await?))
}

/// 按 hash 倒序分页列出 blob, 并附带当前引用计数.
#[utoipa::path(
    get,
    path = "/api/admin/blobs",
    tag = "admin",
    params(BlobListQuery),
    responses(
        (status = 200, body = BlobPage),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn list_blobs(
    State(state): State<AppState>,
    Query(query): Query<BlobListQuery>,
) -> Result<Json<BlobPage>, WebError> {
    ensure_allowed(query.status.as_deref(), &BLOB_STATUSES, "status")?;
    if let Some(cursor) = query.cursor.as_deref() {
        validate_blob_hash(cursor)?;
    }
    let limit = resolve_limit(query.limit)?;
    let mut items = sqlx::query_as::<_, BlobInfo>(
        r#"
        SELECT
            b.hash,
            b.size,
            b.crc32,
            b.status,
            b.unreferenced_since,
            b.deleted_at,
            b.last_error,
            b.created_at,
            (
                SELECT count(*) FROM beatmapset_files f WHERE f.blob_hash = b.hash
            ) AS file_refs,
            (
                SELECT count(*) FROM beatmaps m
                WHERE m.osu_blob_hash = b.hash AND m.active
            ) AS beatmap_refs,
            (
                SELECT count(*) FROM job_blob_refs r
                WHERE r.blob_hash = b.hash AND r.expires_at > now()
            ) AS job_refs
        FROM blobs b
        WHERE ($1::text IS NULL OR b.hash < $1)
          AND ($2::text IS NULL OR b.status = $2)
        ORDER BY b.hash DESC
        LIMIT $3
        "#,
    )
    .bind(query.cursor.as_deref())
    .bind(query.status.as_deref())
    .bind(i64::from(limit) + 1)
    .fetch_all(pool(&state))
    .await?;
    let has_more = items.len() > limit as usize;
    if has_more {
        items.truncate(limit as usize);
    }
    let next_cursor = if has_more {
        items.last().map(|item| item.hash.clone())
    } else {
        None
    };
    Ok(Json(BlobPage {
        items,
        pagination: OverviewPagination {
            limit,
            has_more,
            next_cursor,
        },
    }))
}

/// 获取单个 blob 的档案与当前引用计数; 详情不加载引用明细, 明细走分页接口.
#[utoipa::path(
    get,
    path = "/api/admin/blobs/{hash}",
    tag = "admin",
    params(("hash" = String, Path, description = "blob sha256 hash")),
    responses(
        (status = 200, body = BlobInfo),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 404, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn get_blob(
    State(state): State<AppState>,
    Path(hash): Path<String>,
) -> Result<Json<BlobInfo>, WebError> {
    validate_blob_hash(&hash)?;
    let blob = load_blob_info(&state, &hash)
        .await?
        .ok_or_else(|| WebError::not_found(MissingReason::Missing))?;
    Ok(Json(blob))
}

/// 按种类分页列出 blob 引用.
///
/// kind=files/beatmaps/jobs (默认 files); 文件引用与 active 谱面引用、未过期任务引用会阻止 GC.
#[utoipa::path(
    get,
    path = "/api/admin/blobs/{hash}/references",
    tag = "admin",
    params(("hash" = String, Path, description = "blob sha256 hash"), BlobReferenceQuery),
    responses(
        (status = 200, body = BlobReferencePage),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 404, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn get_blob_references(
    State(state): State<AppState>,
    Path(hash): Path<String>,
    Query(query): Query<BlobReferenceQuery>,
) -> Result<Json<BlobReferencePage>, WebError> {
    validate_blob_hash(&hash)?;
    let kind = query.kind.as_deref().unwrap_or(DEFAULT_REFERENCE_KIND);
    ensure_allowed(Some(kind), &REFERENCE_KINDS, "kind")?;
    let cursor = resolve_reference_cursor(kind, query.cursor.as_deref())?;
    let limit = resolve_limit(query.limit)?;
    let page = load_blob_reference_page(&state, &hash, kind, cursor, limit)
        .await?
        .ok_or_else(|| WebError::not_found(MissingReason::Missing))?;
    Ok(Json(page))
}

/// 按 id 倒序分页列出托管文件, 支持状态与分类过滤.
#[utoipa::path(
    get,
    path = "/api/admin/managed-files",
    tag = "admin",
    params(ManagedFileListQuery),
    responses(
        (status = 200, body = ManagedFilePage),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn list_managed_files(
    State(state): State<AppState>,
    Query(query): Query<ManagedFileListQuery>,
) -> Result<Json<ManagedFilePage>, WebError> {
    ensure_allowed(query.status.as_deref(), &MANAGED_STATUSES, "status")?;
    ensure_allowed(query.category.as_deref(), &MANAGED_CATEGORIES, "category")?;
    let cursor = resolve_id_cursor(query.cursor.as_deref())?;
    let limit = resolve_limit(query.limit)?;
    let mut items = sqlx::query_as::<_, ManagedFileInfo>(
        r#"
        SELECT
            id, rel_path, category, owner_job_id, status, size,
            created_at, expires_at, deleted_at, last_error
        FROM managed_files
        WHERE ($1::bigint IS NULL OR id < $1)
          AND ($2::text IS NULL OR status = $2)
          AND ($3::text IS NULL OR category = $3)
        ORDER BY id DESC
        LIMIT $4
        "#,
    )
    .bind(cursor)
    .bind(query.status.as_deref())
    .bind(query.category.as_deref())
    .bind(i64::from(limit) + 1)
    .fetch_all(pool(&state))
    .await?;
    let has_more = items.len() > limit as usize;
    if has_more {
        items.truncate(limit as usize);
    }
    let next_cursor = if has_more {
        items.last().map(|item| item.id.to_string())
    } else {
        None
    };
    Ok(Json(ManagedFilePage {
        items,
        pagination: OverviewPagination {
            limit,
            has_more,
            next_cursor,
        },
    }))
}

/// 获取单个托管文件档案及其所属任务摘要.
#[utoipa::path(
    get,
    path = "/api/admin/managed-files/{id}",
    tag = "admin",
    params(("id" = i64, Path, description = "managed file id")),
    responses(
        (status = 200, body = ManagedFileDetail),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 404, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn get_managed_file(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<ManagedFileDetail>, WebError> {
    let file = load_managed_file(&state, id)
        .await?
        .ok_or_else(|| WebError::not_found(MissingReason::Missing))?;
    Ok(Json(file))
}

/// 只读估算下一次清理可回收的 blob 与过期托管文件.
///
/// 使用与 GC 相同的引用安全检查, 但只执行 SELECT: 不刷新无引用标记,
/// 不领取候选, 不改变任何状态. 实际删除时仍会在行锁内重新核验.
#[utoipa::path(
    get,
    path = "/api/admin/cleanup/preview",
    tag = "admin",
    responses(
        (status = 200, body = CleanupPreview),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn preview_cleanup(
    State(state): State<AppState>,
) -> Result<Json<CleanupPreview>, WebError> {
    Ok(Json(load_cleanup_preview(&state).await?))
}

async fn load_cleanup_preview(state: &AppState) -> Result<CleanupPreview, WebError> {
    let config = &state.jobs.config.cleanup;
    let cutoff = Utc::now() - ChronoDuration::seconds(config.grace_seconds as i64);
    let blobs = sqlx::query_as::<_, BlobCleanupPreview>(
        r#"
        WITH base AS (
            SELECT
                b.hash,
                b.size,
                (
                    EXISTS (SELECT 1 FROM beatmapset_files f WHERE f.blob_hash = b.hash)
                    OR EXISTS (
                        SELECT 1 FROM beatmaps m
                        WHERE m.osu_blob_hash = b.hash AND m.active
                    )
                ) AS current_ref,
                EXISTS (
                    SELECT 1 FROM job_blob_refs r
                    WHERE r.blob_hash = b.hash AND r.expires_at > now()
                ) AS job_ref
            FROM blobs b
            WHERE (
                    b.status = 'present'
                    AND b.unreferenced_since IS NOT NULL
                    AND b.unreferenced_since < $1
                )
                OR (
                    b.status IN ('pending', 'error')
                    AND coalesce(b.unreferenced_since, b.created_at) < $1
                )
        )
        SELECT
            count(*) FILTER (WHERE NOT current_ref AND NOT job_ref) AS candidates,
            COALESCE(sum(size) FILTER (
                WHERE NOT current_ref AND NOT job_ref
            ), 0)::bigint AS bytes,
            count(*) FILTER (WHERE current_ref) AS blocked_current,
            count(*) FILTER (WHERE NOT current_ref AND job_ref) AS blocked_job
        FROM base
        "#,
    )
    .bind(cutoff)
    .fetch_one(pool(state))
    .await?;
    let managed = sqlx::query_as::<_, ManagedCleanupPreview>(
        r#"
        SELECT
            count(*) AS candidates,
            COALESCE(sum(f.size), 0)::bigint AS bytes,
            count(*) FILTER (WHERE f.size IS NULL) AS unknown_size
        FROM managed_files f
        WHERE f.status IN ('planned', 'present', 'deleting')
          AND f.expires_at IS NOT NULL
          AND f.expires_at < now()
          AND NOT EXISTS (
              SELECT 1 FROM jobs j
              WHERE j.id = f.owner_job_id
                AND (
                    j.state = 'queued'
                    OR (j.state = 'running' AND j.lease_expires_at > now())
                )
          )
          AND NOT EXISTS (
              SELECT 1 FROM blobs b
              WHERE f.rel_path LIKE 'blobs/%'
                AND b.status <> 'deleted'
                AND b.hash = reverse(split_part(reverse(f.rel_path), '/', 1))
          )
        "#,
    )
    .fetch_one(pool(state))
    .await?;
    Ok(CleanupPreview {
        dry_run: true,
        generated_at: Utc::now(),
        grace_seconds: config.grace_seconds,
        staging_seconds: config.staging_seconds,
        batch_size: config.batch_size,
        total_candidates: blobs.candidates.saturating_add(managed.candidates),
        total_bytes: blobs.bytes.saturating_add(managed.bytes),
        blobs,
        managed_files: managed,
    })
}

#[derive(sqlx::FromRow)]
struct JobTotals {
    total: i64,
    queued: i64,
    running: i64,
    succeeded: i64,
    failed: i64,
    cancelled: i64,
    oldest_queued_at: Option<DateTime<Utc>>,
    oldest_running_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct DownloadTotals {
    events_total: i64,
    reserved: i64,
    succeeded: i64,
    failed: i64,
    not_sent: i64,
    unknown: i64,
    bytes_succeeded: i64,
}

#[derive(sqlx::FromRow)]
struct BlobFileReferenceRow {
    id: i64,
    set_id: i64,
    official_set_id: i64,
    path: String,
    size: i64,
    role: String,
}

#[derive(sqlx::FromRow)]
struct BlobBeatmapReferenceRow {
    id: i64,
    set_id: i64,
    official_set_id: i64,
    beatmap_id: i64,
    difficulty: String,
    active: bool,
}

#[derive(sqlx::FromRow)]
struct BlobJobReferenceRow {
    job_id: i64,
    ref_kind: String,
    job_kind: Option<String>,
    job_state: Option<String>,
    expires_at: DateTime<Utc>,
    blocking: bool,
}

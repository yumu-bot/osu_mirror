use sqlx::PgPool;
use time::OffsetDateTime;

use crate::entity::overview::{
    AccountOverview, ApiEventStats, ApiQueryStats, BeatmapsetOverview, BlobBeatmapReferenceRow,
    BlobCleanupPreview, BlobFileReferenceRow, BlobInfo, BlobJobReferenceRow, BlobStorageStats,
    DownloadTotals, JobKindStats, JobSummary, JobTotals, ManagedCleanupPreview, ManagedFileInfo,
    ManagedStorageStats, ReferenceStorageStats,
};

pub async fn fetch_beatmapset_overview(pool: &PgPool) -> sqlx::Result<BeatmapsetOverview> {
    sqlx::query_as::<_, BeatmapsetOverview>(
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
    .fetch_one(pool)
    .await
}

pub async fn fetch_job_totals(pool: &PgPool) -> sqlx::Result<JobTotals> {
    sqlx::query_as::<_, JobTotals>(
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
    .fetch_one(pool)
    .await
}

pub async fn fetch_job_kind_stats(pool: &PgPool) -> sqlx::Result<Vec<JobKindStats>> {
    sqlx::query_as::<_, JobKindStats>(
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
    .fetch_all(pool)
    .await
}

pub async fn fetch_account_overview(
    pool: &PgPool,
    cutoff: OffsetDateTime,
) -> sqlx::Result<AccountOverview> {
    sqlx::query_as::<_, AccountOverview>(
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
    .fetch_one(pool)
    .await
}

pub async fn fetch_download_totals(
    pool: &PgPool,
    cutoff: OffsetDateTime,
) -> sqlx::Result<DownloadTotals> {
    sqlx::query_as::<_, DownloadTotals>(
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
    .fetch_one(pool)
    .await
}

pub async fn fetch_blob_storage_stats(pool: &PgPool) -> sqlx::Result<BlobStorageStats> {
    sqlx::query_as::<_, BlobStorageStats>(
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
    .fetch_one(pool)
    .await
}

pub async fn fetch_managed_storage_stats(pool: &PgPool) -> sqlx::Result<ManagedStorageStats> {
    sqlx::query_as::<_, ManagedStorageStats>(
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
    .fetch_one(pool)
    .await
}

pub async fn fetch_reference_storage_stats(pool: &PgPool) -> sqlx::Result<ReferenceStorageStats> {
    sqlx::query_as::<_, ReferenceStorageStats>(
        r#"
        SELECT
            f.files,
            f.file_bytes,
            (SELECT count(*) FROM beatmaps WHERE active) AS beatmaps,
            rb.referenced_blobs,
            rb.referenced_blob_bytes
        FROM (
            SELECT
                count(*) AS files,
                COALESCE(sum(size), 0)::bigint AS file_bytes
            FROM beatmapset_files
        ) f,
        (
            SELECT
                count(*) AS referenced_blobs,
                COALESCE(sum(b.size), 0)::bigint AS referenced_blob_bytes
            FROM blobs b
            WHERE b.status = 'present'
              AND (
                  EXISTS (SELECT 1 FROM beatmapset_files f WHERE f.blob_hash = b.hash)
                  OR EXISTS (
                      SELECT 1 FROM beatmaps m
                      WHERE m.osu_blob_hash = b.hash AND m.active
                  )
              )
        ) rb
        "#,
    )
    .fetch_one(pool)
    .await
}

pub async fn fetch_api_event_stats(
    pool: &PgPool,
    cutoff: OffsetDateTime,
) -> sqlx::Result<ApiEventStats> {
    sqlx::query_as::<_, ApiEventStats>(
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
    .fetch_one(pool)
    .await
}

pub async fn fetch_api_query_stats(pool: &PgPool) -> sqlx::Result<ApiQueryStats> {
    sqlx::query_as::<_, ApiQueryStats>(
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
    .fetch_one(pool)
    .await
}

pub async fn find_blob_info(pool: &PgPool, hash: &str) -> sqlx::Result<Option<BlobInfo>> {
    sqlx::query_as::<_, BlobInfo>(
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
    .fetch_optional(pool)
    .await
}

pub async fn list_blobs(
    pool: &PgPool,
    cursor: Option<&str>,
    status: Option<&str>,
    fetch_limit: i64,
) -> sqlx::Result<Vec<BlobInfo>> {
    sqlx::query_as::<_, BlobInfo>(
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
    .bind(cursor)
    .bind(status)
    .bind(fetch_limit)
    .fetch_all(pool)
    .await
}

pub async fn blob_exists(pool: &PgPool, hash: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM blobs WHERE hash = $1)")
        .bind(hash)
        .fetch_one(pool)
        .await
}

pub async fn list_blob_file_references(
    pool: &PgPool,
    hash: &str,
    id_cursor: Option<i64>,
    fetch_limit: i64,
) -> sqlx::Result<Vec<BlobFileReferenceRow>> {
    sqlx::query_as::<_, BlobFileReferenceRow>(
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
    .bind(fetch_limit)
    .fetch_all(pool)
    .await
}

pub async fn list_blob_beatmap_references(
    pool: &PgPool,
    hash: &str,
    id_cursor: Option<i64>,
    fetch_limit: i64,
) -> sqlx::Result<Vec<BlobBeatmapReferenceRow>> {
    sqlx::query_as::<_, BlobBeatmapReferenceRow>(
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
    .bind(fetch_limit)
    .fetch_all(pool)
    .await
}

pub async fn list_blob_job_references(
    pool: &PgPool,
    hash: &str,
    job_cursor: Option<i64>,
    ref_kind_cursor: Option<&str>,
    fetch_limit: i64,
) -> sqlx::Result<Vec<BlobJobReferenceRow>> {
    sqlx::query_as::<_, BlobJobReferenceRow>(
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
    .bind(ref_kind_cursor)
    .bind(fetch_limit)
    .fetch_all(pool)
    .await
}

pub async fn find_managed_file(pool: &PgPool, id: i64) -> sqlx::Result<Option<ManagedFileInfo>> {
    sqlx::query_as::<_, ManagedFileInfo>(
        r#"
        SELECT
            id, rel_path, category, owner_job_id, status, size,
            created_at, expires_at, deleted_at, last_error
        FROM managed_files
        WHERE id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

pub async fn find_job_summary(pool: &PgPool, job_id: i64) -> sqlx::Result<Option<JobSummary>> {
    sqlx::query_as::<_, JobSummary>(
        r#"
        SELECT id, kind, state, created_at, started_at, finished_at
        FROM jobs
        WHERE id = $1
        "#,
    )
    .bind(job_id)
    .fetch_optional(pool)
    .await
}

pub async fn list_managed_files(
    pool: &PgPool,
    cursor: Option<i64>,
    status: Option<&str>,
    category: Option<&str>,
    fetch_limit: i64,
) -> sqlx::Result<Vec<ManagedFileInfo>> {
    sqlx::query_as::<_, ManagedFileInfo>(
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
    .bind(status)
    .bind(category)
    .bind(fetch_limit)
    .fetch_all(pool)
    .await
}

pub async fn fetch_blob_cleanup_preview(
    pool: &PgPool,
    cutoff: OffsetDateTime,
) -> sqlx::Result<BlobCleanupPreview> {
    sqlx::query_as::<_, BlobCleanupPreview>(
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
    .fetch_one(pool)
    .await
}

pub async fn fetch_managed_cleanup_preview(pool: &PgPool) -> sqlx::Result<ManagedCleanupPreview> {
    sqlx::query_as::<_, ManagedCleanupPreview>(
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
                    OR (j.kind = 'import' AND j.state IN ('running', 'failed')
                        AND f.category = 'staging' AND f.status = 'present'
                        AND j.metadata->>'upload_path' = f.rel_path)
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
    .fetch_one(pool)
    .await
}

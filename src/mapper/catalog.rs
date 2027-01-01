use sqlx::{PgPool, Postgres, QueryBuilder};
use time::OffsetDateTime;

use crate::entity::catalog::{
    BeatmapListView, BeatmapsetDetailRow, BeatmapsetListRow, FileListView, OsuExportRow,
};

const LIKE_ESCAPE: &str = " ESCAPE '\\'";

const SET_SORTS: &[(&str, &str)] = &[
    ("id", "s.id"),
    ("official_id", "s.official_set_id"),
    ("official_set_id", "s.official_set_id"),
    ("title", "COALESCE(s.title_override, s.title)"),
    ("artist", "COALESCE(s.artist_override, s.artist)"),
    ("creator", "COALESCE(s.creator_override, s.creator)"),
    ("status", "s.status"),
    ("source", "s.source"),
    ("generation", "s.generation"),
    ("ready", "s.ready"),
    ("update_enabled", "s.update_enabled"),
    ("disabled", "(s.disabled_at IS NOT NULL)"),
    ("created_at", "s.created_at"),
    ("updated_at", "s.updated_at"),
    ("last_updated", "s.last_updated"),
    ("last_checked_at", "s.last_checked_at"),
    ("next_check_at", "s.next_check_at"),
];

const BEATMAP_SORTS: &[(&str, &str)] = &[
    ("id", "m.id"),
    ("beatmap_id", "m.beatmap_id"),
    ("set_id", "m.set_id"),
    ("official_id", "s.official_set_id"),
    ("official_set_id", "s.official_set_id"),
    ("difficulty", "m.difficulty"),
    ("mode", "m.mode"),
    ("stars", "COALESCE(sc.stars, m.official_stars)"),
    ("active", "m.active"),
    ("set_title", "COALESCE(s.title_override, s.title)"),
    ("created_at", "s.created_at"),
    ("updated_at", "s.updated_at"),
    ("last_updated", "s.last_updated"),
];

const FILE_SORTS: &[(&str, &str)] = &[
    ("id", "f.id"),
    ("path", "f.path"),
    ("size", "f.size"),
    ("role", "f.role"),
    ("set_id", "f.set_id"),
    ("official_id", "s.official_set_id"),
    ("official_set_id", "s.official_set_id"),
    ("blob_hash", "f.blob_hash"),
    ("referenced_video", "f.referenced_video"),
    ("created_at", "s.created_at"),
    ("updated_at", "s.updated_at"),
    ("last_updated", "s.last_updated"),
];

const SET_PAGE_INNER_SELECT: &str = r#"
WITH page_rows AS (
    SELECT s.*
    FROM beatmapsets s
    WHERE TRUE
"#;

const SET_PAGE_OUTER_SELECT: &str = r#"
)
SELECT s.id, s.official_set_id,
       COALESCE(s.title_override, s.title) AS title,
       COALESCE(s.artist_override, s.artist) AS artist,
       COALESCE(s.creator_override, s.creator) AS creator,
       s.status, s.source, s.generation, s.ready, s.update_enabled,
       COALESCE((s.metadata->>'incomplete')::boolean, false) AS incomplete,
       (s.metadata->>'checksum_failed')::boolean AS checksum_failed,
       (s.disabled_at IS NOT NULL) AS disabled,
       s.disabled_at,
       s.metadata->>'disable_reason' AS disable_reason,
       s.last_updated, s.last_checked_at, s.next_check_at,
       s.created_at, s.updated_at,
       COALESCE(b.beatmap_count, 0)::bigint AS beatmap_count,
       COALESCE(b.active_beatmap_count, 0)::bigint AS active_beatmap_count,
       COALESCE(f.file_count, 0)::bigint AS file_count,
       COALESCE(f.total_size, 0)::bigint AS total_size
FROM page_rows s
LEFT JOIN (
    SELECT set_id, COUNT(*) AS beatmap_count,
           COUNT(*) FILTER (WHERE active) AS active_beatmap_count
    FROM beatmaps
    WHERE set_id IN (SELECT id FROM page_rows)
    GROUP BY set_id
) b ON b.set_id = s.id
LEFT JOIN (
    SELECT set_id, COUNT(*) AS file_count,
           COALESCE(SUM(size), 0)::bigint AS total_size
    FROM beatmapset_files
    WHERE set_id IN (SELECT id FROM page_rows)
    GROUP BY set_id
) f ON f.set_id = s.id
"#;

const SET_COUNT_SELECT: &str = "SELECT COUNT(*) FROM beatmapsets s WHERE TRUE";

const SET_DETAIL_SELECT: &str = r#"
SELECT s.id, s.official_set_id,
       COALESCE(s.title_override, s.title) AS title,
       COALESCE(s.artist_override, s.artist) AS artist,
       COALESCE(s.creator_override, s.creator) AS creator,
       s.title_override, s.artist_override, s.creator_override,
       s.status, s.source, s.generation, s.ready, s.update_enabled,
       COALESCE((s.metadata->>'incomplete')::boolean, false) AS incomplete,
       (s.metadata->>'checksum_failed')::boolean AS checksum_failed,
       (s.disabled_at IS NOT NULL) AS disabled,
       s.disabled_at,
       s.metadata->>'disable_reason' AS disable_reason,
       s.upstream_state, s.last_updated, s.last_checked_at, s.next_check_at,
       s.created_at, s.updated_at,
       COALESCE(b.beatmap_count, 0)::bigint AS beatmap_count,
       COALESCE(b.active_beatmap_count, 0)::bigint AS active_beatmap_count,
       COALESCE(f.file_count, 0)::bigint AS file_count,
       COALESCE(f.total_size, 0)::bigint AS total_size
FROM beatmapsets s
LEFT JOIN LATERAL (
    SELECT COUNT(*) AS beatmap_count,
           COUNT(*) FILTER (WHERE active) AS active_beatmap_count
    FROM beatmaps
    WHERE set_id = s.id
) b ON TRUE
LEFT JOIN LATERAL (
    SELECT COUNT(*) AS file_count,
           COALESCE(SUM(size), 0)::bigint AS total_size
    FROM beatmapset_files
    WHERE set_id = s.id
) f ON TRUE
WHERE s.official_set_id = $1
"#;

const BEATMAP_LIST_SELECT_HEAD: &str = r#"
SELECT m.id, m.set_id, s.official_set_id,
       COALESCE(s.title_override, s.title) AS set_title,
       m.beatmap_id, m.checksum, m.difficulty, m.mode,
       COALESCE(sc.stars, m.official_stars) AS stars,
       m.active,
       m.audio_path, m.background_path, m.video_path,
       b.size AS osu_size
FROM beatmaps m
JOIN beatmapsets s ON s.id = m.set_id
LEFT JOIN blobs b ON b.hash = m.osu_blob_hash
LEFT JOIN star_generations sg ON sg.bid = 0
LEFT JOIN star_generations sm ON sm.bid = m.beatmap_id
LEFT JOIN beatmap_star_cache sc
  ON sc.bid = m.beatmap_id
 AND sc.content_hash = m.osu_blob_hash
 AND sc.target = m.mode
 AND sc.mods = '[]'::jsonb
 AND sc.rate = 1
 AND sc.algorithm = "#;

const BEATMAP_LIST_SELECT_TAIL: &str = r#"
 AND sc.global_epoch = COALESCE(sg.generation, 0)
 AND sc.map_epoch = COALESCE(sm.generation, 0)
WHERE TRUE
"#;

const BEATMAP_COUNT_SELECT: &str =
    "SELECT COUNT(*) FROM beatmaps m JOIN beatmapsets s ON s.id = m.set_id WHERE TRUE";

const FILE_LIST_SELECT: &str = r#"
SELECT f.id, f.set_id, s.official_set_id,
       COALESCE(s.title_override, s.title) AS set_title,
       f.path, f.blob_hash, f.size, f.role, f.referenced_video,
       b.status AS blob_status
FROM beatmapset_files f
JOIN beatmapsets s ON s.id = f.set_id
LEFT JOIN blobs b ON b.hash = f.blob_hash
WHERE TRUE
"#;

const FILE_SUMMARY_SELECT: &str = r#"
SELECT COUNT(*)::bigint, COALESCE(SUM(f.size), 0)::bigint
FROM beatmapset_files f
JOIN beatmapsets s ON s.id = f.set_id
WHERE TRUE
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderError {
    InvalidSort,
    InvalidOrder,
}

#[derive(Debug, Default)]
pub struct SetScopeFilter {
    pub official_id: Option<i64>,
    pub source: Option<String>,
    pub status: Option<String>,
    pub disabled: Option<bool>,
    pub ready: Option<bool>,
    pub update_enabled: Option<bool>,
    pub created_after: Option<OffsetDateTime>,
    pub created_before: Option<OffsetDateTime>,
    pub updated_after: Option<OffsetDateTime>,
    pub updated_before: Option<OffsetDateTime>,
    pub last_updated_after: Option<OffsetDateTime>,
    pub last_updated_before: Option<OffsetDateTime>,
}

#[derive(Debug, Default)]
pub struct BeatmapsetFilter {
    pub scope: SetScopeFilter,
    pub keyword: Option<String>,
    pub incomplete: Option<bool>,
    pub checksum_failed: Option<bool>,
}

#[derive(Debug, Default)]
pub struct BeatmapFilter {
    pub scope: SetScopeFilter,
    pub keyword: Option<String>,
    pub set_id: Option<i64>,
    pub beatmap_id: Option<i64>,
    pub mode: Option<i16>,
    pub active: Option<bool>,
}

#[derive(Debug, Default)]
pub struct FileFilter {
    pub scope: SetScopeFilter,
    pub keyword: Option<String>,
    pub set_id: Option<i64>,
    pub role: Option<String>,
    pub min_size: Option<i64>,
    pub max_size: Option<i64>,
}

pub fn resolve_set_order(sort: Option<&str>, order: Option<&str>) -> Result<String, OrderError> {
    order_clause(sort, order, "updated_at", true, SET_SORTS, "s.id DESC")
}

pub fn resolve_beatmap_order(
    sort: Option<&str>,
    order: Option<&str>,
) -> Result<String, OrderError> {
    order_clause(
        sort,
        order,
        "official_id",
        false,
        BEATMAP_SORTS,
        "m.beatmap_id ASC",
    )
}

pub fn resolve_file_order(sort: Option<&str>, order: Option<&str>) -> Result<String, OrderError> {
    order_clause(sort, order, "path", false, FILE_SORTS, "f.id ASC")
}

fn order_clause(
    sort: Option<&str>,
    order: Option<&str>,
    default_sort: &str,
    default_desc: bool,
    allowed: &[(&str, &str)],
    tie_breaker: &str,
) -> Result<String, OrderError> {
    let sort = sort
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(default_sort);
    let expression = allowed
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(sort))
        .map(|(_, expression)| *expression)
        .ok_or(OrderError::InvalidSort)?;
    let desc = match order.map(str::trim).filter(|value| !value.is_empty()) {
        None => default_desc,
        Some(value) if value.eq_ignore_ascii_case("asc") => false,
        Some(value) if value.eq_ignore_ascii_case("desc") => true,
        Some(_) => return Err(OrderError::InvalidOrder),
    };
    Ok(format!(
        "{expression} {} NULLS LAST, {tie_breaker}",
        if desc { "DESC" } else { "ASC" }
    ))
}

fn like_pattern(keyword: &str) -> String {
    let mut pattern = String::with_capacity(keyword.len() + 2);
    pattern.push('%');
    for ch in keyword.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern.push('%');
    pattern
}

impl SetScopeFilter {
    fn push(&self, qb: &mut QueryBuilder<Postgres>) {
        if let Some(official_id) = self.official_id {
            qb.push(" AND s.official_set_id = ").push_bind(official_id);
        }
        if let Some(source) = self.source.as_deref() {
            qb.push(" AND s.source = ").push_bind(source);
        }
        if let Some(status) = self.status.as_deref() {
            qb.push(" AND s.status = ").push_bind(status);
        }
        if let Some(disabled) = self.disabled {
            qb.push(if disabled {
                " AND s.disabled_at IS NOT NULL"
            } else {
                " AND s.disabled_at IS NULL"
            });
        }
        if let Some(ready) = self.ready {
            qb.push(" AND s.ready = ").push_bind(ready);
        }
        if let Some(update_enabled) = self.update_enabled {
            qb.push(" AND s.update_enabled = ")
                .push_bind(update_enabled);
        }
        if let Some(value) = self.created_after {
            qb.push(" AND s.created_at >= ").push_bind(value);
        }
        if let Some(value) = self.created_before {
            qb.push(" AND s.created_at <= ").push_bind(value);
        }
        if let Some(value) = self.updated_after {
            qb.push(" AND s.updated_at >= ").push_bind(value);
        }
        if let Some(value) = self.updated_before {
            qb.push(" AND s.updated_at <= ").push_bind(value);
        }
        if let Some(value) = self.last_updated_after {
            qb.push(" AND s.last_updated >= ").push_bind(value);
        }
        if let Some(value) = self.last_updated_before {
            qb.push(" AND s.last_updated <= ").push_bind(value);
        }
    }
}

fn push_set_keyword(qb: &mut QueryBuilder<Postgres>, pattern: &str) {
    qb.push(" AND (COALESCE(s.title_override, s.title) ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(" OR COALESCE(s.artist_override, s.artist) ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(" OR COALESCE(s.creator_override, s.creator) ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(" OR s.official_set_id::text ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(")");
}

fn push_beatmap_keyword(qb: &mut QueryBuilder<Postgres>, pattern: &str) {
    qb.push(" AND (m.difficulty ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(" OR m.checksum ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(" OR m.beatmap_id::text ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(" OR s.official_set_id::text ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(" OR COALESCE(s.title_override, s.title) ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(" OR COALESCE(s.artist_override, s.artist) ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(" OR COALESCE(s.creator_override, s.creator) ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(")");
}

fn push_file_keyword(qb: &mut QueryBuilder<Postgres>, pattern: &str) {
    qb.push(" AND (f.path ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(" OR f.blob_hash ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(" OR s.official_set_id::text ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(" OR COALESCE(s.title_override, s.title) ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(" OR COALESCE(s.artist_override, s.artist) ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(" OR COALESCE(s.creator_override, s.creator) ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(")");
}

pub async fn find_beatmapset_detail(
    pool: &PgPool,
    official_id: i64,
) -> sqlx::Result<Option<BeatmapsetDetailRow>> {
    sqlx::query_as::<_, BeatmapsetDetailRow>(SET_DETAIL_SELECT)
        .bind(official_id)
        .fetch_optional(pool)
        .await
}

pub async fn fetch_beatmapset_page(
    pool: &PgPool,
    filters: &BeatmapsetFilter,
    order: &str,
    limit: i64,
    offset: i64,
) -> sqlx::Result<(i64, Vec<BeatmapsetListRow>)> {
    let keyword_pattern = filters.keyword.as_deref().map(like_pattern);

    let push_filters = |qb: &mut QueryBuilder<Postgres>| {
        filters.scope.push(qb);
        if let Some(pattern) = keyword_pattern.as_deref() {
            push_set_keyword(qb, pattern);
        }
        if let Some(incomplete) = filters.incomplete {
            qb.push(" AND COALESCE((s.metadata->>'incomplete')::boolean, false) = ")
                .push_bind(incomplete);
        }
        if let Some(checksum_failed) = filters.checksum_failed {
            qb.push(" AND (s.metadata->>'checksum_failed')::boolean = ")
                .push_bind(checksum_failed);
        }
    };

    let mut count = QueryBuilder::<Postgres>::new(SET_COUNT_SELECT);
    push_filters(&mut count);

    let mut rows = QueryBuilder::<Postgres>::new(SET_PAGE_INNER_SELECT);
    push_filters(&mut rows);
    rows.push(" ORDER BY ")
        .push(order)
        .push(" LIMIT ")
        .push_bind(limit)
        .push(" OFFSET ")
        .push_bind(offset)
        .push(SET_PAGE_OUTER_SELECT)
        .push(" ORDER BY ")
        .push(order);

    tokio::try_join!(
        count.build_query_scalar::<i64>().fetch_one(pool),
        rows.build_query_as::<BeatmapsetListRow>().fetch_all(pool),
    )
}

pub async fn fetch_beatmap_page(
    pool: &PgPool,
    filters: &BeatmapFilter,
    order: &str,
    limit: i64,
    offset: i64,
    algorithm: &str,
) -> sqlx::Result<(i64, Vec<BeatmapListView>)> {
    let keyword_pattern = filters.keyword.as_deref().map(like_pattern);

    let push_filters = |qb: &mut QueryBuilder<Postgres>| {
        filters.scope.push(qb);
        if let Some(pattern) = keyword_pattern.as_deref() {
            push_beatmap_keyword(qb, pattern);
        }
        if let Some(set_id) = filters.set_id {
            qb.push(" AND m.set_id = ").push_bind(set_id);
        }
        if let Some(beatmap_id) = filters.beatmap_id {
            qb.push(" AND m.beatmap_id = ").push_bind(beatmap_id);
        }
        if let Some(mode) = filters.mode {
            qb.push(" AND m.mode = ").push_bind(mode);
        }
        if let Some(active) = filters.active {
            qb.push(" AND m.active = ").push_bind(active);
        }
    };

    let mut count = QueryBuilder::<Postgres>::new(BEATMAP_COUNT_SELECT);
    push_filters(&mut count);

    let mut rows = QueryBuilder::<Postgres>::new(BEATMAP_LIST_SELECT_HEAD);
    rows.push_bind(algorithm).push(BEATMAP_LIST_SELECT_TAIL);
    push_filters(&mut rows);
    rows.push(" ORDER BY ")
        .push(order)
        .push(" LIMIT ")
        .push_bind(limit)
        .push(" OFFSET ")
        .push_bind(offset);

    tokio::try_join!(
        count.build_query_scalar::<i64>().fetch_one(pool),
        rows.build_query_as::<BeatmapListView>().fetch_all(pool),
    )
}

pub async fn osu_export_page(
    pool: &PgPool,
    mode: Option<i16>,
    max_bid: i64,
    limit: i64,
) -> sqlx::Result<Vec<OsuExportRow>> {
    sqlx::query_as(
        "SELECT m.beatmap_id, m.mode, b.hash, b.size, b.crc32
         FROM beatmaps m
         JOIN beatmapsets s ON s.id = m.set_id AND s.ready AND s.disabled_at IS NULL
         JOIN blobs b ON b.hash = m.osu_blob_hash AND b.status = 'present'
         WHERE m.active AND m.beatmap_id <= $1 AND ($2::smallint IS NULL OR m.mode = $2)
           AND EXISTS (
               SELECT 1 FROM beatmapset_files f
               WHERE f.set_id = m.set_id AND f.blob_hash = b.hash
                 AND f.role = 'osu' AND f.size = b.size
           )
         ORDER BY m.beatmap_id DESC LIMIT $3",
    )
    .bind(max_bid)
    .bind(mode)
    .bind(limit)
    .fetch_all(pool)
    .await
}

pub async fn fetch_file_page(
    pool: &PgPool,
    filters: &FileFilter,
    order: &str,
    limit: i64,
    offset: i64,
) -> sqlx::Result<(i64, i64, Vec<FileListView>)> {
    let keyword_pattern = filters.keyword.as_deref().map(like_pattern);

    let push_filters = |qb: &mut QueryBuilder<Postgres>| {
        filters.scope.push(qb);
        if let Some(pattern) = keyword_pattern.as_deref() {
            push_file_keyword(qb, pattern);
        }
        if let Some(set_id) = filters.set_id {
            qb.push(" AND f.set_id = ").push_bind(set_id);
        }
        if let Some(role) = filters.role.as_deref() {
            qb.push(" AND f.role = ").push_bind(role);
        }
        if let Some(min_size) = filters.min_size {
            qb.push(" AND f.size >= ").push_bind(min_size);
        }
        if let Some(max_size) = filters.max_size {
            qb.push(" AND f.size <= ").push_bind(max_size);
        }
    };

    let mut summary = QueryBuilder::<Postgres>::new(FILE_SUMMARY_SELECT);
    push_filters(&mut summary);

    let mut rows = QueryBuilder::<Postgres>::new(FILE_LIST_SELECT);
    push_filters(&mut rows);
    rows.push(" ORDER BY ")
        .push(order)
        .push(" LIMIT ")
        .push_bind(limit)
        .push(" OFFSET ")
        .push_bind(offset);

    let ((total, total_size), items) = tokio::try_join!(
        summary.build_query_as::<(i64, i64)>().fetch_one(pool),
        rows.build_query_as::<FileListView>().fetch_all(pool),
    )?;
    Ok((total, total_size, items))
}

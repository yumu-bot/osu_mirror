use axum::{
    Json,
    extract::{Path, Query, State},
};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};

pub use crate::entity::catalog::{BeatmapListView, FileListView};
use crate::{
    entity::catalog::{BeatmapsetDetailRow, BeatmapsetListRow},
    mapper::catalog::{
        self as catalog_mapper, BeatmapFilter, BeatmapsetFilter, FileFilter, OrderError,
        SetScopeFilter,
    },
};

use super::{
    AppState,
    error::WebError,
    model::{ErrorBody, MissingReason},
};

const DEFAULT_PAGE_SIZE: u32 = 50;
const MAX_PAGE_SIZE: u32 = 10_0000;
const FILE_ROLES: &[&str] = &["osu", "audio", "background", "video", "storyboard", "other"];

fn page_params(page: Option<u32>, page_size: Option<u32>) -> (u32, u32, i64, i64) {
    let page = page.unwrap_or(1).max(1);
    let page_size = page_size
        .unwrap_or(DEFAULT_PAGE_SIZE)
        .clamp(1, MAX_PAGE_SIZE);
    let limit = i64::from(page_size);
    let offset = i64::from(page - 1) * limit;
    (page, page_size, limit, offset)
}

fn parse_official_id(id: u32) -> Result<i64, WebError> {
    if id == 0 {
        return Err(WebError::BadRequest(
            "official beatmapset id must be positive".into(),
        ));
    }
    Ok(i64::from(id))
}

fn normalize_text(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn normalize_source(value: Option<String>) -> Result<Option<String>, WebError> {
    match normalize_text(value).map(|value| value.to_ascii_lowercase()) {
        Some(value) if matches!(value.as_str(), "official" | "upload") => Ok(Some(value)),
        Some(_) => Err(WebError::BadRequest(
            "source must be official or upload".into(),
        )),
        None => Ok(None),
    }
}

fn normalize_role(value: Option<String>) -> Result<Option<String>, WebError> {
    match normalize_text(value).map(|value| value.to_ascii_lowercase()) {
        Some(value) if FILE_ROLES.contains(&value.as_str()) => Ok(Some(value)),
        Some(_) => Err(WebError::BadRequest("invalid file role".into())),
        None => Ok(None),
    }
}

fn map_order_error(error: OrderError) -> WebError {
    match error {
        OrderError::InvalidSort => WebError::BadRequest("invalid sort".into()),
        OrderError::InvalidOrder => WebError::BadRequest("invalid order".into()),
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, ToSchema)]
pub struct SetStats {
    pub beatmap_count: i64,
    pub active_beatmap_count: i64,
    pub file_count: i64,
    pub total_size: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CatalogPagination {
    pub page: u32,
    pub page_size: u32,
    pub total: i64,
    pub total_pages: i64,
}

fn pagination_for(page: u32, page_size: u32, total: i64) -> CatalogPagination {
    let size = i64::from(page_size);
    let total_pages = if total <= 0 {
        0
    } else {
        total.saturating_add(size - 1) / size
    };
    CatalogPagination {
        page,
        page_size,
        total,
        total_pages,
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BeatmapsetSummary {
    pub id: i64,
    pub official_set_id: i64,
    pub title: String,
    pub artist: String,
    pub creator: String,
    pub status: String,
    pub source: String,
    pub ready: bool,
    pub incomplete: bool,
    pub checksum_failed: Option<bool>,
    pub update_enabled: bool,
    pub disabled: bool,
    #[serde(with = "time::serde::rfc3339::option")]
    pub disabled_at: Option<OffsetDateTime>,
    pub disable_reason: Option<String>,
    pub generation: i64,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_updated: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_checked_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_check_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    pub stats: SetStats,
}

impl From<BeatmapsetListRow> for BeatmapsetSummary {
    fn from(row: BeatmapsetListRow) -> Self {
        Self {
            id: row.id,
            official_set_id: row.official_set_id,
            title: row.title,
            artist: row.artist,
            creator: row.creator,
            status: row.status,
            source: row.source,
            ready: row.ready,
            incomplete: row.incomplete,
            checksum_failed: row.checksum_failed,
            update_enabled: row.update_enabled,
            disabled: row.disabled,
            disabled_at: row.disabled_at,
            disable_reason: row.disable_reason,
            generation: row.generation,
            last_updated: row.last_updated,
            last_checked_at: row.last_checked_at,
            next_check_at: row.next_check_at,
            created_at: row.created_at,
            updated_at: row.updated_at,
            stats: SetStats {
                beatmap_count: row.beatmap_count,
                active_beatmap_count: row.active_beatmap_count,
                file_count: row.file_count,
                total_size: row.total_size,
            },
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BeatmapsetPage {
    pub items: Vec<BeatmapsetSummary>,
    pub pagination: CatalogPagination,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BeatmapPage {
    pub items: Vec<BeatmapListView>,
    pub pagination: CatalogPagination,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FilePage {
    pub items: Vec<FileListView>,
    pub pagination: CatalogPagination,
    pub total_size: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BeatmapsetDetail {
    pub id: i64,
    pub official_set_id: i64,
    pub title: String,
    pub artist: String,
    pub creator: String,
    pub title_override: Option<String>,
    pub artist_override: Option<String>,
    pub creator_override: Option<String>,
    pub status: String,
    pub source: String,
    pub generation: i64,
    pub ready: bool,
    pub incomplete: bool,
    pub checksum_failed: Option<bool>,
    pub update_enabled: bool,
    pub disabled: bool,
    #[serde(with = "time::serde::rfc3339::option")]
    pub disabled_at: Option<OffsetDateTime>,
    pub disable_reason: Option<String>,
    pub upstream_state: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_updated: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_checked_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_check_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    pub stats: SetStats,
}

impl From<BeatmapsetDetailRow> for BeatmapsetDetail {
    fn from(row: BeatmapsetDetailRow) -> Self {
        let stats = SetStats {
            beatmap_count: row.beatmap_count,
            active_beatmap_count: row.active_beatmap_count,
            file_count: row.file_count,
            total_size: row.total_size,
        };
        Self {
            id: row.id,
            official_set_id: row.official_set_id,
            title: row.title,
            artist: row.artist,
            creator: row.creator,
            title_override: row.title_override,
            artist_override: row.artist_override,
            creator_override: row.creator_override,
            status: row.status,
            source: row.source,
            generation: row.generation,
            ready: row.ready,
            incomplete: row.incomplete,
            checksum_failed: row.checksum_failed,
            update_enabled: row.update_enabled,
            disabled: row.disabled,
            disabled_at: row.disabled_at,
            disable_reason: row.disable_reason,
            upstream_state: row.upstream_state,
            last_updated: row.last_updated,
            last_checked_at: row.last_checked_at,
            next_check_at: row.next_check_at,
            created_at: row.created_at,
            updated_at: row.updated_at,
            stats,
        }
    }
}

#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct BeatmapsetListQuery {
    pub incomplete: Option<bool>,
    pub checksum_failed: Option<bool>,
    pub page: Option<u32>,
    pub page_size: Option<u32>,
    pub keyword: Option<String>,
    #[serde(alias = "official_set_id")]
    pub official_id: Option<i64>,
    pub source: Option<String>,
    pub status: Option<String>,
    pub disabled: Option<bool>,
    pub ready: Option<bool>,
    pub update_enabled: Option<bool>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub created_after: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub created_before: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub updated_after: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub updated_before: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub last_updated_after: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub last_updated_before: Option<OffsetDateTime>,
    pub sort: Option<String>,
    pub order: Option<String>,
}

#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct BeatmapListQuery {
    pub page: Option<u32>,
    pub page_size: Option<u32>,
    pub keyword: Option<String>,
    #[serde(alias = "official_set_id")]
    pub official_id: Option<i64>,
    pub set_id: Option<i64>,
    pub beatmap_id: Option<i64>,
    pub mode: Option<i16>,
    pub active: Option<bool>,
    pub source: Option<String>,
    pub status: Option<String>,
    pub disabled: Option<bool>,
    pub ready: Option<bool>,
    pub update_enabled: Option<bool>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub created_after: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub created_before: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub updated_after: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub updated_before: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub last_updated_after: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub last_updated_before: Option<OffsetDateTime>,
    pub sort: Option<String>,
    pub order: Option<String>,
}

#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct FileListQuery {
    pub page: Option<u32>,
    pub page_size: Option<u32>,
    pub keyword: Option<String>,
    #[serde(alias = "official_set_id")]
    pub official_id: Option<i64>,
    pub set_id: Option<i64>,
    pub role: Option<String>,
    pub min_size: Option<i64>,
    pub max_size: Option<i64>,
    pub source: Option<String>,
    pub status: Option<String>,
    pub disabled: Option<bool>,
    pub ready: Option<bool>,
    pub update_enabled: Option<bool>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub created_after: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub created_before: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub updated_after: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub updated_before: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub last_updated_after: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub last_updated_before: Option<OffsetDateTime>,
    pub sort: Option<String>,
    pub order: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn build_scope_filter(
    official_id: Option<i64>,
    source: Option<String>,
    status: Option<String>,
    disabled: Option<bool>,
    ready: Option<bool>,
    update_enabled: Option<bool>,
    created_after: Option<OffsetDateTime>,
    created_before: Option<OffsetDateTime>,
    updated_after: Option<OffsetDateTime>,
    updated_before: Option<OffsetDateTime>,
    last_updated_after: Option<OffsetDateTime>,
    last_updated_before: Option<OffsetDateTime>,
) -> Result<SetScopeFilter, WebError> {
    Ok(SetScopeFilter {
        official_id,
        source: normalize_source(source)?,
        status: normalize_text(status),
        disabled,
        ready,
        update_enabled,
        created_after,
        created_before,
        updated_after,
        updated_before,
        last_updated_after,
        last_updated_before,
    })
}

fn build_beatmapset_filter(query: &mut BeatmapsetListQuery) -> Result<BeatmapsetFilter, WebError> {
    Ok(BeatmapsetFilter {
        scope: build_scope_filter(
            query.official_id,
            query.source.take(),
            query.status.take(),
            query.disabled,
            query.ready,
            query.update_enabled,
            query.created_after,
            query.created_before,
            query.updated_after,
            query.updated_before,
            query.last_updated_after,
            query.last_updated_before,
        )?,
        keyword: normalize_text(query.keyword.take()),
        incomplete: query.incomplete,
        checksum_failed: query.checksum_failed,
    })
}

fn build_beatmap_filter(query: &mut BeatmapListQuery) -> Result<BeatmapFilter, WebError> {
    if query.mode.is_some_and(|mode| !(0..=3).contains(&mode)) {
        return Err(WebError::BadRequest("mode must be between 0 and 3".into()));
    }
    Ok(BeatmapFilter {
        scope: build_scope_filter(
            query.official_id,
            query.source.take(),
            query.status.take(),
            query.disabled,
            query.ready,
            query.update_enabled,
            query.created_after,
            query.created_before,
            query.updated_after,
            query.updated_before,
            query.last_updated_after,
            query.last_updated_before,
        )?,
        keyword: normalize_text(query.keyword.take()),
        set_id: query.set_id,
        beatmap_id: query.beatmap_id,
        mode: query.mode,
        active: query.active,
    })
}

fn build_file_filter(query: &mut FileListQuery) -> Result<FileFilter, WebError> {
    if query.min_size.is_some_and(|size| size < 0) || query.max_size.is_some_and(|size| size < 0) {
        return Err(WebError::BadRequest(
            "size filters must be non-negative".into(),
        ));
    }
    if let (Some(min_size), Some(max_size)) = (query.min_size, query.max_size)
        && min_size > max_size
    {
        return Err(WebError::BadRequest(
            "min_size cannot exceed max_size".into(),
        ));
    }
    Ok(FileFilter {
        scope: build_scope_filter(
            query.official_id,
            query.source.take(),
            query.status.take(),
            query.disabled,
            query.ready,
            query.update_enabled,
            query.created_after,
            query.created_before,
            query.updated_after,
            query.updated_before,
            query.last_updated_after,
            query.last_updated_before,
        )?,
        keyword: normalize_text(query.keyword.take()),
        set_id: query.set_id,
        role: normalize_role(query.role.take())?,
        min_size: query.min_size,
        max_size: query.max_size,
    })
}

pub(super) fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_beatmapsets))
        .routes(routes!(get_beatmapset))
        .routes(routes!(list_beatmapset_beatmaps))
        .routes(routes!(list_beatmapset_files))
        .routes(routes!(list_beatmaps))
        .routes(routes!(list_files))
}

/// 分页查询本地谱面集.
#[utoipa::path(
    get,
    path = "/api/admin/beatmapsets",
    tag = "admin",
    params(BeatmapsetListQuery),
    responses(
        (status = 200, body = BeatmapsetPage),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn list_beatmapsets(
    State(state): State<AppState>,
    Query(query): Query<BeatmapsetListQuery>,
) -> Result<Json<BeatmapsetPage>, WebError> {
    Ok(Json(
        beatmapset_page(&state.jobs.mirror.db.pool, query).await?,
    ))
}

/// 查询本地谱面集管理详情.
#[utoipa::path(
    get,
    path = "/api/admin/beatmapsets/{id}",
    tag = "admin",
    params(("id" = u32, Path, description = "official beatmapset id")),
    responses(
        (status = 200, body = BeatmapsetDetail),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 404, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn get_beatmapset(
    State(state): State<AppState>,
    Path(id): Path<u32>,
) -> Result<Json<BeatmapsetDetail>, WebError> {
    let official_id = parse_official_id(id)?;
    let row = catalog_mapper::find_beatmapset_detail(&state.jobs.mirror.db.pool, official_id)
        .await?
        .ok_or_else(|| WebError::not_found(MissingReason::Missing))?;
    Ok(Json(BeatmapsetDetail::from(row)))
}

/// 分页查询指定谱面集的谱面.
#[utoipa::path(
    get,
    path = "/api/admin/beatmapsets/{id}/beatmaps",
    tag = "admin",
    params(
        ("id" = u32, Path, description = "official beatmapset id"),
        BeatmapListQuery
    ),
    responses(
        (status = 200, body = BeatmapPage),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn list_beatmapset_beatmaps(
    State(state): State<AppState>,
    Path(id): Path<u32>,
    Query(mut query): Query<BeatmapListQuery>,
) -> Result<Json<BeatmapPage>, WebError> {
    query.official_id = Some(parse_official_id(id)?);
    query.set_id = None;
    Ok(Json(beatmap_page(&state.jobs.mirror.db.pool, query).await?))
}

/// 分页查询指定谱面集的文件.
#[utoipa::path(
    get,
    path = "/api/admin/beatmapsets/{id}/files",
    tag = "admin",
    params(
        ("id" = u32, Path, description = "official beatmapset id"),
        FileListQuery
    ),
    responses(
        (status = 200, body = FilePage),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn list_beatmapset_files(
    State(state): State<AppState>,
    Path(id): Path<u32>,
    Query(mut query): Query<FileListQuery>,
) -> Result<Json<FilePage>, WebError> {
    query.official_id = Some(parse_official_id(id)?);
    query.set_id = None;
    Ok(Json(file_page(&state.jobs.mirror.db.pool, query).await?))
}

/// 分页查询本地谱面.
#[utoipa::path(
    get,
    path = "/api/admin/beatmaps",
    tag = "admin",
    params(BeatmapListQuery),
    responses(
        (status = 200, body = BeatmapPage),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn list_beatmaps(
    State(state): State<AppState>,
    Query(query): Query<BeatmapListQuery>,
) -> Result<Json<BeatmapPage>, WebError> {
    Ok(Json(beatmap_page(&state.jobs.mirror.db.pool, query).await?))
}

/// 分页查询本地文件.
#[utoipa::path(
    get,
    path = "/api/admin/files",
    tag = "admin",
    params(FileListQuery),
    responses(
        (status = 200, body = FilePage),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub async fn list_files(
    State(state): State<AppState>,
    Query(query): Query<FileListQuery>,
) -> Result<Json<FilePage>, WebError> {
    Ok(Json(file_page(&state.jobs.mirror.db.pool, query).await?))
}

async fn beatmapset_page(
    pool: &sqlx::PgPool,
    mut query: BeatmapsetListQuery,
) -> Result<BeatmapsetPage, WebError> {
    let (page, page_size, limit, offset) = page_params(query.page, query.page_size);
    let filters = build_beatmapset_filter(&mut query)?;
    let order = catalog_mapper::resolve_set_order(query.sort.as_deref(), query.order.as_deref())
        .map_err(map_order_error)?;
    let (total, rows) =
        catalog_mapper::fetch_beatmapset_page(pool, &filters, &order, limit, offset).await?;
    let items = rows.into_iter().map(BeatmapsetSummary::from).collect();
    Ok(BeatmapsetPage {
        items,
        pagination: pagination_for(page, page_size, total),
    })
}

async fn beatmap_page(
    pool: &sqlx::PgPool,
    mut query: BeatmapListQuery,
) -> Result<BeatmapPage, WebError> {
    let (page, page_size, limit, offset) = page_params(query.page, query.page_size);
    let filters = build_beatmap_filter(&mut query)?;
    let order =
        catalog_mapper::resolve_beatmap_order(query.sort.as_deref(), query.order.as_deref())
            .map_err(map_order_error)?;
    let (total, items) = catalog_mapper::fetch_beatmap_page(
        pool,
        &filters,
        &order,
        limit,
        offset,
        super::stars::ALGORITHM,
    )
    .await?;
    Ok(BeatmapPage {
        items,
        pagination: pagination_for(page, page_size, total),
    })
}

async fn file_page(pool: &sqlx::PgPool, mut query: FileListQuery) -> Result<FilePage, WebError> {
    let (page, page_size, limit, offset) = page_params(query.page, query.page_size);
    let filters = build_file_filter(&mut query)?;
    let order = catalog_mapper::resolve_file_order(query.sort.as_deref(), query.order.as_deref())
        .map_err(map_order_error)?;
    let (total, total_size, items) =
        catalog_mapper::fetch_file_page(pool, &filters, &order, limit, offset).await?;
    Ok(FilePage {
        items,
        pagination: pagination_for(page, page_size, total),
        total_size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_accepts_rfc3339_offsets_and_missing_time_filters() {
        let uri = "/?created_after=2026-12-20T08:00:00.123%2B08:00"
            .parse()
            .unwrap();
        let query = Query::<BeatmapsetListQuery>::try_from_uri(&uri).unwrap();
        assert_eq!(
            query.created_after,
            Some(time::macros::datetime!(2026-12-20 00:00:00.123 UTC))
        );
        assert_eq!(query.created_before, None);
    }

    #[test]
    fn large_page_uses_requested_size_for_offset_and_page_count() {
        let (page, size, limit, offset) = page_params(Some(2), Some(100_000));
        assert_eq!((page, size, limit, offset), (2, 100_000, 100_000, 100_000));
        assert_eq!(pagination_for(page, size, 200_000).total_pages, 2);
        assert_eq!(pagination_for(page, size, 200_001).total_pages, 3);
    }

    #[test]
    fn page_params_preserve_defaults_and_bounds() {
        assert_eq!(page_params(None, None), (1, 50, 50, 0));
        assert_eq!(page_params(Some(0), Some(0)), (1, 1, 1, 0));
        assert_eq!(
            page_params(Some(3), Some(100_001)),
            (3, 100_000, 100_000, 200_000)
        );
    }
}

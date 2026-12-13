//! 管理后台本地目录查询.
//!
//! 全部查询只读本地数据库, 不回源: 谱面集/谱面/文件列表以及谱面集管理详情.
//! 列表统一使用 page/page_size 页码分页 (默认 50, 上限 200), 返回
//! `items + pagination{page,page_size,total,total_pages}`; 谱面集列表先分页,
//! 再只对当页集合聚合数量/大小. 详情只返回统计, 明细通过
//! `/api/admin/beatmapsets/{id}/beatmaps` 与 `/api/admin/beatmapsets/{id}/files`
//! 分页获取, 避免详情返回无限量数组.
//!
//! 默认列表包含已禁用和未就绪的谱面集; `disabled` / `ready` 仅用于显式过滤.

use axum::{
    Json,
    extract::{Path, Query, State},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, QueryBuilder};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};

use super::{
    AppState,
    error::WebError,
    model::{ErrorBody, MissingReason},
};

const DEFAULT_PAGE_SIZE: u32 = 50;
const MAX_PAGE_SIZE: u32 = 200;
const LIKE_ESCAPE: &str = " ESCAPE '\\'";

/// 保留原始 `page` 语义; 返回值依次为 page, page_size, LIMIT, OFFSET.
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

const FILE_ROLES: &[&str] = &["osu", "audio", "background", "video", "storyboard", "other"];

fn normalize_role(value: Option<String>) -> Result<Option<String>, WebError> {
    match normalize_text(value).map(|value| value.to_ascii_lowercase()) {
        Some(value) if FILE_ROLES.contains(&value.as_str()) => Ok(Some(value)),
        Some(_) => Err(WebError::BadRequest("invalid file role".into())),
        None => Ok(None),
    }
}

/// 转义 LIKE 通配符, 配合 `ESCAPE '\'` 做字面量关键词匹配.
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

fn order_clause(
    sort: Option<&str>,
    order: Option<&str>,
    default_sort: &str,
    default_desc: bool,
    allowed: &[(&str, &str)],
    tie_breaker: &str,
) -> Result<String, WebError> {
    let sort = sort
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(default_sort);
    let expression = allowed
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(sort))
        .map(|(_, expression)| *expression)
        .ok_or_else(|| WebError::BadRequest(format!("invalid sort: {sort}")))?;
    let desc = match order.map(str::trim).filter(|value| !value.is_empty()) {
        None => default_desc,
        Some(value) if value.eq_ignore_ascii_case("asc") => false,
        Some(value) if value.eq_ignore_ascii_case("desc") => true,
        Some(value) => return Err(WebError::BadRequest(format!("invalid order: {value}"))),
    };
    Ok(format!(
        "{expression} {} NULLS LAST, {tie_breaker}",
        if desc { "DESC" } else { "ASC" }
    ))
}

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

// ---------------------------------------------------------------------------
// 响应模型
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, Serialize, ToSchema)]
pub struct SetStats {
    /// 谱面总数 (含非活跃谱面)
    pub beatmap_count: i64,
    /// 活跃谱面数
    pub active_beatmap_count: i64,
    /// 文件数
    pub file_count: i64,
    /// 文件总字节数
    pub total_size: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CatalogPagination {
    pub page: u32,
    pub page_size: u32,
    /// 过滤条件下的总行数
    pub total: i64,
    /// 总页数; 总行数为 0 时为 0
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
    /// 内部谱面集 ID
    pub id: i64,
    /// 官方谱面集 ID
    pub official_set_id: i64,
    /// 生效标题 (覆盖值优先)
    pub title: String,
    /// 生效艺术家
    pub artist: String,
    /// 生效作者
    pub creator: String,
    pub status: String,
    /// official | upload
    pub source: String,
    pub ready: bool,
    pub update_enabled: bool,
    /// 是否已禁用 (disabled_at 非空)
    pub disabled: bool,
    pub disabled_at: Option<DateTime<Utc>>,
    pub generation: i64,
    pub last_updated: Option<DateTime<Utc>>,
    pub last_checked_at: Option<DateTime<Utc>>,
    pub next_check_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// 同一次列表查询内聚合出的数量与大小
    pub stats: SetStats,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BeatmapsetPage {
    pub items: Vec<BeatmapsetSummary>,
    pub pagination: CatalogPagination,
}

#[derive(Debug, sqlx::FromRow, Serialize, ToSchema)]
pub struct BeatmapListView {
    /// 内部谱面 ID
    pub id: i64,
    /// 内部谱面集 ID
    pub set_id: i64,
    /// 官方谱面集 ID
    pub official_set_id: i64,
    /// 谱面集生效标题
    pub set_title: String,
    /// 官方谱面 ID
    pub beatmap_id: i64,
    pub checksum: Option<String>,
    pub difficulty: String,
    pub mode: i16,
    pub active: bool,
    pub audio_path: Option<String>,
    pub background_path: Option<String>,
    pub video_path: Option<String>,
    /// osu 文件的 blob 大小; blob 缺失时为空
    pub osu_size: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BeatmapPage {
    pub items: Vec<BeatmapListView>,
    pub pagination: CatalogPagination,
}

#[derive(Debug, sqlx::FromRow, Serialize, ToSchema)]
pub struct FileListView {
    pub id: i64,
    pub set_id: i64,
    pub official_set_id: i64,
    pub set_title: String,
    pub path: String,
    pub blob_hash: String,
    pub size: i64,
    /// osu | audio | background | video | storyboard | other
    pub role: String,
    pub referenced_video: bool,
    /// blob 当前状态; blob 行缺失时为空
    pub blob_status: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FilePage {
    pub items: Vec<FileListView>,
    pub pagination: CatalogPagination,
    /// 过滤条件下的文件总字节数 (整个过滤结果, 不是当前页)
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
    pub update_enabled: bool,
    pub disabled: bool,
    pub disabled_at: Option<DateTime<Utc>>,
    /// 禁用时写入 metadata.disable_reason 的原因
    pub disable_reason: Option<String>,
    pub upstream_state: Option<String>,
    pub last_updated: Option<DateTime<Utc>>,
    pub last_checked_at: Option<DateTime<Utc>>,
    pub next_check_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// 详情查询时只统计数量/大小, 不返回无限量谱面与文件数组
    pub stats: SetStats,
}

// ---------------------------------------------------------------------------
// 查询参数
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize, IntoParams)]
pub struct BeatmapsetListQuery {
    /// 页码, 从 1 开始, 默认 1
    pub page: Option<u32>,
    /// 每页数量, 默认 50, 最大 200
    pub page_size: Option<u32>,
    /// 关键词, 匹配生效标题/艺术家/作者/官方 ID
    pub keyword: Option<String>,
    /// 官方谱面集 ID 精确匹配 (兼容 official_set_id)
    #[serde(alias = "official_set_id")]
    pub official_id: Option<i64>,
    /// 来源: official | upload
    pub source: Option<String>,
    /// 状态字符串精确匹配
    pub status: Option<String>,
    /// 是否禁用; 不传则同时包含禁用与未禁用
    pub disabled: Option<bool>,
    /// 是否已就绪; 不传则包含未就绪
    pub ready: Option<bool>,
    /// 更新开关
    pub update_enabled: Option<bool>,
    /// created_at >= RFC3339
    pub created_after: Option<DateTime<Utc>>,
    /// created_at <= RFC3339
    pub created_before: Option<DateTime<Utc>>,
    /// updated_at >= RFC3339
    pub updated_after: Option<DateTime<Utc>>,
    /// updated_at <= RFC3339
    pub updated_before: Option<DateTime<Utc>>,
    /// last_updated >= RFC3339
    pub last_updated_after: Option<DateTime<Utc>>,
    /// last_updated <= RFC3339
    pub last_updated_before: Option<DateTime<Utc>>,
    /// 排序字段, 默认 updated_at
    pub sort: Option<String>,
    /// asc | desc, 默认 desc
    pub order: Option<String>,
}

#[derive(Debug, Default, Deserialize, IntoParams)]
pub struct BeatmapListQuery {
    /// 页码, 从 1 开始, 默认 1
    pub page: Option<u32>,
    /// 每页数量, 默认 50, 最大 200
    pub page_size: Option<u32>,
    /// 关键词, 匹配难度名/checksum/谱面 ID 及所属谱面集标题等
    pub keyword: Option<String>,
    /// 官方谱面集 ID 精确匹配
    #[serde(alias = "official_set_id")]
    pub official_id: Option<i64>,
    /// 内部谱面集 ID
    pub set_id: Option<i64>,
    /// 官方谱面 ID
    pub beatmap_id: Option<i64>,
    /// 模式 0..=3
    pub mode: Option<i16>,
    /// 是否活跃
    pub active: Option<bool>,
    /// 所属谱面集来源: official | upload
    pub source: Option<String>,
    /// 所属谱面集状态
    pub status: Option<String>,
    /// 所属谱面集是否禁用
    pub disabled: Option<bool>,
    /// 所属谱面集是否已就绪
    pub ready: Option<bool>,
    /// 所属谱面集更新开关
    pub update_enabled: Option<bool>,
    /// 所属谱面集 created_at >= RFC3339
    pub created_after: Option<DateTime<Utc>>,
    /// 所属谱面集 created_at <= RFC3339
    pub created_before: Option<DateTime<Utc>>,
    /// 所属谱面集 updated_at >= RFC3339
    pub updated_after: Option<DateTime<Utc>>,
    /// 所属谱面集 updated_at <= RFC3339
    pub updated_before: Option<DateTime<Utc>>,
    /// 所属谱面集 last_updated >= RFC3339
    pub last_updated_after: Option<DateTime<Utc>>,
    /// 所属谱面集 last_updated <= RFC3339
    pub last_updated_before: Option<DateTime<Utc>>,
    /// 排序字段, 默认 official_id
    pub sort: Option<String>,
    /// asc | desc, 默认 asc
    pub order: Option<String>,
}

#[derive(Debug, Default, Deserialize, IntoParams)]
pub struct FileListQuery {
    /// 页码, 从 1 开始, 默认 1
    pub page: Option<u32>,
    /// 每页数量, 默认 50, 最大 200
    pub page_size: Option<u32>,
    /// 关键词, 匹配路径/blob hash 及所属谱面集标题等
    pub keyword: Option<String>,
    /// 官方谱面集 ID 精确匹配
    #[serde(alias = "official_set_id")]
    pub official_id: Option<i64>,
    /// 内部谱面集 ID
    pub set_id: Option<i64>,
    /// 文件角色: osu | audio | background | video | storyboard | other
    pub role: Option<String>,
    /// 最小字节数
    pub min_size: Option<i64>,
    /// 最大字节数
    pub max_size: Option<i64>,
    /// 所属谱面集来源: official | upload
    pub source: Option<String>,
    /// 所属谱面集状态
    pub status: Option<String>,
    /// 所属谱面集是否禁用
    pub disabled: Option<bool>,
    /// 所属谱面集是否已就绪
    pub ready: Option<bool>,
    /// 所属谱面集更新开关
    pub update_enabled: Option<bool>,
    /// 所属谱面集 created_at >= RFC3339
    pub created_after: Option<DateTime<Utc>>,
    /// 所属谱面集 created_at <= RFC3339
    pub created_before: Option<DateTime<Utc>>,
    /// 所属谱面集 updated_at >= RFC3339
    pub updated_after: Option<DateTime<Utc>>,
    /// 所属谱面集 updated_at <= RFC3339
    pub updated_before: Option<DateTime<Utc>>,
    /// 所属谱面集 last_updated >= RFC3339
    pub last_updated_after: Option<DateTime<Utc>>,
    /// 所属谱面集 last_updated <= RFC3339
    pub last_updated_before: Option<DateTime<Utc>>,
    /// 排序字段, 默认 path
    pub sort: Option<String>,
    /// asc | desc, 默认 asc
    pub order: Option<String>,
}

// ---------------------------------------------------------------------------
// 过滤条件
// ---------------------------------------------------------------------------

/// 三个列表共用的谱面集维度过滤, SQL 中谱面集统一别名为 `s`.
#[derive(Debug, Default)]
struct SetScopeFilters {
    official_id: Option<i64>,
    source: Option<String>,
    status: Option<String>,
    disabled: Option<bool>,
    ready: Option<bool>,
    update_enabled: Option<bool>,
    created_after: Option<DateTime<Utc>>,
    created_before: Option<DateTime<Utc>>,
    updated_after: Option<DateTime<Utc>>,
    updated_before: Option<DateTime<Utc>>,
    last_updated_after: Option<DateTime<Utc>>,
    last_updated_before: Option<DateTime<Utc>>,
}

impl SetScopeFilters {
    #[allow(clippy::too_many_arguments)]
    fn build(
        official_id: Option<i64>,
        source: Option<String>,
        status: Option<String>,
        disabled: Option<bool>,
        ready: Option<bool>,
        update_enabled: Option<bool>,
        created_after: Option<DateTime<Utc>>,
        created_before: Option<DateTime<Utc>>,
        updated_after: Option<DateTime<Utc>>,
        updated_before: Option<DateTime<Utc>>,
        last_updated_after: Option<DateTime<Utc>>,
        last_updated_before: Option<DateTime<Utc>>,
    ) -> Result<Self, WebError> {
        Ok(Self {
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

    fn from_beatmapset_query(query: &BeatmapsetListQuery) -> Result<Self, WebError> {
        Self::build(
            query.official_id,
            query.source.clone(),
            query.status.clone(),
            query.disabled,
            query.ready,
            query.update_enabled,
            query.created_after.clone(),
            query.created_before.clone(),
            query.updated_after.clone(),
            query.updated_before.clone(),
            query.last_updated_after.clone(),
            query.last_updated_before.clone(),
        )
    }

    fn from_beatmap_query(query: &BeatmapListQuery) -> Result<Self, WebError> {
        Self::build(
            query.official_id,
            query.source.clone(),
            query.status.clone(),
            query.disabled,
            query.ready,
            query.update_enabled,
            query.created_after.clone(),
            query.created_before.clone(),
            query.updated_after.clone(),
            query.updated_before.clone(),
            query.last_updated_after.clone(),
            query.last_updated_before.clone(),
        )
    }

    fn from_file_query(query: &FileListQuery) -> Result<Self, WebError> {
        Self::build(
            query.official_id,
            query.source.clone(),
            query.status.clone(),
            query.disabled,
            query.ready,
            query.update_enabled,
            query.created_after.clone(),
            query.created_before.clone(),
            query.updated_after.clone(),
            query.updated_before.clone(),
            query.last_updated_after.clone(),
            query.last_updated_before.clone(),
        )
    }

    fn push(&self, qb: &mut QueryBuilder<'_, Postgres>) {
        if let Some(official_id) = self.official_id {
            qb.push(" AND s.official_set_id = ").push_bind(official_id);
        }
        if let Some(source) = &self.source {
            qb.push(" AND s.source = ").push_bind(source.clone());
        }
        if let Some(status) = &self.status {
            qb.push(" AND s.status = ").push_bind(status.clone());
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
        if let Some(value) = self.created_after.clone() {
            qb.push(" AND s.created_at >= ").push_bind(value);
        }
        if let Some(value) = self.created_before.clone() {
            qb.push(" AND s.created_at <= ").push_bind(value);
        }
        if let Some(value) = self.updated_after.clone() {
            qb.push(" AND s.updated_at >= ").push_bind(value);
        }
        if let Some(value) = self.updated_before.clone() {
            qb.push(" AND s.updated_at <= ").push_bind(value);
        }
        if let Some(value) = self.last_updated_after.clone() {
            qb.push(" AND s.last_updated >= ").push_bind(value);
        }
        if let Some(value) = self.last_updated_before.clone() {
            qb.push(" AND s.last_updated <= ").push_bind(value);
        }
    }
}

fn push_set_keyword(qb: &mut QueryBuilder<'_, Postgres>, keyword: &str) {
    let pattern = like_pattern(keyword);
    qb.push(" AND (COALESCE(s.title_override, s.title) ILIKE ")
        .push_bind(pattern.clone())
        .push(LIKE_ESCAPE)
        .push(" OR COALESCE(s.artist_override, s.artist) ILIKE ")
        .push_bind(pattern.clone())
        .push(LIKE_ESCAPE)
        .push(" OR COALESCE(s.creator_override, s.creator) ILIKE ")
        .push_bind(pattern.clone())
        .push(LIKE_ESCAPE)
        .push(" OR s.official_set_id::text ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(")");
}

fn push_beatmap_keyword(qb: &mut QueryBuilder<'_, Postgres>, keyword: &str) {
    let pattern = like_pattern(keyword);
    qb.push(" AND (m.difficulty ILIKE ")
        .push_bind(pattern.clone())
        .push(LIKE_ESCAPE)
        .push(" OR m.checksum ILIKE ")
        .push_bind(pattern.clone())
        .push(LIKE_ESCAPE)
        .push(" OR m.beatmap_id::text ILIKE ")
        .push_bind(pattern.clone())
        .push(LIKE_ESCAPE)
        .push(" OR s.official_set_id::text ILIKE ")
        .push_bind(pattern.clone())
        .push(LIKE_ESCAPE)
        .push(" OR COALESCE(s.title_override, s.title) ILIKE ")
        .push_bind(pattern.clone())
        .push(LIKE_ESCAPE)
        .push(" OR COALESCE(s.artist_override, s.artist) ILIKE ")
        .push_bind(pattern.clone())
        .push(LIKE_ESCAPE)
        .push(" OR COALESCE(s.creator_override, s.creator) ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(")");
}

fn push_file_keyword(qb: &mut QueryBuilder<'_, Postgres>, keyword: &str) {
    let pattern = like_pattern(keyword);
    qb.push(" AND (f.path ILIKE ")
        .push_bind(pattern.clone())
        .push(LIKE_ESCAPE)
        .push(" OR f.blob_hash ILIKE ")
        .push_bind(pattern.clone())
        .push(LIKE_ESCAPE)
        .push(" OR s.official_set_id::text ILIKE ")
        .push_bind(pattern.clone())
        .push(LIKE_ESCAPE)
        .push(" OR COALESCE(s.title_override, s.title) ILIKE ")
        .push_bind(pattern.clone())
        .push(LIKE_ESCAPE)
        .push(" OR COALESCE(s.artist_override, s.artist) ILIKE ")
        .push_bind(pattern.clone())
        .push(LIKE_ESCAPE)
        .push(" OR COALESCE(s.creator_override, s.creator) ILIKE ")
        .push_bind(pattern)
        .push(LIKE_ESCAPE)
        .push(")");
}

#[derive(Debug, Default)]
struct BeatmapsetFilters {
    scope: SetScopeFilters,
    keyword: Option<String>,
}

impl BeatmapsetFilters {
    fn from_query(query: &BeatmapsetListQuery) -> Result<Self, WebError> {
        Ok(Self {
            scope: SetScopeFilters::from_beatmapset_query(query)?,
            keyword: normalize_text(query.keyword.clone()),
        })
    }

    fn push(&self, qb: &mut QueryBuilder<'_, Postgres>) {
        self.scope.push(qb);
        if let Some(keyword) = self.keyword.as_deref() {
            push_set_keyword(qb, keyword);
        }
    }
}

#[derive(Debug, Default)]
struct BeatmapFilters {
    scope: SetScopeFilters,
    keyword: Option<String>,
    set_id: Option<i64>,
    beatmap_id: Option<i64>,
    mode: Option<i16>,
    active: Option<bool>,
}

impl BeatmapFilters {
    fn from_query(query: &BeatmapListQuery) -> Result<Self, WebError> {
        if query.mode.is_some_and(|mode| !(0..=3).contains(&mode)) {
            return Err(WebError::BadRequest("mode must be between 0 and 3".into()));
        }
        Ok(Self {
            scope: SetScopeFilters::from_beatmap_query(query)?,
            keyword: normalize_text(query.keyword.clone()),
            set_id: query.set_id,
            beatmap_id: query.beatmap_id,
            mode: query.mode,
            active: query.active,
        })
    }

    fn push(&self, qb: &mut QueryBuilder<'_, Postgres>) {
        self.scope.push(qb);
        if let Some(keyword) = self.keyword.as_deref() {
            push_beatmap_keyword(qb, keyword);
        }
        if let Some(set_id) = self.set_id {
            qb.push(" AND m.set_id = ").push_bind(set_id);
        }
        if let Some(beatmap_id) = self.beatmap_id {
            qb.push(" AND m.beatmap_id = ").push_bind(beatmap_id);
        }
        if let Some(mode) = self.mode {
            qb.push(" AND m.mode = ").push_bind(mode);
        }
        if let Some(active) = self.active {
            qb.push(" AND m.active = ").push_bind(active);
        }
    }
}

#[derive(Debug, Default)]
struct FileFilters {
    scope: SetScopeFilters,
    keyword: Option<String>,
    set_id: Option<i64>,
    role: Option<String>,
    min_size: Option<i64>,
    max_size: Option<i64>,
}

impl FileFilters {
    fn from_query(query: &FileListQuery) -> Result<Self, WebError> {
        if query.min_size.is_some_and(|size| size < 0)
            || query.max_size.is_some_and(|size| size < 0)
        {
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
        Ok(Self {
            scope: SetScopeFilters::from_file_query(query)?,
            keyword: normalize_text(query.keyword.clone()),
            set_id: query.set_id,
            role: normalize_role(query.role.clone())?,
            min_size: query.min_size,
            max_size: query.max_size,
        })
    }

    fn push(&self, qb: &mut QueryBuilder<'_, Postgres>) {
        self.scope.push(qb);
        if let Some(keyword) = self.keyword.as_deref() {
            push_file_keyword(qb, keyword);
        }
        if let Some(set_id) = self.set_id {
            qb.push(" AND f.set_id = ").push_bind(set_id);
        }
        if let Some(role) = &self.role {
            qb.push(" AND f.role = ").push_bind(role.clone());
        }
        if let Some(min_size) = self.min_size {
            qb.push(" AND f.size >= ").push_bind(min_size);
        }
        if let Some(max_size) = self.max_size {
            qb.push(" AND f.size <= ").push_bind(max_size);
        }
    }
}

// ---------------------------------------------------------------------------
// SQL 片段与行类型
// ---------------------------------------------------------------------------

/// 先按过滤与排序分页, 后续只对本页集合聚合, 避免整表 GROUP BY.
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
       (s.disabled_at IS NOT NULL) AS disabled,
       s.disabled_at, s.last_updated, s.last_checked_at, s.next_check_at,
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

const BEATMAP_LIST_SELECT: &str = r#"
SELECT m.id, m.set_id, s.official_set_id,
       COALESCE(s.title_override, s.title) AS set_title,
       m.beatmap_id, m.checksum, m.difficulty, m.mode, m.active,
       m.audio_path, m.background_path, m.video_path,
       b.size AS osu_size
FROM beatmaps m
JOIN beatmapsets s ON s.id = m.set_id
LEFT JOIN blobs b ON b.hash = m.osu_blob_hash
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

#[derive(Debug, sqlx::FromRow)]
struct BeatmapsetListRow {
    id: i64,
    official_set_id: i64,
    title: String,
    artist: String,
    creator: String,
    status: String,
    source: String,
    ready: bool,
    update_enabled: bool,
    disabled: bool,
    disabled_at: Option<DateTime<Utc>>,
    generation: i64,
    last_updated: Option<DateTime<Utc>>,
    last_checked_at: Option<DateTime<Utc>>,
    next_check_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    beatmap_count: i64,
    active_beatmap_count: i64,
    file_count: i64,
    total_size: i64,
}

impl BeatmapsetSummary {
    fn from_row(row: BeatmapsetListRow) -> Self {
        Self {
            id: row.id,
            official_set_id: row.official_set_id,
            title: row.title,
            artist: row.artist,
            creator: row.creator,
            status: row.status,
            source: row.source,
            ready: row.ready,
            update_enabled: row.update_enabled,
            disabled: row.disabled,
            disabled_at: row.disabled_at,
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

#[derive(Debug, sqlx::FromRow)]
struct BeatmapsetDetailRow {
    id: i64,
    official_set_id: i64,
    title: String,
    artist: String,
    creator: String,
    title_override: Option<String>,
    artist_override: Option<String>,
    creator_override: Option<String>,
    status: String,
    source: String,
    generation: i64,
    ready: bool,
    update_enabled: bool,
    disabled: bool,
    disabled_at: Option<DateTime<Utc>>,
    disable_reason: Option<String>,
    upstream_state: Option<String>,
    last_updated: Option<DateTime<Utc>>,
    last_checked_at: Option<DateTime<Utc>>,
    next_check_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    beatmap_count: i64,
    active_beatmap_count: i64,
    file_count: i64,
    total_size: i64,
}

// ---------------------------------------------------------------------------
// 路由
// ---------------------------------------------------------------------------

pub(super) fn router() -> OpenApiRouter<super::AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_beatmapsets))
        .routes(routes!(get_beatmapset))
        .routes(routes!(list_beatmapset_beatmaps))
        .routes(routes!(list_beatmapset_files))
        .routes(routes!(list_beatmaps))
        .routes(routes!(list_files))
}

// ---------------------------------------------------------------------------
// 处理器
// ---------------------------------------------------------------------------

/// 分页查询本地谱面集, 默认包含禁用与未就绪项.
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

/// 按官方 ID 查询本地谱面集管理详情; 只返回统计, 不返回谱面/文件数组.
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
    let pool = &state.jobs.mirror.db.pool;
    let row = sqlx::query_as::<_, BeatmapsetDetailRow>(SET_DETAIL_SELECT)
        .bind(official_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| WebError::not_found(MissingReason::Missing))?;

    let stats = SetStats {
        beatmap_count: row.beatmap_count,
        active_beatmap_count: row.active_beatmap_count,
        file_count: row.file_count,
        total_size: row.total_size,
    };

    Ok(Json(BeatmapsetDetail {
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
    }))
}

/// 分页查询指定谱面集的谱面, 复用 /api/admin/beatmaps 的筛选与排序.
/// 路径中的官方 ID 优先于查询串里的 official_id, 并忽略内部 set_id.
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

/// 分页查询指定谱面集的文件, 复用 /api/admin/files 的筛选与排序.
/// 路径中的官方 ID 优先于查询串里的 official_id, 并忽略内部 set_id.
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

/// 分页查询本地文件, 并返回过滤条件下的文件数与总字节数.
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

// ---------------------------------------------------------------------------
// 列表查询助手: 三个列表端点与两个谱面集别名端点共用
// ---------------------------------------------------------------------------

async fn beatmapset_page(
    pool: &PgPool,
    query: BeatmapsetListQuery,
) -> Result<BeatmapsetPage, WebError> {
    let (page, page_size, limit, offset) = page_params(query.page, query.page_size);
    let filters = BeatmapsetFilters::from_query(&query)?;
    let order = order_clause(
        query.sort.as_deref(),
        query.order.as_deref(),
        "updated_at",
        true,
        SET_SORTS,
        "s.id DESC",
    )?;

    let mut count = QueryBuilder::<Postgres>::new(SET_COUNT_SELECT);
    filters.push(&mut count);
    let total = count.build_query_scalar::<i64>().fetch_one(pool).await?;

    // page_rows CTE 先完成过滤/排序/LIMIT/OFFSET, 外层只对本页 id 集合聚合.
    let mut rows = QueryBuilder::<Postgres>::new(SET_PAGE_INNER_SELECT);
    filters.push(&mut rows);
    rows.push(" ORDER BY ")
        .push(order.as_str())
        .push(" LIMIT ")
        .push_bind(limit)
        .push(" OFFSET ")
        .push_bind(offset)
        .push(SET_PAGE_OUTER_SELECT)
        .push(" ORDER BY ")
        .push(order.as_str());
    let rows = rows
        .build_query_as::<BeatmapsetListRow>()
        .fetch_all(pool)
        .await?;

    let items = rows.into_iter().map(BeatmapsetSummary::from_row).collect();
    Ok(BeatmapsetPage {
        items,
        pagination: pagination_for(page, page_size, total),
    })
}

async fn beatmap_page(pool: &PgPool, query: BeatmapListQuery) -> Result<BeatmapPage, WebError> {
    let (page, page_size, limit, offset) = page_params(query.page, query.page_size);
    let filters = BeatmapFilters::from_query(&query)?;
    let order = order_clause(
        query.sort.as_deref(),
        query.order.as_deref(),
        "official_id",
        false,
        BEATMAP_SORTS,
        "m.beatmap_id ASC",
    )?;

    let mut count = QueryBuilder::<Postgres>::new(BEATMAP_COUNT_SELECT);
    filters.push(&mut count);
    let total = count.build_query_scalar::<i64>().fetch_one(pool).await?;

    let mut rows = QueryBuilder::<Postgres>::new(BEATMAP_LIST_SELECT);
    filters.push(&mut rows);
    rows.push(" ORDER BY ")
        .push(order.as_str())
        .push(" LIMIT ")
        .push_bind(limit)
        .push(" OFFSET ")
        .push_bind(offset);
    let items = rows
        .build_query_as::<BeatmapListView>()
        .fetch_all(pool)
        .await?;

    Ok(BeatmapPage {
        items,
        pagination: pagination_for(page, page_size, total),
    })
}

async fn file_page(pool: &PgPool, query: FileListQuery) -> Result<FilePage, WebError> {
    let (page, page_size, limit, offset) = page_params(query.page, query.page_size);
    let filters = FileFilters::from_query(&query)?;
    let order = order_clause(
        query.sort.as_deref(),
        query.order.as_deref(),
        "path",
        false,
        FILE_SORTS,
        "f.id ASC",
    )?;

    let mut summary = QueryBuilder::<Postgres>::new(FILE_SUMMARY_SELECT);
    filters.push(&mut summary);
    let (total, total_size) = summary
        .build_query_as::<(i64, i64)>()
        .fetch_one(pool)
        .await?;

    let mut rows = QueryBuilder::<Postgres>::new(FILE_LIST_SELECT);
    filters.push(&mut rows);
    rows.push(" ORDER BY ")
        .push(order.as_str())
        .push(" LIMIT ")
        .push_bind(limit)
        .push(" OFFSET ")
        .push_bind(offset);
    let items = rows
        .build_query_as::<FileListView>()
        .fetch_all(pool)
        .await?;

    Ok(FilePage {
        items,
        pagination: pagination_for(page, page_size, total),
        total_size,
    })
}

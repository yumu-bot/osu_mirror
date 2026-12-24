use axum::{
    Json,
    extract::{Query, State},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::{
    entity::search::Card,
    mapper::search::{self as search_mapper, SearchParams},
};

use super::{AppState, error::WebError};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct SearchQuery {
    q: Option<String>,
    mode: Option<i16>,
    page: Option<u32>,
    bid: Option<u32>,
    min_stars: Option<f64>,
    max_stars: Option<f64>,
    min_length: Option<f64>,
    max_length: Option<f64>,
    min_bpm: Option<f64>,
    max_bpm: Option<f64>,
    min_ar: Option<f64>,
    max_ar: Option<f64>,
    min_cs: Option<f64>,
    max_cs: Option<f64>,
    min_od: Option<f64>,
    max_od: Option<f64>,
    min_hp: Option<f64>,
    max_hp: Option<f64>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct SearchResults {
    items: Vec<Card>,
    has_more: bool,
    total: i64,
}

#[utoipa::path(get, path = "/api/beatmapsets", tag = "public", params(SearchQuery),
    responses((status = 200, body = SearchResults), (status = 400, description = "查询参数非法"))
)]
pub(super) async fn search(
    State(state): State<AppState>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<SearchResults>, WebError> {
    const PAGE_SIZE: usize = 24;
    let page = query.page.unwrap_or(1);
    let q = query.q.as_deref().unwrap_or_default().trim();
    if page == 0
        || query.bid == Some(0)
        || query.mode.is_some_and(|m| !(0..=3).contains(&m))
        || q.len() > 512
    {
        return Err(WebError::BadRequest("invalid search parameters".into()));
    }
    let numeric_id = q
        .parse::<u32>()
        .ok()
        .filter(|&id| id != 0 && !q.starts_with('+'))
        .map(i64::from);
    let ranges = [
        (query.min_stars, query.max_stars),
        (query.min_length, query.max_length),
        (query.min_bpm, query.max_bpm),
        (query.min_ar, query.max_ar),
        (query.min_cs, query.max_cs),
        (query.min_od, query.max_od),
        (query.min_hp, query.max_hp),
    ];
    if ranges.iter().any(|&(lo, hi)| {
        lo.is_some_and(|v| !v.is_finite())
            || hi.is_some_and(|v| !v.is_finite())
            || lo.zip(hi).is_some_and(|(a, b)| a > b)
    }) {
        return Err(WebError::BadRequest("invalid search range".into()));
    }
    let mut pattern = String::with_capacity(q.len() + 2);
    pattern.push('%');
    for ch in q.chars() {
        if matches!(ch, '!' | '%' | '_') {
            pattern.push('!');
        }
        pattern.push(ch);
    }
    pattern.push('%');
    let offset = i64::from(page - 1) * PAGE_SIZE as i64;
    let params = SearchParams {
        query: q,
        mode: query.mode,
        bid: query.bid.map(i64::from),
        limit: PAGE_SIZE as i64,
        offset,
        numeric_id,
        pattern: &pattern,
        ranges,
        algorithm: super::stars::ALGORITHM,
    };
    let (total, items) =
        search_mapper::search_beatmapsets(&state.jobs.mirror.db.pool, &params).await?;
    Ok(Json(SearchResults {
        items,
        total,
        has_more: offset + (PAGE_SIZE as i64) < total,
    }))
}

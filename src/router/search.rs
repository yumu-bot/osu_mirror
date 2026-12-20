use axum::{
    Json,
    extract::{Query, State},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::{AppState, error::WebError};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct SearchQuery {
    q: Option<String>,
    mode: Option<i16>,
    page: Option<u32>,
    bid: Option<u32>,
}

#[derive(Serialize, sqlx::FromRow, ToSchema)]
pub(super) struct Card {
    sid: i64,
    title: String,
    artist: String,
    creator: String,
    bid: i64,
    mode: i16,
    difficulty: String,
    difficulty_count: i64,
    has_background: bool,
    has_video: bool,
}

#[derive(Serialize, ToSchema)]
pub(super) struct SearchResults {
    items: Vec<Card>,
    has_more: bool,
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
    let mut items = sqlx::query_as::<_, Card>(
        r#"SELECT s.official_set_id AS sid, coalesce(s.title_override, s.title) AS title,
                  coalesce(s.artist_override, s.artist) AS artist,
                  coalesce(s.creator_override, s.creator) AS creator,
                  b.beatmap_id AS bid, b.mode, b.difficulty, b.has_background,
                  (SELECT count(*) FROM beatmaps WHERE set_id = s.id AND active) AS difficulty_count,
                  EXISTS(SELECT 1 FROM beatmaps WHERE set_id = s.id AND active AND video_path IS NOT NULL) AS has_video
           FROM beatmapsets s
           JOIN LATERAL (
               SELECT beatmap_id, mode, difficulty, background_path IS NOT NULL AS has_background
               FROM beatmaps WHERE set_id = s.id AND active
                 AND ($2::smallint IS NULL OR mode = $2)
                 AND ($3::bigint IS NULL OR beatmap_id = $3)
               ORDER BY (beatmap_id = $6::bigint) DESC, has_background DESC, beatmap_id LIMIT 1
           ) b ON true
           WHERE s.ready AND s.disabled_at IS NULL
             AND ($3::bigint IS NULL OR s.id = (SELECT set_id FROM beatmaps WHERE beatmap_id = $3))
             AND ($1 = '' OR s.official_set_id = $6
                  OR s.id = (SELECT set_id FROM beatmaps WHERE beatmap_id = $6 AND active
                             AND ($2 IS NULL OR mode = $2))
                  OR strpos(lower(coalesce(s.title_override, s.title)), lower($1)) > 0
                  OR strpos(lower(coalesce(s.artist_override, s.artist)), lower($1)) > 0
                  OR strpos(lower(coalesce(s.creator_override, s.creator)), lower($1)) > 0)
           ORDER BY CASE WHEN b.beatmap_id = $6 THEN 0 WHEN s.official_set_id = $6 THEN 1 ELSE 2 END,
                    s.updated_at DESC, s.id DESC LIMIT $4 OFFSET $5"#,
    )
    .bind(q)
    .bind(query.mode)
    .bind(query.bid.map(i64::from))
    .bind(PAGE_SIZE as i64 + 1)
    .bind(i64::from(page - 1) * PAGE_SIZE as i64)
    .bind(numeric_id)
    .fetch_all(&state.jobs.mirror.db.pool)
    .await?;
    let has_more = items.len() > PAGE_SIZE;
    items.truncate(PAGE_SIZE);
    Ok(Json(SearchResults { items, has_more }))
}

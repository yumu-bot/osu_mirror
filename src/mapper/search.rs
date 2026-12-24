use sqlx::PgPool;

use crate::entity::search::Card;

const SEARCH_SQL: &str = include_str!("../../db/search.sql");

pub struct SearchParams<'a> {
    pub query: &'a str,
    pub mode: Option<i16>,
    pub bid: Option<i64>,
    pub limit: i64,
    pub offset: i64,
    pub numeric_id: Option<i64>,
    pub pattern: &'a str,
    pub ranges: [(Option<f64>, Option<f64>); 7],
    pub algorithm: &'a str,
}

pub async fn search_beatmapsets(
    pool: &PgPool,
    params: &SearchParams<'_>,
) -> sqlx::Result<(i64, Vec<Card>)> {
    let mut request = sqlx::query_as::<_, (i64, sqlx::types::Json<Vec<Card>>)>(SEARCH_SQL)
        .bind(params.query)
        .bind(params.mode)
        .bind(params.bid)
        .bind(params.limit)
        .bind(params.offset)
        .bind(params.numeric_id)
        .bind(params.pattern);
    for (lo, hi) in params.ranges {
        request = request.bind(lo).bind(hi);
    }
    let (total, sqlx::types::Json(items)) = request.bind(params.algorithm).fetch_one(pool).await?;
    Ok((total, items))
}

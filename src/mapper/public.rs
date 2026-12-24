use std::collections::HashSet;

use sqlx::PgPool;

pub async fn ready_official_set_ids(pool: &PgPool, ids: &[u32]) -> sqlx::Result<HashSet<u32>> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let id_list: Vec<i64> = ids.iter().map(|&id| i64::from(id)).collect();
    let rows = sqlx::query_scalar::<_, i64>(
        "SELECT official_set_id
         FROM beatmapsets
         WHERE official_set_id = ANY($1) AND ready AND disabled_at IS NULL",
    )
    .bind(&id_list)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|id| u32::try_from(id).ok())
        .collect())
}

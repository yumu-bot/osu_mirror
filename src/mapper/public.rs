use std::collections::HashSet;

use sqlx::PgPool;

use crate::entity::public::SetBeatmapRow;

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

pub async fn set_beatmaps_with_stars(
    pool: &PgPool,
    set_id: i64,
    algorithm: &str,
) -> sqlx::Result<Vec<SetBeatmapRow>> {
    sqlx::query_as::<_, SetBeatmapRow>(
        "SELECT b.beatmap_id, b.difficulty, b.mode, b.video_path,
                COALESCE(c.stars, b.official_stars) AS stars,
                b.bpm, b.ar, b.cs, b.od, b.hp,
                b.total_length, b.hit_length, b.max_combo,
                b.count_circles, b.count_sliders, b.count_spinners
         FROM beatmaps b
         LEFT JOIN star_generations g ON g.bid = 0
         LEFT JOIN star_generations m ON m.bid = b.beatmap_id
         LEFT JOIN beatmap_star_cache c
           ON c.bid = b.beatmap_id
          AND c.content_hash = b.osu_blob_hash
          AND c.target = b.mode
          AND c.mods = '[]'::jsonb
          AND c.rate = 1
          AND c.algorithm = $2
          AND c.global_epoch = COALESCE(g.generation, 0)
          AND c.map_epoch = COALESCE(m.generation, 0)
         WHERE b.set_id = $1 AND b.active
         ORDER BY b.mode, COALESCE(c.stars, b.official_stars) NULLS LAST, b.beatmap_id",
    )
    .bind(set_id)
    .bind(algorithm)
    .fetch_all(pool)
    .await
}

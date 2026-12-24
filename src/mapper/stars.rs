use serde_json::Value;
use sqlx::PgPool;

use crate::entity::stars::StarInputRow;

pub struct StarCacheLookup<'a> {
    pub bid: i64,
    pub content_hash: &'a str,
    pub target: i16,
    pub mods: &'a Value,
    pub rate: f64,
    pub algorithm: &'a str,
    pub global_epoch: i64,
    pub map_epoch: i64,
}

pub struct StarCacheInsert<'a> {
    pub bid: i64,
    pub content_hash: &'a str,
    pub target: i16,
    pub mods: &'a Value,
    pub rate: f64,
    pub algorithm: &'a str,
    pub global_epoch: i64,
    pub map_epoch: i64,
    pub stars: f64,
}

pub async fn find_star_input(pool: &PgPool, bid: i64) -> sqlx::Result<Option<StarInputRow>> {
    sqlx::query_as::<_, StarInputRow>(
        "SELECT osu_blob_hash, mode, global_epoch, map_epoch
         FROM star_inputs
         WHERE bid = $1 AND osu_blob_hash IS NOT NULL",
    )
    .bind(bid)
    .fetch_optional(pool)
    .await
}

pub async fn find_cached_stars(
    pool: &PgPool,
    lookup: &StarCacheLookup<'_>,
) -> sqlx::Result<Option<f64>> {
    sqlx::query_scalar::<_, f64>(
        "SELECT c.stars
         FROM beatmap_star_cache c
         JOIN star_inputs v USING (bid, global_epoch, map_epoch)
         WHERE bid = $1
           AND content_hash = $2
           AND v.osu_blob_hash = content_hash
           AND target = $3
           AND mods = $4
           AND rate = $5
           AND algorithm = $6
           AND global_epoch = $7
           AND map_epoch = $8",
    )
    .bind(lookup.bid)
    .bind(lookup.content_hash)
    .bind(lookup.target)
    .bind(lookup.mods)
    .bind(lookup.rate)
    .bind(lookup.algorithm)
    .bind(lookup.global_epoch)
    .bind(lookup.map_epoch)
    .fetch_optional(pool)
    .await
}

pub async fn insert_star_cache(pool: &PgPool, entry: &StarCacheInsert<'_>) -> sqlx::Result<u64> {
    let result = sqlx::query(
        "INSERT INTO beatmap_star_cache (
             bid, content_hash, target, mods, rate, algorithm, global_epoch, map_epoch, stars
         )
         SELECT bid, osu_blob_hash, $3, $4, $5, $6, global_epoch, map_epoch, $9
         FROM star_inputs
         WHERE bid = $1
           AND osu_blob_hash = $2
           AND global_epoch = $7
           AND map_epoch = $8
         ON CONFLICT DO NOTHING",
    )
    .bind(entry.bid)
    .bind(entry.content_hash)
    .bind(entry.target)
    .bind(entry.mods)
    .bind(entry.rate)
    .bind(entry.algorithm)
    .bind(entry.global_epoch)
    .bind(entry.map_epoch)
    .bind(entry.stars)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

pub async fn bump_star_generation(pool: &PgPool, bid: i64) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO star_generations AS g VALUES ($1, 1)
         ON CONFLICT (bid) DO UPDATE SET generation = g.generation + 1",
    )
    .bind(bid)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn prune_stale_star_cache(pool: &PgPool, algorithm: &str) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM beatmap_star_cache
         WHERE ctid IN (
             SELECT c.ctid
             FROM beatmap_star_cache c
             WHERE c.algorithm <> $1
                OR NOT EXISTS (
                    SELECT FROM star_inputs v
                    WHERE v.bid = c.bid
                      AND v.osu_blob_hash = c.content_hash
                      AND v.global_epoch = c.global_epoch
                      AND v.map_epoch = c.map_epoch
                )
             LIMIT 2000
         )",
    )
    .bind(algorithm)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list_uncached_nomod_bids(
    pool: &PgPool,
    cursor: i64,
    algorithm: &str,
) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar::<_, i64>(
        "SELECT v.bid
         FROM star_inputs v
         WHERE v.bid > $1
           AND v.osu_blob_hash IS NOT NULL
           AND NOT EXISTS (
               SELECT FROM beatmap_star_cache c
               WHERE c.bid = v.bid
                 AND c.content_hash = v.osu_blob_hash
                 AND c.target = v.mode
                 AND c.mods = '[]'::jsonb
                 AND c.rate = 1
                 AND c.algorithm = $2
                 AND c.global_epoch = v.global_epoch
                 AND c.map_epoch = v.map_epoch
           )
         ORDER BY v.bid
         LIMIT 64",
    )
    .bind(cursor)
    .bind(algorithm)
    .fetch_all(pool)
    .await
}

use sqlx::PgPool;

use crate::entity::users::LocalSetRow;

const LOCAL_AVAILABILITY_SQL: &str = r#"
SELECT
    s.official_set_id,
    coalesce(s.title_override, s.title) AS title,
    coalesce(s.artist_override, s.artist) AS artist,
    coalesce(s.creator_override, s.creator) AS creator,
    s.status,
    s.ready,
    s.disabled_at IS NOT NULL AS disabled,
    EXISTS (
        SELECT 1
        FROM jobs j
        WHERE j.beatmapset_id = s.id
          AND j.kind IN ('prepare_set', 'import', 'check_update')
          AND j.state IN ('queued', 'running')
    ) AS has_active_job,
    b.rep_bid,
    coalesce(f.file_count, 0) AS file_count,
    coalesce(f.raw_bytes, 0) AS raw_bytes
FROM beatmapsets s
LEFT JOIN LATERAL (
    SELECT beatmap_id AS rep_bid
    FROM beatmaps
    WHERE set_id = s.id AND active
    ORDER BY (background_path IS NOT NULL) DESC, beatmap_id
    LIMIT 1
) b ON true
LEFT JOIN LATERAL (
    SELECT
        count(*)::bigint AS file_count,
        coalesce(sum(size), 0)::bigint AS raw_bytes
    FROM beatmapset_files
    WHERE set_id = s.id
      AND ($2::boolean OR NOT referenced_video OR role <> 'video')
) f ON true
WHERE s.official_set_id = ANY($1::bigint[])
"#;

pub async fn list_local_sets(
    pool: &PgPool,
    id_list: &[i64],
    video: bool,
) -> sqlx::Result<Vec<LocalSetRow>> {
    if id_list.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, LocalSetRow>(LOCAL_AVAILABILITY_SQL)
        .bind(id_list)
        .bind(video)
        .fetch_all(pool)
        .await
}

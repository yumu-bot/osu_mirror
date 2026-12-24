WITH candidates AS (
    SELECT s.id, s.official_set_id AS sid, m.*
    FROM beatmapsets s
    CROSS JOIN LATERAL (
        SELECT count(*) AS total, array_agg(b.beatmap_id ORDER BY b.beatmap_id) FILTER (
            WHERE NOT EXISTS (SELECT FROM osu_api_cache c WHERE c.kind='bid' AND c.official_id=b.beatmap_id)
        ) AS missing
        FROM beatmaps b WHERE b.set_id=s.id AND b.active
    ) m
    WHERE s.ready AND s.disabled_at IS NULL AND m.missing IS NOT NULL
      AND NOT EXISTS (
          SELECT FROM api_queries q WHERE q.set_id=s.id AND (
              q.state IN ('queued','running') OR q.known_missing_until > now()
              OR (q.metadata ? 'backfill' AND q.finished_at > now() - $1 * interval '1 second')
          )
      )
    ORDER BY s.id LIMIT 50
)
INSERT INTO api_queries(kind,dedup_key,set_id,priority,metadata)
SELECT 'set_lookup','backfill:' || sid,id,-10,
       jsonb_build_object('backfill',true,'official_set_id',sid) ||
       CASE WHEN total > 50 THEN '{}'::jsonb ELSE jsonb_build_object('beatmap_ids',missing) END
FROM candidates ON CONFLICT DO NOTHING;

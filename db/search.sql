WITH filtered AS NOT MATERIALIZED (
    SELECT v.*, coalesce(c.stars, v.official_stars) AS stars,
           CASE WHEN $1='' THEN 0
                WHEN v.bid=$6 OR sid=$6 OR lower(checksum)=lower($1) THEN 0
                WHEN lower(title)=lower($1) OR lower(title_unicode)=lower($1) THEN 1
                WHEN title ILIKE $7 ESCAPE '!' OR title_unicode ILIKE $7 ESCAPE '!' THEN 2
                WHEN artist ILIKE $7 ESCAPE '!' OR artist_unicode ILIKE $7 ESCAPE '!' THEN 3
                WHEN creator ILIKE $7 ESCAPE '!' THEN 4
                WHEN song_source ILIKE $7 ESCAPE '!' THEN 5
                WHEN tags ILIKE $7 ESCAPE '!' THEN 6
                WHEN difficulty ILIKE $7 ESCAPE '!' THEN 7
           END AS relevance
    FROM star_inputs v LEFT JOIN beatmap_star_cache c
      ON c.bid=v.bid AND c.content_hash=v.osu_blob_hash AND c.target=v.mode
      AND c.global_epoch=v.global_epoch AND c.map_epoch=v.map_epoch
      AND c.mods='[]'::jsonb AND c.rate=1 AND c.algorithm=$22
    WHERE ($2::smallint IS NULL OR mode=$2) AND ($3::bigint IS NULL OR v.bid=$3)
      AND ($1='' OR v.bid=$6 OR sid=$6 OR lower(checksum)=lower($1)
           OR title ILIKE $7 ESCAPE '!' OR title_unicode ILIKE $7 ESCAPE '!'
           OR artist ILIKE $7 ESCAPE '!' OR artist_unicode ILIKE $7 ESCAPE '!'
           OR creator ILIKE $7 ESCAPE '!'
           OR song_source ILIKE $7 ESCAPE '!'
           OR tags ILIKE $7 ESCAPE '!'
           OR difficulty ILIKE $7 ESCAPE '!')
      AND ($8::float8 IS NULL OR coalesce(c.stars,v.official_stars) >= $8)
      AND ($9::float8 IS NULL OR coalesce(c.stars,v.official_stars) <= $9)
      AND ($10::float8 IS NULL OR total_length >= $10)
      AND ($11::float8 IS NULL OR total_length <= $11)
      AND ($12::float8 IS NULL OR bpm >= $12)
      AND ($13::float8 IS NULL OR bpm <= $13)
      AND ($14::float8 IS NULL OR ar >= $14)
      AND ($15::float8 IS NULL OR ar <= $15)
      AND ($16::float8 IS NULL OR cs >= $16)
      AND ($17::float8 IS NULL OR cs <= $17)
      AND ($18::float8 IS NULL OR od >= $18)
      AND ($19::float8 IS NULL OR od <= $19)
      AND ($20::float8 IS NULL OR hp >= $20)
      AND ($21::float8 IS NULL OR hp <= $21)
), ranked AS (
    SELECT set_id, min(relevance) AS rank, max(updated_at) AS updated
    FROM filtered GROUP BY set_id
), page AS (
    SELECT * FROM ranked ORDER BY rank, updated DESC, set_id DESC LIMIT $4 OFFSET $5
), cards AS (
    SELECT p.*, first_map.sid, first_map.title, first_map.artist, first_map.creator,
           first_map.bid, first_map.mode, first_map.difficulty, first_map.has_background,
           (SELECT count(*) FROM beatmaps WHERE set_id=p.set_id AND active) AS difficulty_count,
           EXISTS(SELECT FROM beatmaps WHERE set_id=p.set_id AND active AND video_path IS NOT NULL) AS has_video,
           (SELECT jsonb_agg(jsonb_build_object('bid',bid,'mode',mode,'difficulty',difficulty,
                    'stars',stars,'total_length',total_length,'bpm',bpm,'ar',ar,'cs',cs,'od',od,'hp',hp)
                    ORDER BY mode, stars NULLS LAST, bid)
            FROM filtered WHERE set_id=p.set_id) AS matches
    FROM page p CROSS JOIN LATERAL (
        SELECT * FROM filtered WHERE set_id=p.set_id
        ORDER BY relevance, (bid=$6) DESC, has_background DESC, mode, stars NULLS LAST, bid LIMIT 1
    ) first_map
)
SELECT (SELECT count(*) FROM ranked),
       coalesce(jsonb_agg(cards ORDER BY rank, updated DESC, set_id DESC),'[]'::jsonb) FROM cards;

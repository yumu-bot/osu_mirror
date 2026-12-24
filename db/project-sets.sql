UPDATE beatmapsets AS s
SET
    title = COALESCE(NULLIF(c.data->>'title', ''), s.title),
    title_unicode = COALESCE(NULLIF(c.data->>'title_unicode', ''), s.title_unicode),
    artist = COALESCE(NULLIF(c.data->>'artist', ''), s.artist),
    artist_unicode = COALESCE(NULLIF(c.data->>'artist_unicode', ''), s.artist_unicode),
    creator = COALESCE(NULLIF(c.data->>'creator', ''), s.creator),
    song_source = COALESCE(NULLIF(c.data->>'source', ''), s.song_source),
    tags = COALESCE(NULLIF(c.data->>'tags', ''), s.tags),
    creator_id = COALESCE(
        CASE WHEN jsonb_typeof(c.data->'user_id') = 'number' THEN (c.data->>'user_id')::bigint END,
        s.creator_id
    ),
    genre_id = COALESCE(
        CASE WHEN jsonb_typeof(c.data->'genre_id') = 'number' THEN (c.data->>'genre_id')::bigint END,
        s.genre_id
    ),
    language_id = COALESCE(
        CASE WHEN jsonb_typeof(c.data->'language_id') = 'number' THEN (c.data->>'language_id')::bigint END,
        s.language_id
    )
FROM osu_api_cache AS c
WHERE s.id = ANY($1::bigint[])
  AND c.kind = 'sid'
  AND c.official_id = s.official_set_id;

UPDATE beatmaps AS m
SET
    official_stars = COALESCE(
        CASE WHEN jsonb_typeof(c.data->'difficulty_rating') = 'number' THEN (c.data->>'difficulty_rating')::double precision END,
        m.official_stars
    ),
    bpm = COALESCE(
        CASE WHEN jsonb_typeof(c.data->'bpm') = 'number' THEN (c.data->>'bpm')::double precision END,
        m.bpm
    ),
    ar = COALESCE(
        CASE WHEN jsonb_typeof(c.data->'ar') = 'number' THEN (c.data->>'ar')::double precision END,
        m.ar
    ),
    cs = COALESCE(
        CASE WHEN jsonb_typeof(c.data->'cs') = 'number' THEN (c.data->>'cs')::double precision END,
        m.cs
    ),
    od = COALESCE(
        CASE WHEN jsonb_typeof(c.data->'accuracy') = 'number' THEN (c.data->>'accuracy')::double precision END,
        m.od
    ),
    hp = COALESCE(
        CASE WHEN jsonb_typeof(c.data->'drain') = 'number' THEN (c.data->>'drain')::double precision END,
        m.hp
    ),
    total_length = COALESCE(
        CASE WHEN jsonb_typeof(c.data->'total_length') = 'number' THEN (c.data->>'total_length')::bigint END,
        m.total_length
    ),
    hit_length = COALESCE(
        CASE WHEN jsonb_typeof(c.data->'hit_length') = 'number' THEN (c.data->>'hit_length')::bigint END,
        m.hit_length
    ),
    max_combo = COALESCE(
        CASE WHEN jsonb_typeof(c.data->'max_combo') = 'number' THEN (c.data->>'max_combo')::bigint END,
        m.max_combo
    ),
    mapper_id = COALESCE(
        CASE WHEN jsonb_typeof(c.data->'user_id') = 'number' THEN (c.data->>'user_id')::bigint END,
        m.mapper_id
    ),
    count_circles = COALESCE(
        CASE WHEN jsonb_typeof(c.data->'count_circles') = 'number' THEN (c.data->>'count_circles')::bigint END,
        m.count_circles
    ),
    count_sliders = COALESCE(
        CASE WHEN jsonb_typeof(c.data->'count_sliders') = 'number' THEN (c.data->>'count_sliders')::bigint END,
        m.count_sliders
    ),
    count_spinners = COALESCE(
        CASE WHEN jsonb_typeof(c.data->'count_spinners') = 'number' THEN (c.data->>'count_spinners')::bigint END,
        m.count_spinners
    )
FROM osu_api_cache AS c
WHERE m.set_id = ANY($1::bigint[])
  AND c.kind = 'bid'
  AND c.official_id = m.beatmap_id;

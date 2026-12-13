-- CREATE DATABASE osu_mirror;

CREATE TABLE IF NOT EXISTS blobs (
    hash text PRIMARY KEY,
    size bigint NOT NULL CHECK (size >= 0),
    crc32 bigint NOT NULL CHECK (crc32 >= 0 AND crc32 <= 4294967295),
    status text NOT NULL DEFAULT 'pending',
    unreferenced_since timestamptz,
    deleted_at timestamptz,
    last_error text,
    created_at timestamptz NOT NULL DEFAULT now(),
    CHECK (hash ~ '^[0-9a-f]{64}$'),
    CHECK (status IN ('pending', 'present', 'deleting', 'deleted', 'error'))
);

CREATE INDEX IF NOT EXISTS blobs_unreferenced_idx
    ON blobs (unreferenced_since)
    WHERE status = 'present';

CREATE TABLE IF NOT EXISTS beatmapsets (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    official_set_id bigint NOT NULL UNIQUE CHECK (official_set_id > 0),
    title text NOT NULL DEFAULT '',
    artist text NOT NULL DEFAULT '',
    creator text NOT NULL DEFAULT '',
    title_override text,
    artist_override text,
    creator_override text,
    status text NOT NULL DEFAULT 'pending',
    source text NOT NULL DEFAULT 'official' CHECK (source IN ('official', 'upload')),
    generation bigint NOT NULL DEFAULT 0,
    ready boolean NOT NULL DEFAULT false,
    update_enabled boolean NOT NULL DEFAULT true,
    disabled_at timestamptz,
    upstream_state text,
    last_updated timestamptz,
    last_checked_at timestamptz,
    next_check_at timestamptz,
    metadata jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS beatmapsets_due_check_idx
    ON beatmapsets (next_check_at)
    WHERE update_enabled AND disabled_at IS NULL;

-- 管理端谱面集列表: OFFSET 分页 + 白名单排序, 默认 updated_at DESC, id DESC.
CREATE INDEX IF NOT EXISTS beatmapsets_updated_id_idx
    ON beatmapsets (updated_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS beatmapsets_created_id_idx
    ON beatmapsets (created_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS beatmapsets_last_updated_id_idx
    ON beatmapsets (last_updated DESC NULLS LAST, id DESC);

-- 筛选: source/status 等值组合, 以及显式 disabled=true 时的分页.
CREATE INDEX IF NOT EXISTS beatmapsets_source_status_idx
    ON beatmapsets (source, status);
CREATE INDEX IF NOT EXISTS beatmapsets_disabled_updated_id_idx
    ON beatmapsets (updated_at DESC, id DESC)
    WHERE disabled_at IS NOT NULL;

CREATE TABLE IF NOT EXISTS beatmaps (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    set_id bigint NOT NULL REFERENCES beatmapsets (id),
    beatmap_id bigint NOT NULL UNIQUE CHECK (beatmap_id > 0),
    checksum text,
    difficulty text NOT NULL DEFAULT '',
    mode smallint NOT NULL DEFAULT 0 CHECK (mode BETWEEN 0 AND 3),
    osu_blob_hash text REFERENCES blobs (hash),
    audio_path text,
    background_path text,
    video_path text,
    active boolean NOT NULL DEFAULT true,
    metadata jsonb NOT NULL DEFAULT '{}'::jsonb
);

CREATE INDEX IF NOT EXISTS beatmaps_set_idx ON beatmaps (set_id);
-- 管理端列表按 set 聚合 active 计数, 覆盖索引避免回表.
CREATE INDEX IF NOT EXISTS beatmaps_set_active_idx ON beatmaps (set_id, active);
CREATE INDEX IF NOT EXISTS beatmaps_blob_idx ON beatmaps (osu_blob_hash) WHERE active;

CREATE TABLE IF NOT EXISTS beatmapset_files (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    set_id bigint NOT NULL REFERENCES beatmapsets (id),
    path text NOT NULL,
    blob_hash text NOT NULL REFERENCES blobs (hash),
    size bigint NOT NULL CHECK (size >= 0),
    role text NOT NULL DEFAULT 'other'
        CHECK (role IN ('osu', 'audio', 'background', 'video', 'storyboard', 'other')),
    referenced_video boolean NOT NULL DEFAULT false,
    UNIQUE (set_id, path)
);

CREATE INDEX IF NOT EXISTS beatmapset_files_blob_idx ON beatmapset_files (blob_hash);
-- 管理端列表按 set 聚合文件数与总大小, 覆盖索引避免回表.
CREATE INDEX IF NOT EXISTS beatmapset_files_set_size_idx ON beatmapset_files (set_id, size);

CREATE TABLE IF NOT EXISTS jobs (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind text NOT NULL,
    dedup_key text NOT NULL,
    beatmapset_id bigint REFERENCES beatmapsets (id),
    state text NOT NULL DEFAULT 'queued',
    priority smallint NOT NULL DEFAULT 0,
    run_after timestamptz NOT NULL DEFAULT now(),
    attempts integer NOT NULL DEFAULT 0,
    lease_owner text,
    lease_expires_at timestamptz,
    fencing bigint NOT NULL DEFAULT 0,
    cancel_requested boolean NOT NULL DEFAULT false,
    error_summary text,
    metadata jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    started_at timestamptz,
    finished_at timestamptz,
    CHECK (kind IN ('prepare_set', 'check_update', 'import', 'cleanup', 'resolve_beatmap', 'read')),
    CHECK (state IN ('queued', 'running', 'succeeded', 'failed', 'cancelled'))
);

-- 活跃任务去重的权威约束
CREATE UNIQUE INDEX IF NOT EXISTS jobs_active_dedup_key
    ON jobs (dedup_key)
    WHERE state IN ('queued', 'running');

CREATE INDEX IF NOT EXISTS jobs_due_idx ON jobs (run_after) WHERE state = 'queued';
CREATE INDEX IF NOT EXISTS jobs_lease_idx ON jobs (lease_expires_at) WHERE state = 'running';
CREATE INDEX IF NOT EXISTS jobs_set_idx ON jobs (beatmapset_id) WHERE state IN ('queued', 'running');
-- 历史列表按 id 倒序分页, 配合 kind/state/set 筛选.
CREATE INDEX IF NOT EXISTS jobs_kind_id_idx ON jobs (kind, id DESC);
CREATE INDEX IF NOT EXISTS jobs_state_id_idx ON jobs (state, id DESC);
CREATE INDEX IF NOT EXISTS jobs_set_id_idx ON jobs (beatmapset_id, id DESC);

CREATE TABLE IF NOT EXISTS managed_files (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    rel_path text NOT NULL,
    category text NOT NULL,
    owner_job_id bigint REFERENCES jobs (id),
    status text NOT NULL DEFAULT 'planned',
    size bigint,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz,
    deleted_at timestamptz,
    last_error text,
    CHECK (category IN ('staging', 'download', 'extract', 'orphan', 'other')),
    CHECK (status IN ('planned', 'present', 'deleting', 'deleted', 'error'))
);

-- 活跃路径唯一, 历史 deleted/error 行永久留档不冲突
CREATE UNIQUE INDEX IF NOT EXISTS managed_files_active_path_key
    ON managed_files (rel_path)
    WHERE status IN ('planned', 'present', 'deleting');

CREATE INDEX IF NOT EXISTS managed_files_owner_idx ON managed_files (owner_job_id);
CREATE INDEX IF NOT EXISTS managed_files_owner_id_idx ON managed_files (owner_job_id, id DESC);
CREATE INDEX IF NOT EXISTS managed_files_expiry_idx
    ON managed_files (expires_at)
    WHERE status IN ('planned', 'present');

CREATE TABLE IF NOT EXISTS api_queries (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind text NOT NULL,
    dedup_key text NOT NULL,
    job_id bigint REFERENCES jobs (id),
    set_id bigint,
    beatmap_id bigint,
    state text NOT NULL DEFAULT 'queued',
    fencing bigint NOT NULL DEFAULT 0,
    priority smallint NOT NULL DEFAULT 0,
    requested_at timestamptz NOT NULL DEFAULT now(),
    run_after timestamptz NOT NULL DEFAULT now(),
    started_at timestamptz,
    lease_expires_at timestamptz,
    finished_at timestamptz,
    known_missing_until timestamptz,
    result_summary text,
    metadata jsonb NOT NULL DEFAULT '{}'::jsonb,
    CHECK (kind IN ('set_lookup', 'beatmap_resolve', 'upload_validate', 'consistency_check')),
    CHECK (state IN ('queued', 'running', 'done', 'failed', 'cancelled'))
);

CREATE UNIQUE INDEX IF NOT EXISTS api_queries_active_dedup_key
    ON api_queries (dedup_key)
    WHERE state IN ('queued', 'running');

CREATE INDEX IF NOT EXISTS api_queries_due_idx ON api_queries (run_after) WHERE state = 'queued';
CREATE INDEX IF NOT EXISTS api_queries_lease_idx ON api_queries (lease_expires_at) WHERE state = 'running';

CREATE TABLE IF NOT EXISTS api_request_events (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    query_id bigint REFERENCES api_queries (id),
    source text NOT NULL,
    state text NOT NULL DEFAULT 'reserved',
    reserved_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    CHECK (source IN ('background', 'admin')),
    CHECK (state IN ('reserved', 'sent', 'failed', 'not_sent', 'unknown'))
);

CREATE INDEX IF NOT EXISTS api_request_events_window_idx ON api_request_events (reserved_at);

CREATE TABLE IF NOT EXISTS job_blob_refs (
    job_id bigint NOT NULL REFERENCES jobs (id),
    blob_hash text NOT NULL REFERENCES blobs (hash),
    kind text NOT NULL,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (job_id, blob_hash, kind),
    CHECK (kind IN ('import', 'pack', 'read'))
);

CREATE INDEX IF NOT EXISTS job_blob_refs_blob_idx ON job_blob_refs (blob_hash);
CREATE INDEX IF NOT EXISTS job_blob_refs_expiry_idx ON job_blob_refs (expires_at);

CREATE TABLE IF NOT EXISTS download_accounts (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name text NOT NULL UNIQUE,
    osu_session bytea,
    session_rev bigint NOT NULL DEFAULT 0,
    session_updated_at timestamptz,
    enabled boolean NOT NULL DEFAULT true,
    daily_limit integer NOT NULL CHECK (daily_limit > 0),
    cooldown_until timestamptz,
    last_selected_at timestamptz,
    last_error text,
    metadata jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS download_accounts_fair_idx
    ON download_accounts (last_selected_at)
    WHERE enabled;

CREATE TABLE IF NOT EXISTS account_download_events (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    account_id bigint NOT NULL REFERENCES download_accounts (id),
    beatmapset_id bigint,
    job_id bigint,
    state text NOT NULL DEFAULT 'reserved',
    probe boolean NOT NULL DEFAULT false,
    reserved_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    bytes bigint,
    CHECK (state IN ('reserved', 'succeeded', 'failed', 'not_sent', 'unknown'))
);

CREATE INDEX IF NOT EXISTS account_download_events_window_idx
    ON account_download_events (account_id, reserved_at);

CREATE INDEX IF NOT EXISTS account_download_events_time_idx ON account_download_events (reserved_at);

CREATE TABLE IF NOT EXISTS account_rate_events (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    account_id bigint NOT NULL REFERENCES download_accounts (id),
    at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS account_rate_events_at_idx ON account_rate_events (at);

CREATE TABLE IF NOT EXISTS service_cooldowns (
    scope text PRIMARY KEY,
    until timestamptz NOT NULL,
    backoff_level integer NOT NULL DEFAULT 0,
    reason text,
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS admin_events (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    action text NOT NULL,
    object_type text NOT NULL,
    object_id bigint,
    result text NOT NULL,
    detail text,
    at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS admin_events_at_idx ON admin_events (at);
-- 历史列表按 id 倒序分页, 配合 action/result/object 筛选.
CREATE INDEX IF NOT EXISTS admin_events_action_id_idx ON admin_events (action, id DESC);
CREATE INDEX IF NOT EXISTS admin_events_result_id_idx ON admin_events (result, id DESC);
CREATE INDEX IF NOT EXISTS admin_events_object_id_idx
    ON admin_events (object_type, object_id, id DESC);

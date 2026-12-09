-- Rehearsal Mode: zero-side-effect dry-run staging plan and Quiet Observation shadow log.

ALTER TABLE guild_settings
    ADD COLUMN IF NOT EXISTS rehearsal_mode BOOLEAN NOT NULL DEFAULT FALSE;

ALTER TABLE guild_settings
    ADD COLUMN IF NOT EXISTS rehearsal_started_at TEXT;

ALTER TABLE guild_settings
    ADD COLUMN IF NOT EXISTS rehearsal_ended_at TEXT;

CREATE TABLE IF NOT EXISTS rehearsal_staged_actions (
    id TEXT PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    action_type TEXT NOT NULL
        CHECK (action_type IN ('create_category', 'create_channel', 'create_role', 'post_panel')),
    purpose TEXT NOT NULL,
    setting_key TEXT,
    display_name TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    preview_summary TEXT NOT NULL,
    permission_summary_json TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL DEFAULT 'staged'
        CHECK (status IN ('staged', 'applied', 'reused_existing', 'failed', 'discarded')),
    created_by TEXT,
    created_at TEXT NOT NULL,
    applied_at TEXT,
    applied_resource_id TEXT,
    error_message TEXT
);

CREATE INDEX IF NOT EXISTS idx_rehearsal_staged_actions_guild_status_created
    ON rehearsal_staged_actions (guild_id, status, created_at ASC);

CREATE INDEX IF NOT EXISTS idx_rehearsal_staged_actions_guild_setting
    ON rehearsal_staged_actions (guild_id, setting_key)
    WHERE status = 'staged' AND setting_key IS NOT NULL;

CREATE TABLE IF NOT EXISTS rehearsal_shadow_events (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    event_type TEXT NOT NULL,
    severity TEXT NOT NULL DEFAULT 'info'
        CHECK (severity IN ('info', 'action', 'warning', 'circuit_breaker')),
    actor_user_id BIGINT,
    actor_username TEXT,
    channel_id BIGINT,
    summary TEXT NOT NULL,
    planned_actions_json TEXT NOT NULL DEFAULT '[]',
    blocked_reason TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_rehearsal_shadow_events_guild_created
    ON rehearsal_shadow_events (guild_id, created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_rehearsal_shadow_events_guild_type_created
    ON rehearsal_shadow_events (guild_id, event_type, created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_rehearsal_shadow_events_actor
    ON rehearsal_shadow_events (actor_user_id, guild_id)
    WHERE actor_user_id IS NOT NULL;

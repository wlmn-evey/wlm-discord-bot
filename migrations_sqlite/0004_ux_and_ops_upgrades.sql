-- Migration 0004: UX & Operational Upgrades
-- Adds normalized member notes, flag resolution notes & soft deletes,
-- persistent scheduled job timestamps, extended guild settings (including cleared_fields),
-- and session management metadata (public_id, last_seen_at, user_agent).

ALTER TABLE warnings ADD COLUMN resolution_note TEXT;
ALTER TABLE warnings ADD COLUMN deleted_at TEXT;

CREATE INDEX IF NOT EXISTS idx_warnings_guild_deleted_active
    ON warnings (guild_id, deleted_at, is_active, created_at DESC);

CREATE TABLE IF NOT EXISTS member_notes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    guild_id INTEGER NOT NULL,
    user_id INTEGER NOT NULL,
    author_id INTEGER NOT NULL,
    author_name TEXT NOT NULL DEFAULT '',
    content TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE INDEX IF NOT EXISTS idx_member_notes_guild_user_time
    ON member_notes (guild_id, user_id, created_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS scheduled_job_runs (
    job_name TEXT PRIMARY KEY,
    last_run_at TEXT NOT NULL
);

ALTER TABLE guild_settings ADD COLUMN pronoun_format_hint TEXT;
ALTER TABLE guild_settings ADD COLUMN flag_alert_channel_id INTEGER;
ALTER TABLE guild_settings ADD COLUMN sam_excluded_channel_ids TEXT;
ALTER TABLE guild_settings ADD COLUMN sam_excluded_category_ids TEXT;
ALTER TABLE guild_settings ADD COLUMN cleared_fields TEXT;

ALTER TABLE sessions ADD COLUMN public_id TEXT;
ALTER TABLE sessions ADD COLUMN last_seen_at TEXT;
ALTER TABLE sessions ADD COLUMN user_agent TEXT;

-- Backfill pre-0004 active/existing sessions with opaque random public IDs so they can be listed
-- and individually revoked without ever exposing a prefix of the secret cookie token `sessions.id`.
UPDATE sessions
SET public_id = lower(hex(randomblob(16)))
WHERE public_id IS NULL OR public_id = '';

CREATE UNIQUE INDEX IF NOT EXISTS idx_sessions_public_id
    ON sessions (public_id)
    WHERE public_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_moderation_logs_guild_action_time
    ON moderation_logs (guild_id, action, created_at DESC, id DESC);

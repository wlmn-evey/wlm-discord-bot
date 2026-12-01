-- Migration 0002: Levels/XP cooldown, flag resolution, moderation audit logs, and extra guild settings.

ALTER TABLE users ADD COLUMN last_xp_at TEXT;

ALTER TABLE warnings ADD COLUMN resolved_by INTEGER;
ALTER TABLE warnings ADD COLUMN resolved_at TEXT;

ALTER TABLE guild_settings ADD COLUMN mod_log_channel_id INTEGER;
ALTER TABLE guild_settings ADD COLUMN level_up_channel_id INTEGER;
ALTER TABLE guild_settings ADD COLUMN level_up_announcements INTEGER NOT NULL DEFAULT 1;

CREATE TABLE IF NOT EXISTS moderation_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    guild_id INTEGER NOT NULL,
    action TEXT NOT NULL,
    target_user_id INTEGER,
    channel_id INTEGER,
    moderator_id INTEGER NOT NULL,
    reason TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE INDEX IF NOT EXISTS idx_moderation_logs_guild_created
    ON moderation_logs (guild_id, created_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_users_guild_xp
    ON users (guild_id, xp DESC);

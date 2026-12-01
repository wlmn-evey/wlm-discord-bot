-- Phase 3: Staff Superpowers (timed/thread locks, mod-log button sync, SAM digest settings)

ALTER TABLE channel_locks ADD COLUMN unlock_at TEXT;
ALTER TABLE channel_locks ADD COLUMN is_thread INTEGER NOT NULL DEFAULT 0;

CREATE INDEX IF NOT EXISTS idx_channel_locks_unlock_at
    ON channel_locks(unlock_at)
    WHERE unlock_at IS NOT NULL;

ALTER TABLE warnings ADD COLUMN log_channel_id INTEGER;
ALTER TABLE warnings ADD COLUMN log_message_id INTEGER;

ALTER TABLE guild_settings ADD COLUMN sam_report_channel_id INTEGER;
ALTER TABLE guild_settings ADD COLUMN sam_digest_cadence TEXT NOT NULL DEFAULT 'off';

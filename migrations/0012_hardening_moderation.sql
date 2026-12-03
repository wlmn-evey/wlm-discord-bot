-- Migration 0012: Moderation Hardening
-- 1. Temp-ban auto-unban retry backoff (retry_count, next_retry_at)
-- 2. Dual message tracking for /red channel flags (alert_channel_id, alert_message_id)
-- 3. Channel lock #mod-log tracking & instance token (log_channel_id, log_message_id, lock_token)

ALTER TABLE temp_bans
    ADD COLUMN IF NOT EXISTS retry_count BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS next_retry_at TEXT;

ALTER TABLE warnings
    ADD COLUMN IF NOT EXISTS alert_channel_id BIGINT,
    ADD COLUMN IF NOT EXISTS alert_message_id BIGINT;

ALTER TABLE channel_locks
    ADD COLUMN IF NOT EXISTS log_channel_id BIGINT,
    ADD COLUMN IF NOT EXISTS log_message_id BIGINT,
    ADD COLUMN IF NOT EXISTS lock_token TEXT;

-- Ask a Mod SLA Breach Reminders: optional alerts for unclaimed open threads.

ALTER TABLE ask_mod_settings
    ADD COLUMN IF NOT EXISTS sla_reminder_enabled BOOLEAN NOT NULL DEFAULT FALSE;

ALTER TABLE ask_mod_settings
    ADD COLUMN IF NOT EXISTS sla_minutes INTEGER NOT NULL DEFAULT 60
        CHECK (sla_minutes BETWEEN 5 AND 10080);

ALTER TABLE ask_mod_settings
    ADD COLUMN IF NOT EXISTS sla_alert_channel_id BIGINT;

ALTER TABLE ask_mod_settings
    ADD COLUMN IF NOT EXISTS sla_alert_role_id BIGINT;

ALTER TABLE ask_mod_threads
    ADD COLUMN IF NOT EXISTS sla_reminded_at TEXT;

CREATE INDEX IF NOT EXISTS idx_ask_mod_threads_sla_due
    ON ask_mod_threads (guild_id, created_at ASC)
    WHERE status = 'open' AND claimed_by IS NULL AND sla_reminded_at IS NULL;

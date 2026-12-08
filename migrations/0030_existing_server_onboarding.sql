-- Existing-server onboarding, safe grandfathering cutovers, per-guild opt-in toggles,
-- neutral organization branding, and paced onboarding backfill job tracking.

ALTER TABLE guild_settings
    ADD COLUMN IF NOT EXISTS onboarding_mode TEXT NOT NULL DEFAULT 'existing_server'
        CHECK (onboarding_mode IN ('existing_server', 'new_server'));

ALTER TABLE guild_settings
    ADD COLUMN IF NOT EXISTS approval_existing_member_policy TEXT NOT NULL DEFAULT 'new_joins_only'
        CHECK (approval_existing_member_policy IN ('new_joins_only', 'audit_only', 'enforce_all'));

ALTER TABLE guild_settings
    ADD COLUMN IF NOT EXISTS approval_grandfathered_before TEXT;

ALTER TABLE guild_settings
    ADD COLUMN IF NOT EXISTS restricted_role_ids TEXT NOT NULL DEFAULT '[]';

ALTER TABLE guild_settings
    ADD COLUMN IF NOT EXISTS tomato_enabled BOOLEAN;

ALTER TABLE guild_settings
    ADD COLUMN IF NOT EXISTS sam_enabled BOOLEAN;

ALTER TABLE guild_settings
    ADD COLUMN IF NOT EXISTS organization_name TEXT;

-- Backfill setup_completed_at for already-configured legacy guilds so both server-picker
-- and owner views stay consistent while brand-new guilds require explicit setup completion.
UPDATE guilds g
SET setup_completed_at = COALESCE(g.setup_completed_at, gs.updated_at, utc_now_iso())
FROM guild_settings gs
WHERE g.guild_id = gs.guild_id
  AND g.setup_completed_at IS NULL
  AND (
      (
          COALESCE(gs.approval_enabled, FALSE)
          AND gs.approval_waiting_room_channel_id IS NOT NULL
          AND gs.approval_unapproved_role_id IS NOT NULL
          AND gs.approval_member_role_id IS NOT NULL
      )
      OR (
          COALESCE(gs.welcome_wagon_enabled, FALSE)
          AND gs.welcome_wagon_role_id IS NOT NULL
          AND gs.welcome_new_in_town_role_id IS NOT NULL
      )
      OR gs.mod_log_channel_id IS NOT NULL
  );

CREATE TABLE IF NOT EXISTS onboarding_backfill_jobs (
    id TEXT PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    job_type TEXT NOT NULL,
    role_id BIGINT NOT NULL,
    cutoff_before TEXT,
    total_targets INTEGER NOT NULL DEFAULT 0,
    processed INTEGER NOT NULL DEFAULT 0,
    succeeded INTEGER NOT NULL DEFAULT 0,
    skipped INTEGER NOT NULL DEFAULT 0,
    failed INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'running'
        CHECK (status IN ('running', 'completed', 'cancelled', 'failed')),
    created_by TEXT,
    started_at TEXT NOT NULL,
    finished_at TEXT,
    last_error TEXT
);

CREATE INDEX IF NOT EXISTS idx_onboarding_backfill_jobs_guild_started
    ON onboarding_backfill_jobs (guild_id, started_at DESC);

CREATE UNIQUE INDEX IF NOT EXISTS idx_onboarding_backfill_jobs_one_running
    ON onboarding_backfill_jobs (guild_id)
    WHERE status = 'running';

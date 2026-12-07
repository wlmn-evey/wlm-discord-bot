-- Feature 1: Safety Flag Advanced Abuse Controls
-- Adds structured resolution outcomes to `warnings`, per-guild abuse control settings,
-- temporary flag restrictions with auto-restore, and crash-safe abuse telemetry events.

-- 1. Extend `warnings` with structured resolution outcome + backfill + partial indexes
ALTER TABLE warnings
    ADD COLUMN IF NOT EXISTS resolution_outcome TEXT
        CHECK (resolution_outcome IS NULL OR resolution_outcome IN ('addressed', 'false_alarm', 'escalated'));

UPDATE warnings
SET resolution_outcome = CASE
    WHEN resolution_note LIKE '[False Alarm]%' THEN 'false_alarm'
    WHEN resolution_note LIKE '[Escalated]%'   THEN 'escalated'
    WHEN resolution_note LIKE '[Addressed]%'   THEN 'addressed'
    ELSE NULL
END
WHERE is_active = FALSE
  AND resolution_outcome IS NULL
  AND resolution_note IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_warnings_channel_flags_velocity
    ON warnings (guild_id, channel_id, created_at DESC)
    WHERE user_id IS NULL AND deleted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_warnings_reporter_channel_flags
    ON warnings (guild_id, moderator_id, created_at DESC)
    WHERE user_id IS NULL AND deleted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_warnings_reporter_false_alarms
    ON warnings (guild_id, moderator_id, resolved_at DESC)
    WHERE user_id IS NULL AND deleted_at IS NULL AND resolution_outcome = 'false_alarm';

-- 2. Per-guild safety flag abuse control policy settings
CREATE TABLE IF NOT EXISTS safety_flag_settings (
    guild_id BIGINT PRIMARY KEY,
    daily_flag_cap BIGINT NOT NULL DEFAULT 5 CHECK (daily_flag_cap BETWEEN 1 AND 50),
    -- Channel velocity auto-escalation
    velocity_escalation_enabled BOOLEAN NOT NULL DEFAULT TRUE,
    velocity_window_minutes BIGINT NOT NULL DEFAULT 10 CHECK (velocity_window_minutes BETWEEN 2 AND 60),
    velocity_threshold BIGINT NOT NULL DEFAULT 3 CHECK (velocity_threshold BETWEEN 2 AND 20),
    velocity_distinct_reporters_min BIGINT NOT NULL DEFAULT 2 CHECK (velocity_distinct_reporters_min BETWEEN 1 AND 10),
    velocity_cooldown_minutes BIGINT NOT NULL DEFAULT 15 CHECK (velocity_cooldown_minutes BETWEEN 1 AND 120),
    -- Repeat-pattern detection
    repeat_pattern_enabled BOOLEAN NOT NULL DEFAULT TRUE,
    burst_window_minutes BIGINT NOT NULL DEFAULT 30 CHECK (burst_window_minutes BETWEEN 5 AND 240),
    burst_threshold BIGINT NOT NULL DEFAULT 3 CHECK (burst_threshold BETWEEN 2 AND 20),
    cross_channel_window_minutes BIGINT NOT NULL DEFAULT 60 CHECK (cross_channel_window_minutes BETWEEN 5 AND 360),
    cross_channel_threshold BIGINT NOT NULL DEFAULT 3 CHECK (cross_channel_threshold BETWEEN 2 AND 15),
    false_alarm_window_days BIGINT NOT NULL DEFAULT 14 CHECK (false_alarm_window_days BETWEEN 1 AND 90),
    false_alarm_threshold BIGINT NOT NULL DEFAULT 3 CHECK (false_alarm_threshold BETWEEN 2 AND 20),
    pattern_alert_cooldown_minutes BIGINT NOT NULL DEFAULT 60 CHECK (pattern_alert_cooldown_minutes BETWEEN 5 AND 1440),
    -- Temporary flag restriction & auto-restore
    auto_restrict_enabled BOOLEAN NOT NULL DEFAULT TRUE,
    auto_restrict_false_alarm_threshold BIGINT NOT NULL DEFAULT 5 CHECK (auto_restrict_false_alarm_threshold BETWEEN 2 AND 30),
    auto_restrict_burst_threshold BIGINT NOT NULL DEFAULT 5 CHECK (auto_restrict_burst_threshold BETWEEN 3 AND 30),
    auto_restrict_duration_hours BIGINT NOT NULL DEFAULT 24 CHECK (auto_restrict_duration_hours BETWEEN 1 AND 720),
    default_manual_restriction_hours BIGINT NOT NULL DEFAULT 24 CHECK (default_manual_restriction_hours BETWEEN 1 AND 720),
    dm_on_restriction_change BOOLEAN NOT NULL DEFAULT TRUE,
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

-- 3. Temporary safety flag restrictions with automatic expiry restore
CREATE TABLE IF NOT EXISTS safety_flag_restrictions (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    source TEXT NOT NULL CHECK (source IN ('manual', 'auto_false_alarm', 'auto_burst')),
    moderator_id BIGINT NOT NULL,
    reason TEXT NOT NULL,
    trigger_summary TEXT,
    case_id BIGINT REFERENCES moderation_logs(id) ON DELETE SET NULL,
    expires_at TEXT NOT NULL,
    lifted_at TEXT,
    lifted_by BIGINT,
    lifted_reason TEXT,
    restore_notified BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_safety_flag_restrictions_active_user
    ON safety_flag_restrictions (guild_id, user_id)
    WHERE lifted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_safety_flag_restrictions_due
    ON safety_flag_restrictions (expires_at ASC)
    WHERE lifted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_safety_flag_restrictions_guild_created
    ON safety_flag_restrictions (guild_id, created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_safety_flag_restrictions_user
    ON safety_flag_restrictions (user_id);

-- 4. Crash-safe abuse telemetry & alert-cooldown event ledger
CREATE TABLE IF NOT EXISTS safety_flag_abuse_events (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    event_type TEXT NOT NULL CHECK (event_type IN (
        'channel_velocity_escalation',
        'member_burst_pattern',
        'member_cross_channel_pattern',
        'member_false_alarm_pattern'
    )),
    channel_id BIGINT,
    user_id BIGINT,
    trigger_flag_id BIGINT REFERENCES warnings(id) ON DELETE SET NULL,
    window_count BIGINT NOT NULL DEFAULT 0,
    distinct_count BIGINT NOT NULL DEFAULT 0,
    threshold BIGINT NOT NULL DEFAULT 0,
    summary TEXT NOT NULL,
    auto_restricted BOOLEAN NOT NULL DEFAULT FALSE,
    alert_channel_id BIGINT,
    alert_message_id BIGINT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    CHECK (event_type <> 'channel_velocity_escalation' OR user_id IS NULL)
);

CREATE INDEX IF NOT EXISTS idx_safety_flag_abuse_events_channel_cooldown
    ON safety_flag_abuse_events (guild_id, event_type, channel_id, created_at DESC)
    WHERE channel_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_safety_flag_abuse_events_user_cooldown
    ON safety_flag_abuse_events (guild_id, event_type, user_id, created_at DESC)
    WHERE user_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_safety_flag_abuse_events_guild_created
    ON safety_flag_abuse_events (guild_id, created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_safety_flag_abuse_events_user
    ON safety_flag_abuse_events (user_id)
    WHERE user_id IS NOT NULL;

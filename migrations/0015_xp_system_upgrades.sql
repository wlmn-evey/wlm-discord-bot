-- =============================================================================
-- Migration 0015: XP System Upgrades (Immutable Ledger, Voice/Reaction XP,
-- Per-Role Multipliers, Per-Source Daily Caps, Guild Reset Confirmation Tokens)
-- =============================================================================

CREATE TABLE IF NOT EXISTS xp_ledger (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    amount BIGINT NOT NULL,
    source TEXT NOT NULL
        CHECK (source IN ('message', 'voice', 'reaction', 'admin_award', 'system')),
    reason TEXT NOT NULL DEFAULT '',
    actor_id BIGINT,
    idempotency_key TEXT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_xp_ledger_guild_user_created
    ON xp_ledger (guild_id, user_id, created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_xp_ledger_guild_created
    ON xp_ledger (guild_id, created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_xp_ledger_guild_source_created
    ON xp_ledger (guild_id, user_id, source, created_at DESC);

CREATE UNIQUE INDEX IF NOT EXISTS uq_xp_ledger_idempotency_key
    ON xp_ledger (idempotency_key)
    WHERE idempotency_key IS NOT NULL;

-- Enforce append-only immutability on xp_ledger:
-- UPDATE is always forbidden; DELETE is forbidden except inside GDPR right-to-erasure
-- and retention cleanup transactions that explicitly set `SET LOCAL wlm.allow_xp_ledger_purge = 'on'`.
CREATE OR REPLACE FUNCTION prevent_xp_ledger_mutation()
RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' AND current_setting('wlm.allow_xp_ledger_purge', true) = 'on' THEN
        RETURN OLD;
    END IF;
    RAISE EXCEPTION 'xp_ledger rows are append-only and immutable: % is not allowed', TG_OP;
END;
$$;

DROP TRIGGER IF EXISTS xp_ledger_no_update ON xp_ledger;
CREATE TRIGGER xp_ledger_no_update
    BEFORE UPDATE ON xp_ledger
    FOR EACH ROW EXECUTE FUNCTION prevent_xp_ledger_mutation();

DROP TRIGGER IF EXISTS xp_ledger_no_delete ON xp_ledger;
CREATE TRIGGER xp_ledger_no_delete
    BEFORE DELETE ON xp_ledger
    FOR EACH ROW EXECUTE FUNCTION prevent_xp_ledger_mutation();

CREATE TABLE IF NOT EXISTS xp_settings (
    guild_id BIGINT PRIMARY KEY,
    message_xp_enabled BOOLEAN NOT NULL DEFAULT TRUE,
    message_xp_min BIGINT NOT NULL DEFAULT 15
        CHECK (message_xp_min >= 0 AND message_xp_min <= 1000),
    message_xp_max BIGINT NOT NULL DEFAULT 25
        CHECK (message_xp_max >= 0 AND message_xp_max <= 1000 AND message_xp_max >= message_xp_min),
    message_cooldown_seconds BIGINT NOT NULL DEFAULT 60
        CHECK (message_cooldown_seconds >= 5 AND message_cooldown_seconds <= 3600),
    message_min_length BIGINT NOT NULL DEFAULT 1
        CHECK (message_min_length >= 0 AND message_min_length <= 500),
    message_daily_cap BIGINT NOT NULL DEFAULT 1500
        CHECK (message_daily_cap >= 0 AND message_daily_cap <= 100000),

    voice_xp_enabled BOOLEAN NOT NULL DEFAULT FALSE,
    voice_xp_per_interval BIGINT NOT NULL DEFAULT 10
        CHECK (voice_xp_per_interval >= 0 AND voice_xp_per_interval <= 1000),
    voice_interval_minutes BIGINT NOT NULL DEFAULT 5
        CHECK (voice_interval_minutes >= 1 AND voice_interval_minutes <= 60),
    voice_daily_cap BIGINT NOT NULL DEFAULT 500
        CHECK (voice_daily_cap >= 0 AND voice_daily_cap <= 100000),
    voice_min_channel_members BIGINT NOT NULL DEFAULT 2
        CHECK (voice_min_channel_members >= 1 AND voice_min_channel_members <= 50),

    reaction_xp_enabled BOOLEAN NOT NULL DEFAULT FALSE,
    reaction_xp_min BIGINT NOT NULL DEFAULT 2
        CHECK (reaction_xp_min >= 0 AND reaction_xp_min <= 500),
    reaction_xp_max BIGINT NOT NULL DEFAULT 5
        CHECK (reaction_xp_max >= 0 AND reaction_xp_max <= 500 AND reaction_xp_max >= reaction_xp_min),
    reaction_cooldown_seconds BIGINT NOT NULL DEFAULT 30
        CHECK (reaction_cooldown_seconds >= 5 AND reaction_cooldown_seconds <= 3600),
    reaction_daily_cap BIGINT NOT NULL DEFAULT 300
        CHECK (reaction_daily_cap >= 0 AND reaction_daily_cap <= 100000),

    admin_daily_award_cap BIGINT NOT NULL DEFAULT 50000
        CHECK (admin_daily_award_cap >= 100 AND admin_daily_award_cap <= 1000000),
    excluded_role_ids TEXT NOT NULL DEFAULT '[]',
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE TABLE IF NOT EXISTS xp_role_multipliers (
    guild_id BIGINT NOT NULL,
    role_id BIGINT NOT NULL,
    multiplier DOUBLE PRECISION NOT NULL CHECK (multiplier >= 0.1 AND multiplier <= 10.0),
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso(),
    PRIMARY KEY (guild_id, role_id)
);

CREATE TABLE IF NOT EXISTS xp_guild_reset_tokens (
    token TEXT PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    requested_by BIGINT NOT NULL,
    affected_users BIGINT NOT NULL DEFAULT 0,
    total_xp BIGINT NOT NULL DEFAULT 0,
    expires_at TEXT NOT NULL,
    used_at TEXT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_xp_guild_reset_tokens_guild
    ON xp_guild_reset_tokens (guild_id, expires_at DESC);

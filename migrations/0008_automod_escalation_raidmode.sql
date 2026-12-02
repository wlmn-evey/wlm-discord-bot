-- Migration 0008: Custom Automod Engine, Advisory Escalation Ladder & Raid Mode

CREATE TABLE IF NOT EXISTS automod_rules (
    id                      BIGSERIAL PRIMARY KEY,
    guild_id                BIGINT NOT NULL,
    name                    TEXT NOT NULL,
    rule_type               TEXT NOT NULL
                            CHECK (rule_type IN ('keyword', 'regex', 'spam_rate', 'mention_limit', 'link_filter')),
    pattern                 TEXT NOT NULL DEFAULT '',
    config_json             TEXT NOT NULL DEFAULT '{}',
    tier                    TEXT NOT NULL DEFAULT 'shadow'
                            CHECK (tier IN ('shadow', 'soft', 'enforce')),
    action                  TEXT NOT NULL DEFAULT 'warn'
                            CHECK (action IN ('warn', 'timeout', 'kick', 'ban')),
    action_duration_minutes BIGINT,
    track                   TEXT NOT NULL DEFAULT 'content'
                            CHECK (track IN ('content', 'conduct')),
    exempt_channel_ids      TEXT NOT NULL DEFAULT '[]',
    exempt_role_ids         TEXT NOT NULL DEFAULT '[]',
    enabled                 BOOLEAN NOT NULL DEFAULT TRUE,
    hit_count               BIGINT NOT NULL DEFAULT 0,
    last_triggered_at       TEXT,
    created_by              BIGINT NOT NULL,
    created_at              TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at              TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_automod_rules_guild_enabled
    ON automod_rules (guild_id, enabled, id ASC);

CREATE TABLE IF NOT EXISTS escalation_tiers (
    id                 BIGSERIAL PRIMARY KEY,
    guild_id           BIGINT NOT NULL,
    track              TEXT NOT NULL CHECK (track IN ('content', 'conduct')),
    tier_order         BIGINT NOT NULL,
    severity_threshold DOUBLE PRECISION NOT NULL,
    recommended_action TEXT NOT NULL CHECK (recommended_action IN ('warn', 'timeout', 'kick', 'ban')),
    duration_minutes   BIGINT,
    label              TEXT NOT NULL,
    created_at         TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at         TEXT NOT NULL DEFAULT utc_now_iso(),
    UNIQUE (guild_id, track, tier_order)
);

CREATE INDEX IF NOT EXISTS idx_escalation_tiers_guild_track
    ON escalation_tiers (guild_id, track, severity_threshold ASC);

CREATE TABLE IF NOT EXISTS raid_mode_state (
    guild_id         BIGINT PRIMARY KEY,
    active           BOOLEAN NOT NULL DEFAULT FALSE,
    activated_by     BIGINT,
    activated_at     TEXT,
    expires_at       TEXT,
    reason           TEXT,
    slowmode_seconds BIGINT NOT NULL DEFAULT 0,
    alert_on_join    BOOLEAN NOT NULL DEFAULT TRUE,
    updated_at       TEXT NOT NULL DEFAULT utc_now_iso()
);

-- Migration 0009: Goose Chaos Events (/goose)

CREATE TABLE IF NOT EXISTS goose_settings (
    guild_id                    BIGINT PRIMARY KEY,
    enabled                     BOOLEAN NOT NULL DEFAULT TRUE,
    channel_id                  BIGINT,
    spawn_chance                DOUBLE PRECISION NOT NULL DEFAULT 0.025
                                CHECK (spawn_chance >= 0.0 AND spawn_chance <= 1.0),
    base_duration_minutes       BIGINT NOT NULL DEFAULT 120
                                CHECK (base_duration_minutes >= 15 AND base_duration_minutes <= 360),
    max_duration_minutes        BIGINT NOT NULL DEFAULT 360
                                CHECK (max_duration_minutes >= base_duration_minutes AND max_duration_minutes <= 720),
    feed_cooldown_seconds       BIGINT NOT NULL DEFAULT 300
                                CHECK (feed_cooldown_seconds >= 30 AND feed_cooldown_seconds <= 3600),
    action_interval_min_minutes BIGINT NOT NULL DEFAULT 5
                                CHECK (action_interval_min_minutes >= 1 AND action_interval_min_minutes <= 60),
    action_interval_max_minutes BIGINT NOT NULL DEFAULT 15
                                CHECK (action_interval_max_minutes >= action_interval_min_minutes AND action_interval_max_minutes <= 120),
    ammo_expiry_hours           BIGINT NOT NULL DEFAULT 72
                                CHECK (ammo_expiry_hours >= 1 AND ammo_expiry_hours <= 720),
    footprints_enabled          BOOLEAN NOT NULL DEFAULT TRUE,
    new_member_bonus_enabled    BOOLEAN NOT NULL DEFAULT TRUE,
    updated_at                  TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE TABLE IF NOT EXISTS goose_rampages (
    id                 BIGSERIAL PRIMARY KEY,
    guild_id           BIGINT NOT NULL,
    goose_name         TEXT NOT NULL,
    chaos_level        TEXT NOT NULL DEFAULT 'normal'
                       CHECK (chaos_level IN ('normal', 'energized', 'rampage', 'legendary')),
    harvester_id       BIGINT NOT NULL,
    spawn_source       TEXT NOT NULL DEFAULT 'tomato_throw'
                       CHECK (spawn_source IN ('tomato_throw', 'basil', 'caprese', 'admin_force')),
    total_feedings     BIGINT NOT NULL DEFAULT 0,
    total_actions      BIGINT NOT NULL DEFAULT 0,
    nemesis_id         BIGINT,
    champion_id        BIGINT,
    channel_id         BIGINT,
    watch_thread_id    BIGINT,
    started_at         TEXT NOT NULL DEFAULT utc_now_iso(),
    expires_at         TEXT NOT NULL,
    last_action_at     TEXT,
    next_action_at     TEXT NOT NULL,
    ended_at           TEXT,
    end_reason         TEXT
                       CHECK (end_reason IS NULL OR end_reason IN ('expired', 'force_ended', 'recovery_cleared')),
    end_failure_count  BIGINT NOT NULL DEFAULT 0,
    gazette_channel_id BIGINT,
    gazette_message_id BIGINT,
    created_at         TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at         TEXT NOT NULL DEFAULT utc_now_iso()
);

-- Enforce at most one active goose rampage per guild atomically inside PostgreSQL.
CREATE UNIQUE INDEX IF NOT EXISTS uq_goose_rampages_one_active_per_guild
    ON goose_rampages (guild_id)
    WHERE ended_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_goose_rampages_guild_started
    ON goose_rampages (guild_id, started_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_goose_rampages_guild_ended
    ON goose_rampages (guild_id, ended_at DESC);

-- Ephemeral Discord webhook credentials for active rampages.
-- Kept separate from goose_rampages so webhook tokens are never included in logical backups.
CREATE TABLE IF NOT EXISTS goose_rampage_webhooks (
    rampage_id    BIGINT PRIMARY KEY REFERENCES goose_rampages(id) ON DELETE CASCADE,
    webhook_id    BIGINT NOT NULL,
    webhook_token TEXT NOT NULL,
    created_at    TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE TABLE IF NOT EXISTS goose_actions (
    id          BIGSERIAL PRIMARY KEY,
    rampage_id  BIGINT NOT NULL REFERENCES goose_rampages(id) ON DELETE CASCADE,
    guild_id    BIGINT NOT NULL,
    action_type TEXT NOT NULL
                CHECK (action_type IN ('splat', 'gift', 'blessing', 'honk', 'feed', 'new_member_bonus', 'activity_recharge')),
    actor_id    BIGINT,
    target_id   BIGINT,
    channel_id  BIGINT,
    detail_json TEXT NOT NULL DEFAULT '{}',
    created_at  TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_goose_actions_rampage_created
    ON goose_actions (rampage_id, created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_goose_actions_guild_target
    ON goose_actions (guild_id, target_id)
    WHERE target_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_goose_actions_guild_actor
    ON goose_actions (guild_id, actor_id)
    WHERE actor_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS goose_arsenal (
    id                BIGSERIAL PRIMARY KEY,
    guild_id          BIGINT NOT NULL,
    member_id         BIGINT NOT NULL,
    ammo_type         TEXT NOT NULL
                      CHECK (ammo_type IN ('splat_grenade', 'golden_tomato', 'boomerang_tomato', 'stealth_tomato', 'honkinator')),
    quantity          BIGINT NOT NULL DEFAULT 0 CHECK (quantity >= 0),
    remaining_uses    BIGINT,
    expires_at        TEXT NOT NULL,
    source_rampage_id BIGINT REFERENCES goose_rampages(id) ON DELETE SET NULL,
    created_at        TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at        TEXT NOT NULL DEFAULT utc_now_iso(),
    UNIQUE (guild_id, member_id, ammo_type)
);

CREATE INDEX IF NOT EXISTS idx_goose_arsenal_guild_member
    ON goose_arsenal (guild_id, member_id);

CREATE INDEX IF NOT EXISTS idx_goose_arsenal_expires_at
    ON goose_arsenal (expires_at);

CREATE TABLE IF NOT EXISTS goose_activity (
    guild_id             BIGINT NOT NULL,
    user_id              BIGINT NOT NULL,
    last_active_at       TEXT NOT NULL DEFAULT utc_now_iso(),
    counted_for_recharge BOOLEAN NOT NULL DEFAULT FALSE,
    PRIMARY KEY (guild_id, user_id)
);

CREATE INDEX IF NOT EXISTS idx_goose_activity_guild_last_active
    ON goose_activity (guild_id, last_active_at DESC);

-- =============================================================================
-- Migration 0016: Multi-Server Support & Community Networks Foundation
-- =============================================================================
-- Enables running a single bot & dashboard instance across multiple Discord
-- servers with both:
--   1. Fully isolated standalone guilds (`network_id IS NULL`, scope `guild:<id>`)
--   2. Owner-managed Community Networks (`network_id IS NOT NULL`, scope `net:<id>`)
--      that can optionally share Tomato economy, GDPR privacy preferences, and
--      shared Givebutter supporter perks while keeping moderation, XP, Q&A,
--      suggestions, Ask a Mod, Welcome Wagon, and onboarding strictly per-guild.

-- 1. Community Networks (owner-managed groups of linked Discord servers)
CREATE TABLE IF NOT EXISTS community_networks (
    id                          BIGSERIAL PRIMARY KEY,
    slug                        TEXT NOT NULL UNIQUE,
    name                        TEXT NOT NULL,
    description                 TEXT NOT NULL DEFAULT '',
    share_tomato_economy        BOOLEAN NOT NULL DEFAULT TRUE,
    share_privacy_preferences   BOOLEAN NOT NULL DEFAULT TRUE,
    share_givebutter_supporters BOOLEAN NOT NULL DEFAULT TRUE,
    created_by                  BIGINT,
    created_at                  TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at                  TEXT NOT NULL DEFAULT utc_now_iso()
);

-- 2. Guild Registry
CREATE TABLE IF NOT EXISTS guilds (
    guild_id           BIGINT PRIMARY KEY,
    network_id         BIGINT REFERENCES community_networks(id) ON DELETE SET NULL,
    name               TEXT NOT NULL DEFAULT '',
    icon_hash          TEXT,
    is_active          BOOLEAN NOT NULL DEFAULT TRUE,
    is_primary         BOOLEAN NOT NULL DEFAULT FALSE,
    setup_completed_at TEXT,
    joined_at          TEXT NOT NULL DEFAULT utc_now_iso(),
    last_seen_at       TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at         TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_guilds_single_primary
    ON guilds (is_primary)
    WHERE is_primary = TRUE;

CREATE INDEX IF NOT EXISTS idx_guilds_network
    ON guilds (network_id)
    WHERE network_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_guilds_active
    ON guilds (is_active, guild_id);

-- 3. Per-guild staff/member access snapshots per dashboard session + OAuth manageable-guilds cache
ALTER TABLE sessions
    ADD COLUMN IF NOT EXISTS manageable_guilds_json TEXT;

CREATE TABLE IF NOT EXISTS session_guild_access (
    session_id       TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    guild_id         BIGINT NOT NULL,
    is_admin         BOOLEAN NOT NULL DEFAULT FALSE,
    is_moderator     BOOLEAN NOT NULL DEFAULT FALSE,
    is_welcome_wagon BOOLEAN NOT NULL DEFAULT FALSE,
    is_guild_member  BOOLEAN NOT NULL DEFAULT FALSE,
    updated_at       TEXT NOT NULL DEFAULT utc_now_iso(),
    PRIMARY KEY (session_id, guild_id)
);

CREATE INDEX IF NOT EXISTS idx_session_guild_access_guild
    ON session_guild_access (guild_id, session_id);

-- 4. Per-guild cosmetic Tomato Splatted role expiry (always per Discord server, even in networked economies)
CREATE TABLE IF NOT EXISTS tomato_splatted_states (
    guild_id       BIGINT NOT NULL,
    user_id        BIGINT NOT NULL,
    splatted_until TEXT NOT NULL,
    updated_at     TEXT NOT NULL DEFAULT utc_now_iso(),
    PRIMARY KEY (guild_id, user_id)
);

CREATE INDEX IF NOT EXISTS idx_tomato_splatted_states_until
    ON tomato_splatted_states (splatted_until);

CREATE INDEX IF NOT EXISTS idx_tomato_splatted_states_guild_until
    ON tomato_splatted_states (guild_id, splatted_until);

-- 5. Expand `guild_settings` with previously `.env`-only per-guild configuration
ALTER TABLE guild_settings
    ADD COLUMN IF NOT EXISTS approval_enabled                 BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN IF NOT EXISTS approval_waiting_room_channel_id BIGINT,
    ADD COLUMN IF NOT EXISTS approval_unapproved_role_id      BIGINT,
    ADD COLUMN IF NOT EXISTS approval_member_role_id          BIGINT,
    ADD COLUMN IF NOT EXISTS welcome_wagon_enabled            BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN IF NOT EXISTS welcome_wagon_role_id            BIGINT,
    ADD COLUMN IF NOT EXISTS welcome_new_in_town_role_id      BIGINT,
    ADD COLUMN IF NOT EXISTS flag_moderator_role_ids          TEXT,
    ADD COLUMN IF NOT EXISTS flag_notify_user_ids             TEXT;

-- 6. Expand `donation_settings` with explicit per-guild opt-in flag
ALTER TABLE donation_settings
    ADD COLUMN IF NOT EXISTS enabled BOOLEAN NOT NULL DEFAULT FALSE;

-- 7. Scope the remaining previously single-guild tables cleanly with zero data loss
DO $$
DECLARE
    v_legacy_guild_id BIGINT;
    v_legacy_scope    TEXT;
    v_pk_name         TEXT;
    v_uq_name         TEXT;
BEGIN
    -- Infer the legacy single guild ID from existing tables if any rows exist; else 0 (finalized on startup).
    SELECT COALESCE(
        (SELECT guild_id FROM guild_settings WHERE guild_id > 0 ORDER BY guild_id ASC LIMIT 1),
        (SELECT guild_id FROM users WHERE guild_id > 0 ORDER BY guild_id ASC LIMIT 1),
        (SELECT guild_id FROM moderation_logs WHERE guild_id > 0 ORDER BY guild_id ASC LIMIT 1),
        (SELECT guild_id FROM warnings WHERE guild_id > 0 ORDER BY guild_id ASC LIMIT 1),
        (SELECT guild_id FROM qa_settings WHERE guild_id > 0 ORDER BY guild_id ASC LIMIT 1),
        (SELECT guild_id FROM donation_settings WHERE guild_id > 0 ORDER BY guild_id ASC LIMIT 1),
        0
    ) INTO v_legacy_guild_id;

    v_legacy_scope := 'guild:' || v_legacy_guild_id::TEXT;

    -- Seed the inferred legacy guild into `guilds` as primary if one exists
    IF v_legacy_guild_id > 0 THEN
        INSERT INTO guilds (guild_id, is_active, is_primary)
        VALUES (v_legacy_guild_id, TRUE, TRUE)
        ON CONFLICT (guild_id) DO NOTHING;

        UPDATE donation_settings
        SET enabled = TRUE
        WHERE guild_id = v_legacy_guild_id;
    END IF;

    -- 7a. `activity`: add guild_id & move PK to (guild_id, user_id)
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'activity' AND column_name = 'guild_id'
    ) THEN
        ALTER TABLE activity ADD COLUMN guild_id BIGINT NOT NULL DEFAULT 0;
        IF v_legacy_guild_id > 0 THEN
            UPDATE activity SET guild_id = v_legacy_guild_id WHERE guild_id = 0;
        END IF;
        SELECT conname INTO v_pk_name
        FROM pg_constraint
        WHERE conrelid = 'activity'::regclass AND contype = 'p'
        LIMIT 1;
        IF v_pk_name IS NOT NULL THEN
            EXECUTE format('ALTER TABLE activity DROP CONSTRAINT %I', v_pk_name);
        END IF;
        ALTER TABLE activity ADD CONSTRAINT activity_pkey PRIMARY KEY (guild_id, user_id);
    END IF;

    -- 7b. `graduation_queue`: add guild_id & move PK to (guild_id, user_id)
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'graduation_queue' AND column_name = 'guild_id'
    ) THEN
        ALTER TABLE graduation_queue ADD COLUMN guild_id BIGINT NOT NULL DEFAULT 0;
        IF v_legacy_guild_id > 0 THEN
            UPDATE graduation_queue SET guild_id = v_legacy_guild_id WHERE guild_id = 0;
        END IF;
        SELECT conname INTO v_pk_name
        FROM pg_constraint
        WHERE conrelid = 'graduation_queue'::regclass AND contype = 'p'
        LIMIT 1;
        IF v_pk_name IS NOT NULL THEN
            EXECUTE format('ALTER TABLE graduation_queue DROP CONSTRAINT %I', v_pk_name);
        END IF;
        ALTER TABLE graduation_queue ADD CONSTRAINT graduation_queue_pkey PRIMARY KEY (guild_id, user_id);
    END IF;

    -- 7c. `scheduled_job_runs`: add guild_id & move PK to (guild_id, job_name)
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'scheduled_job_runs' AND column_name = 'guild_id'
    ) THEN
        ALTER TABLE scheduled_job_runs ADD COLUMN guild_id BIGINT NOT NULL DEFAULT 0;
        IF v_legacy_guild_id > 0 THEN
            UPDATE scheduled_job_runs
            SET guild_id = v_legacy_guild_id
            WHERE guild_id = 0 AND job_name <> 'donation_reconciliation';
        END IF;
        SELECT conname INTO v_pk_name
        FROM pg_constraint
        WHERE conrelid = 'scheduled_job_runs'::regclass AND contype = 'p'
        LIMIT 1;
        IF v_pk_name IS NOT NULL THEN
            EXECUTE format('ALTER TABLE scheduled_job_runs DROP CONSTRAINT %I', v_pk_name);
        END IF;
        ALTER TABLE scheduled_job_runs ADD CONSTRAINT scheduled_job_runs_pkey PRIMARY KEY (guild_id, job_name);
    END IF;

    -- 7d. `dsr_compliance_archive`: add nullable guild_id
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'dsr_compliance_archive' AND column_name = 'guild_id'
    ) THEN
        ALTER TABLE dsr_compliance_archive ADD COLUMN guild_id BIGINT;
        IF v_legacy_guild_id > 0 THEN
            UPDATE dsr_compliance_archive
            SET guild_id = v_legacy_guild_id
            WHERE guild_id IS NULL;
        END IF;
    END IF;

    -- 7e. `tomato_stats`: add scope_key & move PK to (scope_key, user_id), migrate active splats
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'tomato_stats' AND column_name = 'scope_key'
    ) THEN
        ALTER TABLE tomato_stats ADD COLUMN scope_key TEXT NOT NULL DEFAULT 'guild:0';
        UPDATE tomato_stats SET scope_key = v_legacy_scope WHERE scope_key = 'guild:0';

        IF v_legacy_guild_id > 0 THEN
            INSERT INTO tomato_splatted_states (guild_id, user_id, splatted_until)
            SELECT v_legacy_guild_id, user_id, splatted_until
            FROM tomato_stats
            WHERE splatted_until IS NOT NULL
            ON CONFLICT (guild_id, user_id) DO NOTHING;
        END IF;

        SELECT conname INTO v_pk_name
        FROM pg_constraint
        WHERE conrelid = 'tomato_stats'::regclass AND contype = 'p'
        LIMIT 1;
        IF v_pk_name IS NOT NULL THEN
            EXECUTE format('ALTER TABLE tomato_stats DROP CONSTRAINT %I', v_pk_name);
        END IF;
        ALTER TABLE tomato_stats ADD CONSTRAINT tomato_stats_pkey PRIMARY KEY (scope_key, user_id);
    END IF;

    -- 7f. `tomato_inventory`: add scope_key & move unique constraint to (scope_key, user_id, item_name)
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'tomato_inventory' AND column_name = 'scope_key'
    ) THEN
        ALTER TABLE tomato_inventory ADD COLUMN scope_key TEXT NOT NULL DEFAULT 'guild:0';
        UPDATE tomato_inventory SET scope_key = v_legacy_scope WHERE scope_key = 'guild:0';

        FOR v_uq_name IN
            SELECT conname
            FROM pg_constraint
            WHERE conrelid = 'tomato_inventory'::regclass AND contype = 'u'
        LOOP
            EXECUTE format('ALTER TABLE tomato_inventory DROP CONSTRAINT %I', v_uq_name);
        END LOOP;
        ALTER TABLE tomato_inventory
            ADD CONSTRAINT uq_tomato_inventory_scope_user_item UNIQUE (scope_key, user_id, item_name);
    END IF;

    -- 7g. `processing_restrictions`: add scope_key & update active unique index
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'processing_restrictions' AND column_name = 'scope_key'
    ) THEN
        ALTER TABLE processing_restrictions ADD COLUMN scope_key TEXT NOT NULL DEFAULT 'guild:0';
        UPDATE processing_restrictions SET scope_key = v_legacy_scope WHERE scope_key = 'guild:0';
        DROP INDEX IF EXISTS idx_processing_restrictions_active_unique;
        DROP INDEX IF EXISTS idx_processing_restrictions_user_active;
    END IF;

    -- 7h. `privacy_consents`: add scope_key & update active unique index
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = 'privacy_consents' AND column_name = 'scope_key'
    ) THEN
        ALTER TABLE privacy_consents ADD COLUMN scope_key TEXT NOT NULL DEFAULT 'guild:0';
        UPDATE privacy_consents SET scope_key = v_legacy_scope WHERE scope_key = 'guild:0';
        DROP INDEX IF EXISTS idx_privacy_consents_active_unique;
        DROP INDEX IF EXISTS idx_privacy_consents_user_active;
    END IF;
END $$;

CREATE INDEX IF NOT EXISTS idx_activity_guild_user
    ON activity (guild_id, user_id);

CREATE INDEX IF NOT EXISTS idx_graduation_queue_guild_added
    ON graduation_queue (guild_id, added_at ASC, user_id ASC);

CREATE INDEX IF NOT EXISTS idx_dsr_archive_guild_archived_at
    ON dsr_compliance_archive (guild_id, archived_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_tomato_stats_scope_coins
    ON tomato_stats (scope_key, coins DESC, user_id ASC);

CREATE INDEX IF NOT EXISTS idx_tomato_inventory_scope_user
    ON tomato_inventory (scope_key, user_id);

CREATE UNIQUE INDEX IF NOT EXISTS idx_processing_restrictions_scope_active_unique
    ON processing_restrictions (scope_key, user_id, restriction_type)
    WHERE lifted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_processing_restrictions_scope_user_active
    ON processing_restrictions (scope_key, user_id)
    WHERE lifted_at IS NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_privacy_consents_scope_active_unique
    ON privacy_consents (scope_key, user_id, consent_type)
    WHERE revoked_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_privacy_consents_scope_user_active
    ON privacy_consents (scope_key, user_id)
    WHERE revoked_at IS NULL;

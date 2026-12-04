-- =============================================================================
-- Migration 0017: Audit Hardening (XP Reset Source, Guild Defaults, Durable
-- Per-Guild Session Revocations, Atomic Scheduled Message Claims & Backfills)
-- =============================================================================

-- 1. Allow `source = 'reset'` in `xp_ledger` so seasonal guild resets never
--    poison 7d/30d rolling leaderboards, and permit GDPR erasure to scrub
--    `actor_id` to NULL (while keeping all financial/XP columns immutable).
DO $$
DECLARE
    v_conname TEXT;
BEGIN
    FOR v_conname IN
        SELECT c.conname
        FROM pg_constraint c
        WHERE c.conrelid = 'xp_ledger'::regclass
          AND c.contype = 'c'
          AND pg_get_constraintdef(c.oid) LIKE '%source%'
    LOOP
        EXECUTE format('ALTER TABLE xp_ledger DROP CONSTRAINT %I', v_conname);
    END LOOP;

    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conrelid = 'xp_ledger'::regclass
          AND conname = 'chk_xp_ledger_source'
    ) THEN
        ALTER TABLE xp_ledger
            ADD CONSTRAINT chk_xp_ledger_source
            CHECK (source IN ('message', 'voice', 'reaction', 'admin_award', 'system', 'reset'));
    END IF;
END $$;

CREATE INDEX IF NOT EXISTS idx_xp_ledger_guild_reset_created
    ON xp_ledger (guild_id, id DESC, created_at DESC)
    WHERE source = 'reset';

CREATE INDEX IF NOT EXISTS idx_xp_ledger_actor_id
    ON xp_ledger (actor_id)
    WHERE actor_id IS NOT NULL;

CREATE OR REPLACE FUNCTION prevent_xp_ledger_mutation()
RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' AND current_setting('wlm.allow_xp_ledger_purge', true) = 'on' THEN
        RETURN OLD;
    END IF;
    IF TG_OP = 'UPDATE'
       AND current_setting('wlm.allow_xp_ledger_purge', true) = 'on'
       AND NEW.id = OLD.id
       AND NEW.guild_id = OLD.guild_id
       AND NEW.user_id = OLD.user_id
       AND NEW.amount = OLD.amount
       AND NEW.source = OLD.source
       AND NEW.reason = OLD.reason
       AND NEW.idempotency_key IS NOT DISTINCT FROM OLD.idempotency_key
       AND NEW.created_at = OLD.created_at
       AND NEW.actor_id IS NULL
    THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'xp_ledger rows are append-only and immutable: % is not allowed', TG_OP;
END;
$$;

-- 2. Safe opt-in defaults for newly joined unconfigured servers while preserving
--    existing servers' current behavior (Tomato chat drops, Splatted auto-role,
--    and level-up announcements).
ALTER TABLE guild_settings
    ALTER COLUMN level_up_announcements SET DEFAULT FALSE;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = current_schema()
          AND table_name = 'guild_settings'
          AND column_name = 'tomato_chat_drops_enabled'
    ) THEN
        ALTER TABLE guild_settings
            ADD COLUMN tomato_chat_drops_enabled BOOLEAN NOT NULL DEFAULT FALSE;
        UPDATE guild_settings
        SET tomato_chat_drops_enabled = TRUE;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = current_schema()
          AND table_name = 'guild_settings'
          AND column_name = 'tomato_splatted_role_enabled'
    ) THEN
        ALTER TABLE guild_settings
            ADD COLUMN tomato_splatted_role_enabled BOOLEAN NOT NULL DEFAULT FALSE;
        UPDATE guild_settings
        SET tomato_splatted_role_enabled = TRUE
        WHERE cleared_fields IS NULL
           OR cleared_fields NOT LIKE '%"tomato_splatted_role_id"%';
    END IF;
END $$;

-- 3. Durable per-guild session revocations (prevents live Discord role fallback
--    from re-granting staff capabilities on a force-revoked session cookie).
CREATE TABLE IF NOT EXISTS session_guild_revocations (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    guild_id   BIGINT NOT NULL,
    revoked_at TEXT NOT NULL DEFAULT utc_now_iso(),
    PRIMARY KEY (session_id, guild_id)
);

CREATE INDEX IF NOT EXISTS idx_session_guild_revocations_guild
    ON session_guild_revocations (guild_id, session_id);

-- 4. Atomic claim timestamp on scheduled announcements to guarantee at-most-once
--    delivery even if a transient DB error occurs after Discord accepts the post.
ALTER TABLE scheduled_messages
    ADD COLUMN IF NOT EXISTS claimed_at TEXT;

CREATE INDEX IF NOT EXISTS idx_scheduled_messages_due_unclaimed
    ON scheduled_messages (guild_id, scheduled_at ASC, id ASC)
    WHERE posted_at IS NULL AND failed_at IS NULL AND claimed_at IS NULL;

-- 5. Idempotent backfill for any remaining sentinel 0 / NULL / 'guild:0' rows
--    left if migration 0016 ran before primary guild ID was known, plus primary
--    guild default settings preservation.
DO $$
DECLARE
    v_primary_guild_id BIGINT;
    v_primary_scope    TEXT;
BEGIN
    SELECT COALESCE(
        (SELECT guild_id FROM guilds WHERE is_primary = TRUE ORDER BY guild_id ASC LIMIT 1),
        (SELECT guild_id FROM guild_settings WHERE guild_id > 0 ORDER BY guild_id ASC LIMIT 1),
        (SELECT guild_id FROM users WHERE guild_id > 0 ORDER BY guild_id ASC LIMIT 1),
        0
    ) INTO v_primary_guild_id;

    IF v_primary_guild_id > 0 THEN
        v_primary_scope := 'guild:' || v_primary_guild_id::TEXT;

        -- Preserve legacy-on defaults for the primary guild if no settings row exists yet.
        INSERT INTO guild_settings (
            guild_id,
            level_up_announcements,
            tomato_chat_drops_enabled,
            tomato_splatted_role_enabled,
            updated_at
        )
        VALUES (v_primary_guild_id, TRUE, TRUE, TRUE, utc_now_iso())
        ON CONFLICT (guild_id) DO NOTHING;

        -- Backfill sentinel guild_id = 0 non-global scheduled job runs.
        INSERT INTO scheduled_job_runs (guild_id, job_name, last_run_at, status, details)
        SELECT v_primary_guild_id, job_name, last_run_at, status, details
        FROM scheduled_job_runs
        WHERE guild_id = 0 AND job_name <> 'donation_reconciliation'
        ON CONFLICT (guild_id, job_name) DO NOTHING;

        DELETE FROM scheduled_job_runs
        WHERE guild_id = 0 AND job_name <> 'donation_reconciliation';

        -- Backfill legacy NULL guild_id compliance archives.
        UPDATE dsr_compliance_archive
        SET guild_id = v_primary_guild_id
        WHERE guild_id IS NULL;

        -- Finalize any remaining sentinel activity / graduation / tomato rows.
        INSERT INTO activity (guild_id, user_id, message_count, created_at, updated_at)
        SELECT v_primary_guild_id, user_id, message_count, created_at, updated_at
        FROM activity WHERE guild_id = 0
        ON CONFLICT (guild_id, user_id) DO NOTHING;
        DELETE FROM activity WHERE guild_id = 0;

        INSERT INTO graduation_queue (guild_id, user_id, requested_by, added_at)
        SELECT v_primary_guild_id, user_id, requested_by, added_at
        FROM graduation_queue WHERE guild_id = 0
        ON CONFLICT (guild_id, user_id) DO NOTHING;
        DELETE FROM graduation_queue WHERE guild_id = 0;

        INSERT INTO tomato_splatted_states (guild_id, user_id, splatted_until)
        SELECT v_primary_guild_id, user_id, splatted_until
        FROM tomato_stats
        WHERE scope_key = 'guild:0' AND splatted_until IS NOT NULL
        ON CONFLICT (guild_id, user_id) DO NOTHING;

        INSERT INTO tomato_stats (
            scope_key, user_id, tomatoes_thrown, tomatoes_landed, tomatoes_dodged, times_hit,
            claimed_starter, coins, last_daily_claim, message_count, next_milestone,
            daily_streak, best_daily_streak, lootbox_pity,
            current_hit_streak, best_hit_streak, current_dodge_streak, best_dodge_streak,
            perfect_catches, fastest_dodge_ms, duels_won, duels_lost,
            opted_out, basil_only, basil_given, basil_received, basil_buff_charges,
            caprese_plated, splatted_until, created_at, updated_at
        )
        SELECT
            v_primary_scope, user_id, tomatoes_thrown, tomatoes_landed, tomatoes_dodged, times_hit,
            claimed_starter, coins, last_daily_claim, message_count, next_milestone,
            daily_streak, best_daily_streak, lootbox_pity,
            current_hit_streak, best_hit_streak, current_dodge_streak, best_dodge_streak,
            perfect_catches, fastest_dodge_ms, duels_won, duels_lost,
            opted_out, basil_only, basil_given, basil_received, basil_buff_charges,
            caprese_plated, splatted_until, created_at, updated_at
        FROM tomato_stats WHERE scope_key = 'guild:0'
        ON CONFLICT (scope_key, user_id) DO NOTHING;
        DELETE FROM tomato_stats WHERE scope_key = 'guild:0';

        INSERT INTO tomato_inventory (scope_key, user_id, item_name, quantity)
        SELECT v_primary_scope, user_id, item_name, quantity
        FROM tomato_inventory WHERE scope_key = 'guild:0'
        ON CONFLICT (scope_key, user_id, item_name) DO NOTHING;
        DELETE FROM tomato_inventory WHERE scope_key = 'guild:0';

        -- Migrate non-conflicting sentinel privacy rows, then purge superseded duplicates.
        UPDATE processing_restrictions
        SET scope_key = v_primary_scope
        WHERE scope_key = 'guild:0'
          AND NOT EXISTS (
              SELECT 1 FROM processing_restrictions existing
              WHERE existing.scope_key = v_primary_scope
                AND existing.user_id = processing_restrictions.user_id
                AND existing.restriction_type = processing_restrictions.restriction_type
                AND existing.lifted_at IS NULL
                AND processing_restrictions.lifted_at IS NULL
          );
        DELETE FROM processing_restrictions WHERE scope_key = 'guild:0';

        UPDATE privacy_consents
        SET scope_key = v_primary_scope
        WHERE scope_key = 'guild:0'
          AND NOT EXISTS (
              SELECT 1 FROM privacy_consents existing
              WHERE existing.scope_key = v_primary_scope
                AND existing.user_id = privacy_consents.user_id
                AND existing.consent_type = privacy_consents.consent_type
                AND existing.revoked_at IS NULL
                AND privacy_consents.revoked_at IS NULL
          );
        DELETE FROM privacy_consents WHERE scope_key = 'guild:0';
    END IF;
END $$;

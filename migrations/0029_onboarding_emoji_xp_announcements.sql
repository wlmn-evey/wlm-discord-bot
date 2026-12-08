-- =============================================================================
-- Migration 0029: Wave C Onboarding Emoji Cap, Scheduled Retry Tracking &
-- Per-User XP Reset Source
--   - COMM-07: Relax self_role_options.emoji & onboarding_census_options.emoji
--     CHECK constraints from <= 16 to <= 64 so Discord custom emojis
--     (<:name:id> / <a:name:id>) persist cleanly.
--   - COMM-04: Add retry_count + next_retry_at to scheduled_messages for
--     bounded transient retries and exponential backoff.
--   - COMM-15: Allow source = 'user_reset' in xp_ledger + partial index so
--     per-user XP resets isolate cleanly from 14d buckets and 7d/30d ranks.
-- =============================================================================

-- 1. Relax emoji length constraints on self_role_options & onboarding_census_options
DO $$
DECLARE
    v_conname TEXT;
BEGIN
    FOR v_conname IN
        SELECT c.conname
        FROM pg_constraint c
        WHERE c.conrelid = 'self_role_options'::regclass
          AND c.contype = 'c'
          AND pg_get_constraintdef(c.oid) LIKE '%emoji%'
    LOOP
        EXECUTE format('ALTER TABLE self_role_options DROP CONSTRAINT %I', v_conname);
    END LOOP;

    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conrelid = 'self_role_options'::regclass
          AND conname = 'chk_self_role_options_emoji_len'
    ) THEN
        ALTER TABLE self_role_options
            ADD CONSTRAINT chk_self_role_options_emoji_len
            CHECK (emoji IS NULL OR char_length(emoji) <= 64);
    END IF;
END $$;

DO $$
DECLARE
    v_conname TEXT;
BEGIN
    FOR v_conname IN
        SELECT c.conname
        FROM pg_constraint c
        WHERE c.conrelid = 'onboarding_census_options'::regclass
          AND c.contype = 'c'
          AND pg_get_constraintdef(c.oid) LIKE '%emoji%'
    LOOP
        EXECUTE format('ALTER TABLE onboarding_census_options DROP CONSTRAINT %I', v_conname);
    END LOOP;

    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conrelid = 'onboarding_census_options'::regclass
          AND conname = 'chk_census_options_emoji_len'
    ) THEN
        ALTER TABLE onboarding_census_options
            ADD CONSTRAINT chk_census_options_emoji_len
            CHECK (emoji IS NULL OR char_length(emoji) <= 64);
    END IF;
END $$;

-- 2. Persisted transient retry tracking & exponential backoff for scheduled announcements
ALTER TABLE scheduled_messages
    ADD COLUMN IF NOT EXISTS retry_count INTEGER NOT NULL DEFAULT 0;

ALTER TABLE scheduled_messages
    ADD COLUMN IF NOT EXISTS next_retry_at TEXT;

-- 3. Extend xp_ledger.source CHECK constraint to allow per-user 'user_reset' watermarks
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
            CHECK (source IN ('message', 'voice', 'reaction', 'admin_award', 'system', 'reset', 'user_reset'));
    END IF;
END $$;

CREATE INDEX IF NOT EXISTS idx_xp_ledger_guild_user_reset
    ON xp_ledger (guild_id, user_id, id DESC)
    WHERE source = 'user_reset';

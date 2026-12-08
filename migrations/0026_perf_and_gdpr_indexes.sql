-- =============================================================================
-- Migration 0026: Performance Covering Indexes, Platform-Wide GDPR User Indexes,
-- Duplicate Index Cleanup & Onboarding Census Composite Foreign Key
-- =============================================================================

-- 1. Covering partial indexes on `xp_ledger` so rolling 7d/30d leaderboard
--    windows and per-user 14-day XP buckets execute as Index-Only Scans
--    instead of heap-fetching every ledger row in the window.
CREATE INDEX IF NOT EXISTS idx_xp_ledger_guild_window_cov
    ON xp_ledger (guild_id, created_at DESC, id DESC)
    INCLUDE (user_id, amount, source)
    WHERE source <> 'reset';

CREATE INDEX IF NOT EXISTS idx_xp_ledger_guild_user_window_cov
    ON xp_ledger (guild_id, user_id, created_at DESC, id DESC)
    INCLUDE (amount, source)
    WHERE source <> 'reset';

-- 2. Drop duplicate `activity` index that is 100% redundant with
--    PRIMARY KEY (guild_id, user_id) created in migration 0016.
DROP INDEX IF EXISTS idx_activity_guild_user;

-- 3. Leading `(user_id)` / `(member_id)` / `(actor_id)` / `(target_id)` /
--    `(requested_by)` / `(donor_email_hash)` indexes for platform-wide GDPR
--    export & erasure (`PrivacyScope::PlatformAll`) so per-user lookups avoid
--    full sequential scans across multi-guild tables.
CREATE INDEX IF NOT EXISTS idx_xp_ledger_user_id
    ON xp_ledger (user_id);

CREATE INDEX IF NOT EXISTS idx_xp_guild_reset_tokens_requested_by
    ON xp_guild_reset_tokens (requested_by);

CREATE INDEX IF NOT EXISTS idx_activity_user_id
    ON activity (user_id);

CREATE INDEX IF NOT EXISTS idx_graduation_queue_user_id
    ON graduation_queue (user_id);

CREATE INDEX IF NOT EXISTS idx_tomato_stats_user_id
    ON tomato_stats (user_id);

CREATE INDEX IF NOT EXISTS idx_birthday_announcement_log_user_id
    ON birthday_announcement_log (user_id);

CREATE INDEX IF NOT EXISTS idx_onboarding_census_responses_user_id
    ON onboarding_census_responses (user_id);

CREATE INDEX IF NOT EXISTS idx_welcome_queue_items_user_id
    ON welcome_queue_items (user_id);

CREATE INDEX IF NOT EXISTS idx_onboarding_checkin_dms_user_id
    ON onboarding_checkin_dms (user_id);

CREATE INDEX IF NOT EXISTS idx_donor_member_links_member_id
    ON donor_member_links (member_id);

CREATE INDEX IF NOT EXISTS idx_donation_claim_challenges_member_id
    ON donation_claim_challenges (member_id);

CREATE INDEX IF NOT EXISTS idx_donation_records_donor_email_hash
    ON donation_records (donor_email_hash)
    WHERE donor_email_hash IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_goose_actions_actor_id
    ON goose_actions (actor_id)
    WHERE actor_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_goose_actions_target_id
    ON goose_actions (target_id)
    WHERE target_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_goose_arsenal_member_id
    ON goose_arsenal (member_id);

CREATE INDEX IF NOT EXISTS idx_goose_activity_user_id
    ON goose_activity (user_id);

-- 4. Enforce referential integrity between `onboarding_census_responses` and
--    `onboarding_census_options` via composite FK `(category_id, option_id)`:
--    first purge any pre-existing mismatched/orphaned responses where an
--    option does not belong to the referenced category.
DELETE FROM onboarding_census_responses r
WHERE NOT EXISTS (
    SELECT 1
    FROM onboarding_census_options o
    WHERE o.id = r.option_id
      AND o.category_id = r.category_id
);

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conrelid = 'onboarding_census_options'::regclass
          AND conname = 'uq_census_options_category_id'
    ) THEN
        ALTER TABLE onboarding_census_options
            ADD CONSTRAINT uq_census_options_category_id
            UNIQUE (category_id, id);
    END IF;

    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conrelid = 'onboarding_census_responses'::regclass
          AND conname = 'fk_census_responses_category_option'
    ) THEN
        ALTER TABLE onboarding_census_responses
            ADD CONSTRAINT fk_census_responses_category_option
            FOREIGN KEY (category_id, option_id)
            REFERENCES onboarding_census_options (category_id, id)
            ON DELETE CASCADE;
    END IF;
END $$;

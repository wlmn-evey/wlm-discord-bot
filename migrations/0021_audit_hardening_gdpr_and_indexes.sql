-- =============================================================================
-- Migration 0021: Wave 2 Audit Hardening (XP Ledger Redaction Trigger,
-- GDPR & Hot-Path Indexes, Drop Unused Tomato Splat Index)
-- =============================================================================

-- 1. Extend `prevent_xp_ledger_mutation()` so GDPR erasure under
--    `SET LOCAL wlm.allow_xp_ledger_purge = 'on'` may redact legacy
--    `[admin:<uid>]` substrings from `xp_ledger.reason` (as well as scrubbing
--    `actor_id` to NULL), while continuing to block all other mutations.
CREATE OR REPLACE FUNCTION prevent_xp_ledger_mutation()
RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    v_old_admin_tokens INT;
    v_new_admin_tokens INT;
    v_reason_ok BOOLEAN;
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
       AND NEW.idempotency_key IS NOT DISTINCT FROM OLD.idempotency_key
       AND NEW.created_at = OLD.created_at
       AND (NEW.actor_id IS NULL OR NEW.actor_id IS NOT DISTINCT FROM OLD.actor_id)
    THEN
        IF NEW.reason = OLD.reason THEN
            v_reason_ok := (NEW.actor_id IS NULL);
        ELSIF OLD.reason ~ '\[admin:[0-9]+\]' THEN
            SELECT COUNT(*) INTO v_old_admin_tokens
            FROM regexp_matches(OLD.reason, '\[admin:[0-9]+\]', 'g');
            SELECT COUNT(*) INTO v_new_admin_tokens
            FROM regexp_matches(NEW.reason, '\[admin:[0-9]+\]', 'g');
            v_reason_ok := (
                v_new_admin_tokens < v_old_admin_tokens
                AND NOT EXISTS (
                    SELECT m[1] FROM regexp_matches(NEW.reason, '\[admin:([0-9]+)\]', 'g') AS m
                    EXCEPT
                    SELECT m[1] FROM regexp_matches(OLD.reason, '\[admin:([0-9]+)\]', 'g') AS m
                )
                AND (
                    regexp_replace(NEW.reason, '\[admin:[0-9]+\]', '[admin:redacted]', 'g')
                        = regexp_replace(OLD.reason, '\[admin:[0-9]+\]', '[admin:redacted]', 'g')
                    OR btrim(regexp_replace(NEW.reason, '\[admin:[0-9]+\]\s*', '', 'g'))
                        = btrim(regexp_replace(OLD.reason, '\[admin:[0-9]+\]\s*', '', 'g'))
                )
            );
        ELSE
            v_reason_ok := FALSE;
        END IF;

        IF v_reason_ok THEN
            RETURN NEW;
        END IF;
    END IF;
    RAISE EXCEPTION 'xp_ledger rows are append-only and immutable: % is not allowed', TG_OP;
END;
$$;

-- 2. Missing GDPR erasure/export & hot-path lookup indexes.
CREATE INDEX IF NOT EXISTS idx_suggestion_votes_voter
    ON suggestion_votes (voter_id);

CREATE INDEX IF NOT EXISTS idx_moderation_logs_guild_target
    ON moderation_logs (guild_id, target_user_id);

CREATE INDEX IF NOT EXISTS idx_moderation_logs_target_user
    ON moderation_logs (target_user_id);

CREATE INDEX IF NOT EXISTS idx_temp_bans_user
    ON temp_bans (user_id);

CREATE INDEX IF NOT EXISTS idx_warnings_user
    ON warnings (user_id);

CREATE INDEX IF NOT EXISTS idx_scheduled_messages_created_by
    ON scheduled_messages (created_by);

CREATE INDEX IF NOT EXISTS idx_ask_mod_messages_author
    ON ask_mod_messages (author_id);

CREATE INDEX IF NOT EXISTS idx_data_subject_requests_user
    ON data_subject_requests (discord_user_id);

-- 3. Drop obsolete `tomato_stats.splatted_until` index (active splats migrated to
--    per-guild `tomato_splatted_states` in migration 0016).
DROP INDEX IF EXISTS idx_tomato_stats_splatted_until;

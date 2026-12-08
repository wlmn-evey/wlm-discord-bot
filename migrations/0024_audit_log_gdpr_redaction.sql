-- =============================================================================
-- Migration 0024: GDPR Summary Redaction on `admin_audit_logs`
-- Updates `prevent_admin_audit_log_mutation()` so `v_target_scrub` permits
-- deterministic redaction of `summary` to `CONCAT('[erased member] ', OLD.action)`
-- ONLY on non-exempt rows (`category NOT IN ('moderation', 'automod', 'privacy')`)
-- when `wlm.allow_admin_audit_purge = 'on'` and `target_user_id` is being nulled.
-- All other mutations (tampering with structural columns, arbitrary summary
-- rewrites, or scrubbing exempt safety/privacy rows) remain strictly blocked.
-- =============================================================================

CREATE OR REPLACE FUNCTION prevent_admin_audit_log_mutation()
RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    v_actor_unchanged BOOLEAN;
    v_actor_scrub BOOLEAN;
    v_target_unchanged BOOLEAN;
    v_target_scrub BOOLEAN;
BEGIN
    IF TG_OP = 'DELETE' AND current_setting('wlm.allow_admin_audit_purge', true) = 'on' THEN
        RETURN OLD;
    END IF;

    IF TG_OP = 'UPDATE'
       AND current_setting('wlm.allow_admin_audit_purge', true) = 'on'
       AND NEW.id = OLD.id
       AND NEW.guild_id = OLD.guild_id
       AND NEW.category = OLD.category
       AND NEW.action = OLD.action
       AND NEW.target_type IS NOT DISTINCT FROM OLD.target_type
       AND NEW.source = OLD.source
       AND NEW.created_at = OLD.created_at
    THEN
        v_actor_unchanged := (
            NEW.actor_id IS NOT DISTINCT FROM OLD.actor_id
            AND NEW.actor_name = OLD.actor_name
        );
        v_actor_scrub := (
            OLD.actor_id IS NOT NULL
            AND NEW.actor_id IS NULL
            AND NEW.actor_name = '[erased]'
        );
        v_target_unchanged := (
            NEW.target_user_id IS NOT DISTINCT FROM OLD.target_user_id
            AND NEW.target_id IS NOT DISTINCT FROM OLD.target_id
            AND NEW.target_label = OLD.target_label
            AND NEW.summary = OLD.summary
            AND NEW.details IS NOT DISTINCT FROM OLD.details
        );
        v_target_scrub := (
            OLD.category NOT IN ('moderation', 'automod', 'privacy')
            AND OLD.target_user_id IS NOT NULL
            AND NEW.target_user_id IS NULL
            AND NEW.target_label = '[erased]'
            AND (NEW.target_id IS NULL OR NEW.target_id IS NOT DISTINCT FROM OLD.target_id)
            AND (
                NEW.summary = OLD.summary
                OR NEW.summary = CONCAT('[erased member] ', OLD.action)
            )
            AND (
                NEW.details IS NOT DISTINCT FROM OLD.details
                OR NEW.details = (
                    (OLD.details || '{"_target_erased":true}'::jsonb)
                    - 'member_id' - 'user_id' - 'username' - 'masked_email'
                )
            )
        );

        IF (v_actor_scrub AND v_target_unchanged)
           OR (v_target_scrub AND v_actor_unchanged)
           OR (v_actor_scrub AND v_target_scrub)
        THEN
            RETURN NEW;
        END IF;
    END IF;

    RAISE EXCEPTION 'admin_audit_logs rows are append-only and immutable: % is not allowed', TG_OP;
END;
$$;

-- =============================================================================
-- Migration 0023: Unified Admin Audit Log
-- Append-only, guild-scoped + global Bot Owner staff accountability ledger
-- with GDPR-safe anonymization trigger and 8 targeted query/erasure indexes.
-- =============================================================================

CREATE TABLE IF NOT EXISTS admin_audit_logs (
    id              BIGSERIAL PRIMARY KEY,
    guild_id        BIGINT NOT NULL CHECK (guild_id >= 0), -- >0 = Discord guild; 0 = platform-global Bot Owner event
    actor_id        BIGINT CHECK (actor_id IS NULL OR actor_id >= 0), -- NULL = System or GDPR-anonymized staff
    actor_name      TEXT NOT NULL DEFAULT '',              -- display snapshot; scrubbed to '[erased]' on actor erasure
    category        TEXT NOT NULL CHECK (category IN (
                        'config', 'roles', 'xp', 'privacy', 'donations',
                        'moderation', 'automod', 'onboarding', 'announcements',
                        'community', 'security', 'owner'
                    )),
    action          TEXT NOT NULL CHECK (length(action) BETWEEN 1 AND 80),
    target_type     TEXT CHECK (target_type IS NULL OR target_type IN (
                        'member', 'role', 'channel', 'guild', 'network', 'case',
                        'appeal', 'flag', 'rule', 'tier', 'template', 'dsr',
                        'donor_link', 'question', 'answer', 'suggestion', 'inquiry',
                        'scheduled_message', 'self_role_group', 'census_category',
                        'rampage', 'session', 'backup', 'settings'
                    )),
    target_id       TEXT,                                  -- snowflake or DB row ID as string
    target_user_id  BIGINT CHECK (target_user_id IS NULL OR target_user_id > 0), -- indexed member ref for filtering & GDPR
    target_label    TEXT NOT NULL DEFAULT '',              -- human snapshot (#channel, @role, DSR #42, masked email)
    summary         TEXT NOT NULL CHECK (length(summary) <= 500),
    details         JSONB NOT NULL DEFAULT '{}'::jsonb,    -- sanitized structured metadata (<= 8 KiB)
    source          TEXT NOT NULL DEFAULT 'dashboard'
                    CHECK (source IN ('dashboard', 'discord', 'system', 'api')),
    created_at      TEXT NOT NULL DEFAULT utc_now_iso()    -- UTC RFC3339 matching 0001..0021
);

-- 1. Primary feed, date-range, keyset (`id < before_id`), and offset pagination.
CREATE INDEX IF NOT EXISTS idx_admin_audit_logs_guild_created
    ON admin_audit_logs (guild_id, created_at DESC, id DESC);

-- 2. Category filter.
CREATE INDEX IF NOT EXISTS idx_admin_audit_logs_guild_category_created
    ON admin_audit_logs (guild_id, category, created_at DESC, id DESC);

-- 3. Exact action filter & distinct facet.
CREATE INDEX IF NOT EXISTS idx_admin_audit_logs_guild_action_created
    ON admin_audit_logs (guild_id, action, created_at DESC, id DESC);

-- 4. Source filter.
CREATE INDEX IF NOT EXISTS idx_admin_audit_logs_guild_source_created
    ON admin_audit_logs (guild_id, source, created_at DESC, id DESC);

-- 5. Actor filter.
CREATE INDEX IF NOT EXISTS idx_admin_audit_logs_guild_actor_created
    ON admin_audit_logs (guild_id, actor_id, created_at DESC, id DESC)
    WHERE actor_id IS NOT NULL;

-- 6. Target member filter.
CREATE INDEX IF NOT EXISTS idx_admin_audit_logs_guild_target_user_created
    ON admin_audit_logs (guild_id, target_user_id, created_at DESC, id DESC)
    WHERE target_user_id IS NOT NULL;

-- 7. Platform-wide GDPR actor erasure.
CREATE INDEX IF NOT EXISTS idx_admin_audit_logs_actor_erasure
    ON admin_audit_logs (actor_id)
    WHERE actor_id IS NOT NULL;

-- 8. Platform-wide GDPR target erasure.
CREATE INDEX IF NOT EXISTS idx_admin_audit_logs_target_user_erasure
    ON admin_audit_logs (target_user_id)
    WHERE target_user_id IS NOT NULL;

-- Append-only immutability trigger:
-- - DELETE is blocked unless `SET LOCAL wlm.allow_admin_audit_purge = 'on'` (retention cleanup only).
-- - UPDATE is blocked unless `SET LOCAL wlm.allow_admin_audit_purge = 'on'` AND all structural
--   columns remain identical AND the mutation is strictly a GDPR actor or non-exempt target scrub.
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
       AND NEW.summary = OLD.summary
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
            AND NEW.details IS NOT DISTINCT FROM OLD.details
        );
        v_target_scrub := (
            OLD.category NOT IN ('moderation', 'automod', 'privacy')
            AND OLD.target_user_id IS NOT NULL
            AND NEW.target_user_id IS NULL
            AND NEW.target_label = '[erased]'
            AND (NEW.target_id IS NULL OR NEW.target_id IS NOT DISTINCT FROM OLD.target_id)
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

DROP TRIGGER IF EXISTS admin_audit_logs_no_update ON admin_audit_logs;
CREATE TRIGGER admin_audit_logs_no_update
    BEFORE UPDATE ON admin_audit_logs
    FOR EACH ROW EXECUTE FUNCTION prevent_admin_audit_log_mutation();

DROP TRIGGER IF EXISTS admin_audit_logs_no_delete ON admin_audit_logs;
CREATE TRIGGER admin_audit_logs_no_delete
    BEFORE DELETE ON admin_audit_logs
    FOR EACH ROW EXECUTE FUNCTION prevent_admin_audit_log_mutation();

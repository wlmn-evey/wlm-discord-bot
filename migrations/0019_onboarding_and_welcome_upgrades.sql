-- =============================================================================
-- Migration 0019: Onboarding & Welcome Wagon Upgrades
--   - Self-assignable role picker groups & options (/roles)
--   - Onboarding Census settings, categories, options & member responses (/census)
--   - Welcome Queue claiming, notes, engaged undo, escalation & falling-off flags
--   - Automated post-approval Check-In DMs & Falling-Off Detection
--   - Privacy restriction extension: 'checkin_dms'
-- =============================================================================

-- 1. Self-assignable role picker groups & options
CREATE TABLE IF NOT EXISTS self_role_groups (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    name TEXT NOT NULL CHECK (char_length(name) >= 1 AND char_length(name) <= 80),
    description TEXT NOT NULL DEFAULT '' CHECK (char_length(description) <= 300),
    selection_mode TEXT NOT NULL DEFAULT 'multi' CHECK (selection_mode IN ('single', 'multi')),
    max_selections INTEGER NOT NULL DEFAULT 10 CHECK (max_selections >= 1 AND max_selections <= 25),
    sort_order INTEGER NOT NULL DEFAULT 0,
    is_enabled BOOLEAN NOT NULL DEFAULT TRUE,
    created_by BIGINT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_self_role_groups_guild_name
    ON self_role_groups (guild_id, LOWER(name));

CREATE INDEX IF NOT EXISTS idx_self_role_groups_guild_sort
    ON self_role_groups (guild_id, sort_order, id);

CREATE TABLE IF NOT EXISTS self_role_options (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    group_id BIGINT NOT NULL REFERENCES self_role_groups(id) ON DELETE CASCADE,
    role_id BIGINT NOT NULL,
    label TEXT NOT NULL CHECK (char_length(label) >= 1 AND char_length(label) <= 80),
    description TEXT NOT NULL DEFAULT '' CHECK (char_length(description) <= 100),
    emoji TEXT CHECK (emoji IS NULL OR char_length(emoji) <= 16),
    sort_order INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    UNIQUE (group_id, role_id)
);

CREATE INDEX IF NOT EXISTS idx_self_role_options_guild_group
    ON self_role_options (guild_id, group_id, sort_order, id);

-- 2. Onboarding Census settings, categories, options & member responses
CREATE TABLE IF NOT EXISTS onboarding_census_settings (
    guild_id BIGINT PRIMARY KEY,
    enabled BOOLEAN NOT NULL DEFAULT FALSE,
    prompt_in_welcome_dm BOOLEAN NOT NULL DEFAULT TRUE,
    intro_text TEXT NOT NULL DEFAULT 'Help us get to know you! Everything here is optional — pick what fits and we will set up any matching roles for you.'
        CHECK (char_length(intro_text) <= 500),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE TABLE IF NOT EXISTS onboarding_census_categories (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    name TEXT NOT NULL CHECK (char_length(name) >= 1 AND char_length(name) <= 80),
    prompt TEXT NOT NULL DEFAULT '' CHECK (char_length(prompt) <= 200),
    selection_mode TEXT NOT NULL DEFAULT 'single' CHECK (selection_mode IN ('single', 'multi')),
    max_selections INTEGER NOT NULL DEFAULT 1 CHECK (max_selections >= 1 AND max_selections <= 25),
    sort_order INTEGER NOT NULL DEFAULT 0,
    is_enabled BOOLEAN NOT NULL DEFAULT TRUE,
    created_by BIGINT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_census_categories_guild_name
    ON onboarding_census_categories (guild_id, LOWER(name));

CREATE INDEX IF NOT EXISTS idx_census_categories_guild_sort
    ON onboarding_census_categories (guild_id, sort_order, id);

CREATE TABLE IF NOT EXISTS onboarding_census_options (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    category_id BIGINT NOT NULL REFERENCES onboarding_census_categories(id) ON DELETE CASCADE,
    label TEXT NOT NULL CHECK (char_length(label) >= 1 AND char_length(label) <= 80),
    description TEXT NOT NULL DEFAULT '' CHECK (char_length(description) <= 100),
    emoji TEXT CHECK (emoji IS NULL OR char_length(emoji) <= 16),
    role_id BIGINT,
    sort_order INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_census_options_guild_cat
    ON onboarding_census_options (guild_id, category_id, sort_order, id);

CREATE TABLE IF NOT EXISTS onboarding_census_responses (
    guild_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    category_id BIGINT NOT NULL REFERENCES onboarding_census_categories(id) ON DELETE CASCADE,
    option_id BIGINT NOT NULL REFERENCES onboarding_census_options(id) ON DELETE CASCADE,
    selected_at TEXT NOT NULL DEFAULT utc_now_iso(),
    PRIMARY KEY (guild_id, user_id, category_id, option_id)
);

CREATE INDEX IF NOT EXISTS idx_census_responses_guild_user
    ON onboarding_census_responses (guild_id, user_id);

CREATE INDEX IF NOT EXISTS idx_census_responses_guild_option
    ON onboarding_census_responses (guild_id, option_id);

-- 3. Welcome Queue claiming, handoff notes, engaged state, escalation & falling-off flags
CREATE TABLE IF NOT EXISTS welcome_queue_items (
    guild_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'claimed', 'engaged', 'escalated', 'graduated', 'departed')),
    approved_at TEXT NOT NULL DEFAULT utc_now_iso(),
    claimed_by BIGINT,
    claimed_at TEXT,
    engaged_by BIGINT,
    engaged_at TEXT,
    escalated_by BIGINT,
    escalated_at TEXT,
    escalation_reason TEXT CHECK (escalation_reason IS NULL OR char_length(escalation_reason) <= 500),
    falling_off_flagged_at TEXT,
    notes TEXT NOT NULL DEFAULT '' CHECK (char_length(notes) <= 1000),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso(),
    PRIMARY KEY (guild_id, user_id)
);

CREATE INDEX IF NOT EXISTS idx_welcome_queue_guild_status
    ON welcome_queue_items (guild_id, status, approved_at DESC);

CREATE INDEX IF NOT EXISTS idx_welcome_queue_falling_off
    ON welcome_queue_items (guild_id, falling_off_flagged_at)
    WHERE falling_off_flagged_at IS NOT NULL;

-- 4. Automated Check-In DMs & Falling-Off Detection settings + scheduled deliveries
CREATE TABLE IF NOT EXISTS onboarding_checkin_settings (
    guild_id BIGINT PRIMARY KEY,
    checkin_dms_enabled BOOLEAN NOT NULL DEFAULT FALSE,
    checkin_delays_hours TEXT NOT NULL DEFAULT '[24, 72, 168]',
    checkin_templates TEXT NOT NULL DEFAULT '[]',
    falling_off_enabled BOOLEAN NOT NULL DEFAULT FALSE,
    falling_off_days INTEGER NOT NULL DEFAULT 7 CHECK (falling_off_days >= 1 AND falling_off_days <= 60),
    falling_off_channel_id BIGINT,
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE TABLE IF NOT EXISTS onboarding_checkin_dms (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    step_index INTEGER NOT NULL CHECK (step_index >= 1 AND step_index <= 3),
    scheduled_for TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'sent', 'dm_closed', 'opted_out', 'cancelled', 'failed')),
    claimed_at TEXT,
    sent_at TEXT,
    member_response TEXT CHECK (member_response IS NULL OR member_response IN ('doing_great', 'need_help', 'paused')),
    responded_at TEXT,
    error_detail TEXT CHECK (error_detail IS NULL OR char_length(error_detail) <= 400),
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    UNIQUE (guild_id, user_id, step_index)
);

CREATE INDEX IF NOT EXISTS idx_checkin_dms_due
    ON onboarding_checkin_dms (guild_id, scheduled_for ASC, id ASC)
    WHERE status = 'pending' AND claimed_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_checkin_dms_guild_user
    ON onboarding_checkin_dms (guild_id, user_id);

-- 5. Extend processing_restrictions CHECK constraint to allow 'checkin_dms'
DO $$
DECLARE
    v_conname TEXT;
BEGIN
    FOR v_conname IN
        SELECT c.conname
        FROM pg_constraint c
        WHERE c.conrelid = 'processing_restrictions'::regclass
          AND c.contype = 'c'
          AND pg_get_constraintdef(c.oid) LIKE '%restriction_type%'
    LOOP
        EXECUTE format('ALTER TABLE processing_restrictions DROP CONSTRAINT %I', v_conname);
    END LOOP;

    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conrelid = 'processing_restrictions'::regclass
          AND conname = 'processing_restrictions_restriction_type_check'
    ) THEN
        ALTER TABLE processing_restrictions
            ADD CONSTRAINT processing_restrictions_restriction_type_check
            CHECK (restriction_type IN (
                'xp_tracking',
                'game_participation',
                'qa_participation',
                'birthday_announcements',
                'checkin_dms',
                'profile_analytics'
            ));
    END IF;
END $$;

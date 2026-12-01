-- ============================================================
-- WLM Network Discord Bot & Staff Dashboard — PostgreSQL Schema
-- ============================================================
-- All timestamps are stored as UTC RFC3339 strings (YYYY-MM-DDTHH:MM:SSZ)
-- for wire-level parity with existing API consumers and Discord formatters.

CREATE OR REPLACE FUNCTION utc_now_iso() RETURNS TEXT LANGUAGE SQL STABLE AS $$
    SELECT to_char(timezone('UTC', clock_timestamp()), 'YYYY-MM-DD"T"HH24:MI:SS"Z"')
$$;

-- ── Core Users & Levels ─────────────────────────────────────────────────────

CREATE TABLE IF NOT EXISTS users (
    id BIGSERIAL PRIMARY KEY,
    user_id BIGINT NOT NULL,
    guild_id BIGINT NOT NULL,
    xp BIGINT NOT NULL DEFAULT 0,
    level BIGINT NOT NULL DEFAULT 1,
    is_approved BOOLEAN NOT NULL DEFAULT FALSE,
    notes TEXT NOT NULL DEFAULT '',
    last_xp_at TEXT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso(),
    UNIQUE (user_id, guild_id)
);

CREATE INDEX IF NOT EXISTS idx_users_guild_user ON users (guild_id, user_id);
CREATE INDEX IF NOT EXISTS idx_users_guild_xp ON users (guild_id, xp DESC, user_id ASC);

CREATE TABLE IF NOT EXISTS level_role_rewards (
    guild_id BIGINT NOT NULL,
    level BIGINT NOT NULL,
    role_id BIGINT NOT NULL,
    bonus_coins BIGINT NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    PRIMARY KEY (guild_id, level)
);

-- ── Welcome Wagon & Activity ────────────────────────────────────────────────

CREATE TABLE IF NOT EXISTS activity (
    user_id BIGINT PRIMARY KEY,
    message_count BIGINT NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE TABLE IF NOT EXISTS graduation_queue (
    user_id BIGINT PRIMARY KEY,
    requested_by BIGINT,
    added_at TEXT NOT NULL DEFAULT utc_now_iso()
);

-- ── Flags, Warnings, Notes, Channel Locks & Moderation Logs ─────────────────

CREATE TABLE IF NOT EXISTS warnings (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    channel_id BIGINT,
    user_id BIGINT,
    moderator_id BIGINT NOT NULL,
    reason TEXT NOT NULL,
    warning_type TEXT NOT NULL CHECK (warning_type IN ('yellow', 'red')),
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    resolved_by BIGINT,
    resolved_at TEXT,
    resolution_note TEXT,
    deleted_at TEXT,
    log_channel_id BIGINT,
    log_message_id BIGINT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_warnings_guild_channel_created
    ON warnings (guild_id, channel_id, created_at);
CREATE INDEX IF NOT EXISTS idx_warnings_guild_active
    ON warnings (guild_id, is_active);
CREATE INDEX IF NOT EXISTS idx_warnings_guild_user
    ON warnings (guild_id, user_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_warnings_guild_deleted_active
    ON warnings (guild_id, deleted_at, is_active, created_at DESC);

CREATE TABLE IF NOT EXISTS moderation_logs (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    action TEXT NOT NULL,
    target_user_id BIGINT,
    channel_id BIGINT,
    moderator_id BIGINT NOT NULL,
    reason TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_moderation_logs_guild_created
    ON moderation_logs (guild_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_moderation_logs_guild_action_time
    ON moderation_logs (guild_id, action, created_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS member_notes (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    author_id BIGINT NOT NULL,
    author_name TEXT NOT NULL DEFAULT '',
    content TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_member_notes_guild_user_time
    ON member_notes (guild_id, user_id, created_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS channel_locks (
    guild_id BIGINT NOT NULL,
    channel_id BIGINT NOT NULL,
    role_id BIGINT NOT NULL,
    had_overwrite BOOLEAN NOT NULL DEFAULT FALSE,
    prev_allow BIGINT NOT NULL DEFAULT 0,
    prev_deny BIGINT NOT NULL DEFAULT 0,
    locked_by BIGINT NOT NULL,
    locked_at TEXT NOT NULL DEFAULT utc_now_iso(),
    unlock_at TEXT,
    is_thread BOOLEAN NOT NULL DEFAULT FALSE,
    PRIMARY KEY (channel_id, role_id)
);

CREATE INDEX IF NOT EXISTS idx_channel_locks_guild_channel
    ON channel_locks (guild_id, channel_id);
CREATE INDEX IF NOT EXISTS idx_channel_locks_unlock_at
    ON channel_locks (unlock_at)
    WHERE unlock_at IS NOT NULL;

-- ── Tomato Throwing Game, Basil & Caprese ───────────────────────────────────

CREATE TABLE IF NOT EXISTS tomato_stats (
    user_id BIGINT PRIMARY KEY,
    tomatoes_thrown BIGINT NOT NULL DEFAULT 0,
    tomatoes_landed BIGINT NOT NULL DEFAULT 0,
    tomatoes_dodged BIGINT NOT NULL DEFAULT 0,
    times_hit BIGINT NOT NULL DEFAULT 0,
    claimed_starter BOOLEAN NOT NULL DEFAULT FALSE,
    coins BIGINT NOT NULL DEFAULT 0,
    last_daily_claim TEXT,
    message_count BIGINT NOT NULL DEFAULT 0,
    next_milestone BIGINT,
    daily_streak BIGINT NOT NULL DEFAULT 0,
    best_daily_streak BIGINT NOT NULL DEFAULT 0,
    lootbox_pity BIGINT NOT NULL DEFAULT 0,
    current_hit_streak BIGINT NOT NULL DEFAULT 0,
    best_hit_streak BIGINT NOT NULL DEFAULT 0,
    current_dodge_streak BIGINT NOT NULL DEFAULT 0,
    best_dodge_streak BIGINT NOT NULL DEFAULT 0,
    perfect_catches BIGINT NOT NULL DEFAULT 0,
    fastest_dodge_ms BIGINT,
    duels_won BIGINT NOT NULL DEFAULT 0,
    duels_lost BIGINT NOT NULL DEFAULT 0,
    opted_out BOOLEAN NOT NULL DEFAULT FALSE,
    basil_only BOOLEAN NOT NULL DEFAULT FALSE,
    basil_given BIGINT NOT NULL DEFAULT 0,
    basil_received BIGINT NOT NULL DEFAULT 0,
    basil_buff_charges BIGINT NOT NULL DEFAULT 0,
    caprese_plated BIGINT NOT NULL DEFAULT 0,
    splatted_until TEXT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE TABLE IF NOT EXISTS tomato_inventory (
    id BIGSERIAL PRIMARY KEY,
    user_id BIGINT NOT NULL,
    item_name TEXT NOT NULL,
    quantity BIGINT NOT NULL DEFAULT 1 CHECK (quantity >= 0),
    UNIQUE (user_id, item_name)
);

CREATE INDEX IF NOT EXISTS idx_tomato_inventory_user ON tomato_inventory (user_id);

-- ── SAM Channel Health Appraisal & History ──────────────────────────────────

CREATE TABLE IF NOT EXISTS sam_reports (
    channel_id BIGINT PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    channel_name TEXT NOT NULL,
    category_name TEXT NOT NULL DEFAULT 'N/A',
    has_topic BOOLEAN NOT NULL DEFAULT FALSE,
    has_pinned_messages BOOLEAN NOT NULL DEFAULT FALSE,
    naming_convention_ok BOOLEAN NOT NULL DEFAULT FALSE,
    permissions_ok BOOLEAN NOT NULL DEFAULT TRUE,
    last_message_at TEXT,
    message_count_14d BIGINT NOT NULL DEFAULT 0,
    is_underutilized BOOLEAN NOT NULL DEFAULT FALSE,
    moderation_actions_14d BIGINT NOT NULL DEFAULT 0,
    health_score BIGINT NOT NULL DEFAULT 100,
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_sam_reports_guild_score
    ON sam_reports (guild_id, health_score);

CREATE TABLE IF NOT EXISTS sam_appraisal_runs (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    channel_count BIGINT NOT NULL,
    avg_score DOUBLE PRECISION NOT NULL,
    underutilized_count BIGINT NOT NULL,
    triggered_by TEXT NOT NULL DEFAULT 'scheduled',
    created_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_sam_runs_guild_time
    ON sam_appraisal_runs (guild_id, created_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS sam_report_history (
    id BIGSERIAL PRIMARY KEY,
    run_id BIGINT NOT NULL REFERENCES sam_appraisal_runs(id) ON DELETE CASCADE,
    guild_id BIGINT NOT NULL,
    channel_id BIGINT NOT NULL,
    channel_name TEXT NOT NULL,
    category_name TEXT NOT NULL,
    health_score BIGINT NOT NULL,
    message_count_14d BIGINT NOT NULL,
    moderation_actions_14d BIGINT NOT NULL,
    is_underutilized BOOLEAN NOT NULL DEFAULT FALSE,
    recorded_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_sam_history_guild_channel_time
    ON sam_report_history (guild_id, channel_id, recorded_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_sam_history_run
    ON sam_report_history (run_id);

-- ── Guild Settings, Sessions & Scheduled Job Runs ───────────────────────────

CREATE TABLE IF NOT EXISTS guild_settings (
    guild_id BIGINT PRIMARY KEY,
    welcome_graduation_threshold BIGINT,
    welcome_wagon_report_channel_id BIGINT,
    welcome_celebration_channel_id BIGINT,
    pronoun_regex TEXT,
    pronoun_format_hint TEXT,
    mod_log_channel_id BIGINT,
    flag_alert_channel_id BIGINT,
    level_up_channel_id BIGINT,
    level_up_announcements BOOLEAN NOT NULL DEFAULT TRUE,
    level_up_overflow_only BOOLEAN NOT NULL DEFAULT FALSE,
    sam_excluded_channel_ids TEXT,
    sam_excluded_category_ids TEXT,
    sam_report_channel_id BIGINT,
    sam_digest_cadence TEXT NOT NULL DEFAULT 'off',
    xp_excluded_channel_ids TEXT,
    xp_excluded_category_ids TEXT,
    tomato_splatted_role_id BIGINT,
    busy_mode TEXT NOT NULL DEFAULT 'balanced',
    busy_exempt_channel_ids TEXT NOT NULL DEFAULT '[]',
    busy_exempt_category_ids TEXT NOT NULL DEFAULT '[]',
    cleared_fields TEXT,
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    public_id TEXT,
    user_id BIGINT NOT NULL,
    username TEXT NOT NULL,
    display_name TEXT NOT NULL,
    avatar_url TEXT,
    is_admin BOOLEAN NOT NULL DEFAULT FALSE,
    is_moderator BOOLEAN NOT NULL DEFAULT FALSE,
    is_welcome_wagon BOOLEAN NOT NULL DEFAULT FALSE,
    user_agent TEXT,
    last_seen_at TEXT,
    expires_at TEXT NOT NULL,
    revoked_at TEXT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_sessions_user_id ON sessions (user_id);
CREATE INDEX IF NOT EXISTS idx_sessions_expires_at ON sessions (expires_at);
CREATE UNIQUE INDEX IF NOT EXISTS idx_sessions_public_id
    ON sessions (public_id)
    WHERE public_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS scheduled_job_runs (
    job_name TEXT PRIMARY KEY,
    last_run_at TEXT NOT NULL
);

-- ── Community Q&A System ────────────────────────────────────────────────────

CREATE TABLE IF NOT EXISTS qa_settings (
    guild_id BIGINT PRIMARY KEY,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    mod_alert_channel_id BIGINT,
    helper_channel_id BIGINT,
    helper_role_id BIGINT,
    escalation_enabled BOOLEAN NOT NULL DEFAULT TRUE,
    xp_awards_enabled BOOLEAN NOT NULL DEFAULT FALSE,
    xp_accepted_answer BIGINT NOT NULL DEFAULT 25,
    xp_highly_voted_question BIGINT NOT NULL DEFAULT 10,
    xp_highly_voted_answer BIGINT NOT NULL DEFAULT 15,
    highly_voted_question_threshold BIGINT NOT NULL DEFAULT 5,
    highly_voted_answer_threshold BIGINT NOT NULL DEFAULT 3,
    questions_per_day BIGINT NOT NULL DEFAULT 5,
    answers_per_day BIGINT NOT NULL DEFAULT 20,
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE TABLE IF NOT EXISTS qa_categories (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    name TEXT NOT NULL,
    slug TEXT NOT NULL,
    description TEXT,
    display_order BIGINT NOT NULL DEFAULT 0,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    created_by BIGINT NOT NULL,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso(),
    UNIQUE (guild_id, slug)
);

CREATE INDEX IF NOT EXISTS idx_qa_categories_guild_order
    ON qa_categories (guild_id, display_order, id);

CREATE TABLE IF NOT EXISTS qa_tags (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    name TEXT NOT NULL,
    slug TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    UNIQUE (guild_id, slug)
);

CREATE INDEX IF NOT EXISTS idx_qa_tags_guild_name
    ON qa_tags (guild_id, name);

CREATE TABLE IF NOT EXISTS qa_questions (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    category_id BIGINT NOT NULL REFERENCES qa_categories(id) ON DELETE RESTRICT,
    author_id BIGINT NOT NULL,
    show_author_name BOOLEAN NOT NULL DEFAULT FALSE,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'approved', 'rejected', 'closed')),
    vote_score BIGINT NOT NULL DEFAULT 0,
    answer_count BIGINT NOT NULL DEFAULT 0,
    view_count BIGINT NOT NULL DEFAULT 0,
    accepted_answer_id BIGINT,
    escalation_level BIGINT NOT NULL DEFAULT 0
        CHECK (escalation_level >= 0 AND escalation_level <= 3),
    moderated_by BIGINT,
    moderated_at TEXT,
    moderation_reason TEXT,
    closed_at TEXT,
    closed_by BIGINT,
    close_reason TEXT,
    internal_close_note TEXT,
    mod_alert_channel_id BIGINT,
    mod_alert_message_id BIGINT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_qa_questions_guild_status
    ON qa_questions (guild_id, status, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_qa_questions_guild_category
    ON qa_questions (guild_id, category_id, status);
CREATE INDEX IF NOT EXISTS idx_qa_questions_author
    ON qa_questions (guild_id, author_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_qa_questions_stale
    ON qa_questions (guild_id, created_at)
    WHERE status = 'approved' AND answer_count = 0 AND escalation_level < 3;
CREATE INDEX IF NOT EXISTS idx_qa_questions_fts
    ON qa_questions USING gin (to_tsvector('english', title || ' ' || body));

CREATE TABLE IF NOT EXISTS qa_question_tags (
    question_id BIGINT NOT NULL REFERENCES qa_questions(id) ON DELETE CASCADE,
    tag_id BIGINT NOT NULL REFERENCES qa_tags(id) ON DELETE CASCADE,
    PRIMARY KEY (question_id, tag_id)
);

CREATE INDEX IF NOT EXISTS idx_qa_question_tags_tag
    ON qa_question_tags (tag_id);

CREATE TABLE IF NOT EXISTS qa_answers (
    id BIGSERIAL PRIMARY KEY,
    question_id BIGINT NOT NULL REFERENCES qa_questions(id) ON DELETE CASCADE,
    guild_id BIGINT NOT NULL,
    author_id BIGINT NOT NULL,
    show_author_name BOOLEAN NOT NULL DEFAULT FALSE,
    body TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'approved', 'rejected')),
    is_accepted BOOLEAN NOT NULL DEFAULT FALSE,
    vote_score BIGINT NOT NULL DEFAULT 0,
    moderated_by BIGINT,
    moderated_at TEXT,
    moderation_reason TEXT,
    mod_alert_channel_id BIGINT,
    mod_alert_message_id BIGINT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso(),
    UNIQUE (question_id, author_id)
);

CREATE INDEX IF NOT EXISTS idx_qa_answers_question_status
    ON qa_answers (question_id, status, is_accepted DESC, vote_score DESC, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_qa_answers_guild_status
    ON qa_answers (guild_id, status, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_qa_answers_author
    ON qa_answers (guild_id, author_id, created_at DESC);

CREATE TABLE IF NOT EXISTS qa_votes (
    id BIGSERIAL PRIMARY KEY,
    voter_id BIGINT NOT NULL,
    target_type TEXT NOT NULL CHECK (target_type IN ('question', 'answer')),
    target_id BIGINT NOT NULL,
    guild_id BIGINT NOT NULL,
    value BIGINT NOT NULL CHECK (value IN (-1, 1)),
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso(),
    UNIQUE (voter_id, target_type, target_id)
);

CREATE INDEX IF NOT EXISTS idx_qa_votes_target
    ON qa_votes (target_type, target_id);

CREATE TABLE IF NOT EXISTS qa_escalation_log (
    id BIGSERIAL PRIMARY KEY,
    question_id BIGINT NOT NULL REFERENCES qa_questions(id) ON DELETE RESTRICT,
    guild_id BIGINT NOT NULL,
    level BIGINT NOT NULL CHECK (level >= 1 AND level <= 3),
    action TEXT NOT NULL CHECK (action IN ('notify_helpers', 'pin_question', 'assign_helper')),
    detail TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_qa_escalation_log_question
    ON qa_escalation_log (question_id, created_at DESC);

CREATE OR REPLACE FUNCTION prevent_qa_escalation_log_mutation()
RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'qa_escalation_log rows are immutable: % is not allowed', TG_OP;
END;
$$;

DROP TRIGGER IF EXISTS qa_escalation_log_no_update ON qa_escalation_log;
CREATE TRIGGER qa_escalation_log_no_update
    BEFORE UPDATE ON qa_escalation_log
    FOR EACH ROW EXECUTE FUNCTION prevent_qa_escalation_log_mutation();

DROP TRIGGER IF EXISTS qa_escalation_log_no_delete ON qa_escalation_log;
CREATE TRIGGER qa_escalation_log_no_delete
    BEFORE DELETE ON qa_escalation_log
    FOR EACH ROW EXECUTE FUNCTION prevent_qa_escalation_log_mutation();

CREATE TABLE IF NOT EXISTS qa_xp_awards (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    award_kind TEXT NOT NULL
        CHECK (award_kind IN ('accepted_answer', 'highly_voted_question', 'highly_voted_answer')),
    target_id BIGINT NOT NULL,
    xp_amount BIGINT NOT NULL,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    UNIQUE (guild_id, award_kind, target_id)
);

CREATE INDEX IF NOT EXISTS idx_qa_xp_awards_guild
    ON qa_xp_awards (guild_id, created_at DESC);

-- =============================================================================
-- Suggestion Box & Ask a Mod Systems
-- =============================================================================

-- ── Suggestion Box ──────────────────────────────────────────────────────────

CREATE TABLE IF NOT EXISTS suggestion_settings (
    guild_id BIGINT PRIMARY KEY,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    require_approval BOOLEAN NOT NULL DEFAULT TRUE,
    board_channel_id BIGINT,
    mod_alert_channel_id BIGINT,
    auto_create_discussion_thread BOOLEAN NOT NULL DEFAULT FALSE,
    allow_anonymous BOOLEAN NOT NULL DEFAULT TRUE,
    suggestions_per_day BIGINT NOT NULL DEFAULT 5,
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE TABLE IF NOT EXISTS suggestions (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    author_id BIGINT NOT NULL,
    show_author_name BOOLEAN NOT NULL DEFAULT FALSE,
    category TEXT NOT NULL DEFAULT 'general'
        CHECK (category IN ('general', 'events', 'channels', 'bot', 'rules', 'other')),
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'open', 'under_review', 'planned', 'implemented', 'declined', 'rejected')),
    upvotes BIGINT NOT NULL DEFAULT 0,
    downvotes BIGINT NOT NULL DEFAULT 0,
    vote_score BIGINT NOT NULL DEFAULT 0,
    staff_response TEXT,
    internal_note TEXT,
    moderated_by BIGINT,
    moderated_at TEXT,
    status_updated_by BIGINT,
    status_updated_at TEXT,
    board_channel_id BIGINT,
    board_message_id BIGINT,
    board_thread_id BIGINT,
    mod_alert_channel_id BIGINT,
    mod_alert_message_id BIGINT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_suggestions_guild_status
    ON suggestions (guild_id, status, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_suggestions_guild_author
    ON suggestions (guild_id, author_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_suggestions_guild_votes
    ON suggestions (guild_id, vote_score DESC, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_suggestions_fts
    ON suggestions USING gin (to_tsvector('english', title || ' ' || body));

CREATE TABLE IF NOT EXISTS suggestion_votes (
    id BIGSERIAL PRIMARY KEY,
    suggestion_id BIGINT NOT NULL REFERENCES suggestions(id) ON DELETE CASCADE,
    guild_id BIGINT NOT NULL,
    voter_id BIGINT NOT NULL,
    value SMALLINT NOT NULL CHECK (value IN (-1, 1)),
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso(),
    UNIQUE (suggestion_id, voter_id)
);

CREATE INDEX IF NOT EXISTS idx_suggestion_votes_suggestion
    ON suggestion_votes (suggestion_id, value);

-- ── Ask a Mod (Private Thread Inquiries) ────────────────────────────────────

CREATE TABLE IF NOT EXISTS ask_mod_settings (
    guild_id BIGINT PRIMARY KEY,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    parent_channel_id BIGINT,
    staff_alert_channel_id BIGINT,
    ping_role_ids TEXT NOT NULL DEFAULT '[]',
    max_open_per_user BIGINT NOT NULL DEFAULT 2,
    cooldown_minutes BIGINT NOT NULL DEFAULT 5,
    auto_archive_minutes BIGINT NOT NULL DEFAULT 4320
        CHECK (auto_archive_minutes IN (60, 1440, 4320, 10080)),
    welcome_message TEXT,
    dm_on_close BOOLEAN NOT NULL DEFAULT TRUE,
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE TABLE IF NOT EXISTS ask_mod_threads (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    author_id BIGINT NOT NULL,
    topic TEXT NOT NULL DEFAULT 'question'
        CHECK (topic IN ('question', 'rule_clarification', 'role_access', 'concern', 'other')),
    subject TEXT NOT NULL,
    initial_message TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'open'
        CHECK (status IN ('open', 'claimed', 'resolved', 'closed')),
    parent_channel_id BIGINT NOT NULL,
    thread_id BIGINT NOT NULL,
    starter_message_id BIGINT,
    staff_alert_channel_id BIGINT,
    staff_alert_message_id BIGINT,
    claimed_by BIGINT,
    claimed_at TEXT,
    closed_by BIGINT,
    closed_at TEXT,
    close_summary TEXT,
    internal_note TEXT,
    message_count BIGINT NOT NULL DEFAULT 0,
    last_message_at TEXT NOT NULL DEFAULT utc_now_iso(),
    last_message_by BIGINT,
    last_staff_reply_at TEXT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso(),
    UNIQUE (guild_id, thread_id)
);

CREATE INDEX IF NOT EXISTS idx_ask_mod_threads_guild_status
    ON ask_mod_threads (guild_id, status, last_message_at DESC);
CREATE INDEX IF NOT EXISTS idx_ask_mod_threads_guild_author
    ON ask_mod_threads (guild_id, author_id, status, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_ask_mod_threads_fts
    ON ask_mod_threads USING gin (to_tsvector('english', subject || ' ' || initial_message));

CREATE TABLE IF NOT EXISTS ask_mod_messages (
    id BIGSERIAL PRIMARY KEY,
    inquiry_id BIGINT NOT NULL REFERENCES ask_mod_threads(id) ON DELETE CASCADE,
    guild_id BIGINT NOT NULL,
    discord_message_id BIGINT,
    author_id BIGINT NOT NULL,
    author_name TEXT NOT NULL,
    is_staff BOOLEAN NOT NULL DEFAULT FALSE,
    via_dashboard BOOLEAN NOT NULL DEFAULT FALSE,
    content TEXT NOT NULL,
    attachments_json TEXT NOT NULL DEFAULT '[]',
    edited_at TEXT,
    deleted_at TEXT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_ask_mod_messages_inquiry
    ON ask_mod_messages (inquiry_id, created_at ASC, id ASC);
CREATE UNIQUE INDEX IF NOT EXISTS idx_ask_mod_messages_discord_id
    ON ask_mod_messages (guild_id, discord_message_id)
    WHERE discord_message_id IS NOT NULL;

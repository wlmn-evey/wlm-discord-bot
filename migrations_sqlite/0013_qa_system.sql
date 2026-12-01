-- ============================================================
-- Community Q&A System — SQLite Schema (Phase 1)
-- ============================================================

-- Per-guild Q&A configuration (cleanly decoupled from core guild_settings)
CREATE TABLE IF NOT EXISTS qa_settings (
    guild_id INTEGER PRIMARY KEY,
    enabled INTEGER NOT NULL DEFAULT 1,
    mod_alert_channel_id INTEGER,
    helper_channel_id INTEGER,
    helper_role_id INTEGER,
    escalation_enabled INTEGER NOT NULL DEFAULT 1,
    xp_awards_enabled INTEGER NOT NULL DEFAULT 0,
    xp_accepted_answer INTEGER NOT NULL DEFAULT 25,
    xp_highly_voted_question INTEGER NOT NULL DEFAULT 10,
    xp_highly_voted_answer INTEGER NOT NULL DEFAULT 15,
    highly_voted_question_threshold INTEGER NOT NULL DEFAULT 5,
    highly_voted_answer_threshold INTEGER NOT NULL DEFAULT 3,
    questions_per_day INTEGER NOT NULL DEFAULT 5,
    answers_per_day INTEGER NOT NULL DEFAULT 20,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

-- Admin-managed question categories (FK-protected deletion)
CREATE TABLE IF NOT EXISTS qa_categories (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    guild_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    slug TEXT NOT NULL,
    description TEXT,
    display_order INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_by INTEGER NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    UNIQUE (guild_id, slug)
);

CREATE INDEX IF NOT EXISTS idx_qa_categories_guild_order
    ON qa_categories (guild_id, display_order, id);

-- Admin-managed tags (members may pick up to 5 when asking; mods/admins can edit)
CREATE TABLE IF NOT EXISTS qa_tags (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    guild_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    slug TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    UNIQUE (guild_id, slug)
);

CREATE INDEX IF NOT EXISTS idx_qa_tags_guild_name
    ON qa_tags (guild_id, name);

-- Questions with pre-moderation lifecycle & anonymous-by-default attribution
CREATE TABLE IF NOT EXISTS qa_questions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    guild_id INTEGER NOT NULL,
    category_id INTEGER NOT NULL REFERENCES qa_categories(id) ON DELETE RESTRICT,
    author_id INTEGER NOT NULL,
    show_author_name INTEGER NOT NULL DEFAULT 0,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'approved', 'rejected', 'closed')),
    vote_score INTEGER NOT NULL DEFAULT 0,
    answer_count INTEGER NOT NULL DEFAULT 0,
    view_count INTEGER NOT NULL DEFAULT 0,
    accepted_answer_id INTEGER,
    escalation_level INTEGER NOT NULL DEFAULT 0
        CHECK (escalation_level >= 0 AND escalation_level <= 3),
    moderated_by INTEGER,
    moderated_at TEXT,
    moderation_reason TEXT,
    closed_at TEXT,
    closed_by INTEGER,
    close_reason TEXT,
    internal_close_note TEXT,
    mod_alert_channel_id INTEGER,
    mod_alert_message_id INTEGER,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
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

-- Question <-> Tag join table
CREATE TABLE IF NOT EXISTS qa_question_tags (
    question_id INTEGER NOT NULL REFERENCES qa_questions(id) ON DELETE CASCADE,
    tag_id INTEGER NOT NULL REFERENCES qa_tags(id) ON DELETE CASCADE,
    PRIMARY KEY (question_id, tag_id)
);

CREATE INDEX IF NOT EXISTS idx_qa_question_tags_tag
    ON qa_question_tags (tag_id);

-- Answers with pre-moderation lifecycle, anonymous-by-default attribution, one answer per user per question
CREATE TABLE IF NOT EXISTS qa_answers (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    question_id INTEGER NOT NULL REFERENCES qa_questions(id) ON DELETE CASCADE,
    guild_id INTEGER NOT NULL,
    author_id INTEGER NOT NULL,
    show_author_name INTEGER NOT NULL DEFAULT 0,
    body TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'approved', 'rejected')),
    is_accepted INTEGER NOT NULL DEFAULT 0,
    vote_score INTEGER NOT NULL DEFAULT 0,
    moderated_by INTEGER,
    moderated_at TEXT,
    moderation_reason TEXT,
    mod_alert_channel_id INTEGER,
    mod_alert_message_id INTEGER,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    UNIQUE (question_id, author_id)
);

CREATE INDEX IF NOT EXISTS idx_qa_answers_question_status
    ON qa_answers (question_id, status, is_accepted DESC, vote_score DESC, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_qa_answers_guild_status
    ON qa_answers (guild_id, status, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_qa_answers_author
    ON qa_answers (guild_id, author_id, created_at DESC);

-- Polymorphic votes (+1 / -1) on questions and answers
CREATE TABLE IF NOT EXISTS qa_votes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    voter_id INTEGER NOT NULL,
    target_type TEXT NOT NULL CHECK (target_type IN ('question', 'answer')),
    target_id INTEGER NOT NULL,
    guild_id INTEGER NOT NULL,
    value INTEGER NOT NULL CHECK (value IN (-1, 1)),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    UNIQUE (voter_id, target_type, target_id)
);

CREATE INDEX IF NOT EXISTS idx_qa_votes_target
    ON qa_votes (target_type, target_id);

-- Append-only escalation audit trail
CREATE TABLE IF NOT EXISTS qa_escalation_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    question_id INTEGER NOT NULL REFERENCES qa_questions(id) ON DELETE RESTRICT,
    guild_id INTEGER NOT NULL,
    level INTEGER NOT NULL CHECK (level >= 1 AND level <= 3),
    action TEXT NOT NULL CHECK (action IN ('notify_helpers', 'pin_question', 'assign_helper')),
    detail TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE INDEX IF NOT EXISTS idx_qa_escalation_log_question
    ON qa_escalation_log (question_id, created_at DESC);

CREATE TRIGGER IF NOT EXISTS qa_escalation_log_no_update
BEFORE UPDATE ON qa_escalation_log
BEGIN
    SELECT RAISE(ABORT, 'qa_escalation_log rows are immutable: UPDATE is not allowed');
END;

CREATE TRIGGER IF NOT EXISTS qa_escalation_log_no_delete
BEFORE DELETE ON qa_escalation_log
BEGIN
    SELECT RAISE(ABORT, 'qa_escalation_log rows are immutable: DELETE is not allowed');
END;

-- Idempotent Q&A XP award ledger
CREATE TABLE IF NOT EXISTS qa_xp_awards (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    guild_id INTEGER NOT NULL,
    user_id INTEGER NOT NULL,
    award_kind TEXT NOT NULL
        CHECK (award_kind IN ('accepted_answer', 'highly_voted_question', 'highly_voted_answer')),
    target_id INTEGER NOT NULL,
    xp_amount INTEGER NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    UNIQUE (guild_id, award_kind, target_id)
);

CREATE INDEX IF NOT EXISTS idx_qa_xp_awards_guild
    ON qa_xp_awards (guild_id, created_at DESC);

-- Full-text search index (SQLite FTS5) synced to qa_questions(title, body)
CREATE VIRTUAL TABLE IF NOT EXISTS qa_questions_fts USING fts5(
    title,
    body,
    content='qa_questions',
    content_rowid='id',
    tokenize='porter unicode61'
);

CREATE TRIGGER IF NOT EXISTS qa_questions_fts_ai AFTER INSERT ON qa_questions BEGIN
    INSERT INTO qa_questions_fts(rowid, title, body) VALUES (new.id, new.title, new.body);
END;

CREATE TRIGGER IF NOT EXISTS qa_questions_fts_ad AFTER DELETE ON qa_questions BEGIN
    INSERT INTO qa_questions_fts(qa_questions_fts, rowid, title, body)
    VALUES ('delete', old.id, old.title, old.body);
END;

CREATE TRIGGER IF NOT EXISTS qa_questions_fts_au AFTER UPDATE OF title, body ON qa_questions BEGIN
    INSERT INTO qa_questions_fts(qa_questions_fts, rowid, title, body)
    VALUES ('delete', old.id, old.title, old.body);
    INSERT INTO qa_questions_fts(rowid, title, body) VALUES (new.id, new.title, new.body);
END;

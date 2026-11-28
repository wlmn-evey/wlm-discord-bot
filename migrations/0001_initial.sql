-- Initial normalized SQLite schema for WLM Network Discord Bot
-- All timestamps are stored as UTC RFC3339 strings (YYYY-MM-DDTHH:MM:SSZ).

CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL,
    guild_id INTEGER NOT NULL,
    xp INTEGER NOT NULL DEFAULT 0,
    level INTEGER NOT NULL DEFAULT 1,
    is_approved INTEGER NOT NULL DEFAULT 0,
    notes TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    UNIQUE (user_id, guild_id)
);

CREATE INDEX IF NOT EXISTS idx_users_guild_user ON users (guild_id, user_id);

CREATE TABLE IF NOT EXISTS activity (
    user_id INTEGER PRIMARY KEY,
    message_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE TABLE IF NOT EXISTS warnings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    guild_id INTEGER NOT NULL,
    channel_id INTEGER,
    user_id INTEGER,
    moderator_id INTEGER NOT NULL,
    reason TEXT NOT NULL,
    warning_type TEXT NOT NULL CHECK (warning_type IN ('yellow', 'red')),
    is_active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE INDEX IF NOT EXISTS idx_warnings_guild_channel_created
    ON warnings (guild_id, channel_id, created_at);
CREATE INDEX IF NOT EXISTS idx_warnings_guild_active
    ON warnings (guild_id, is_active);

CREATE TABLE IF NOT EXISTS graduation_queue (
    user_id INTEGER PRIMARY KEY,
    added_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE TABLE IF NOT EXISTS tomato_stats (
    user_id INTEGER PRIMARY KEY,
    tomatoes_thrown INTEGER NOT NULL DEFAULT 0,
    tomatoes_landed INTEGER NOT NULL DEFAULT 0,
    tomatoes_dodged INTEGER NOT NULL DEFAULT 0,
    times_hit INTEGER NOT NULL DEFAULT 0,
    claimed_starter INTEGER NOT NULL DEFAULT 0,
    coins INTEGER NOT NULL DEFAULT 0,
    last_daily_claim TEXT,
    message_count INTEGER NOT NULL DEFAULT 0,
    next_milestone INTEGER,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE TABLE IF NOT EXISTS tomato_inventory (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL,
    item_name TEXT NOT NULL,
    quantity INTEGER NOT NULL DEFAULT 1 CHECK (quantity >= 0),
    UNIQUE (user_id, item_name)
);

CREATE INDEX IF NOT EXISTS idx_tomato_inventory_user ON tomato_inventory (user_id);

CREATE TABLE IF NOT EXISTS sam_reports (
    channel_id INTEGER PRIMARY KEY,
    guild_id INTEGER NOT NULL,
    channel_name TEXT NOT NULL,
    category_name TEXT NOT NULL DEFAULT 'N/A',
    has_topic INTEGER NOT NULL DEFAULT 0,
    has_pinned_messages INTEGER NOT NULL DEFAULT 0,
    naming_convention_ok INTEGER NOT NULL DEFAULT 0,
    permissions_ok INTEGER NOT NULL DEFAULT 1,
    last_message_at TEXT,
    message_count_14d INTEGER NOT NULL DEFAULT 0,
    is_underutilized INTEGER NOT NULL DEFAULT 0,
    moderation_actions_14d INTEGER NOT NULL DEFAULT 0,
    health_score INTEGER NOT NULL DEFAULT 100,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE INDEX IF NOT EXISTS idx_sam_reports_guild_score
    ON sam_reports (guild_id, health_score);

CREATE TABLE IF NOT EXISTS guild_settings (
    guild_id INTEGER PRIMARY KEY,
    welcome_graduation_threshold INTEGER,
    welcome_wagon_report_channel_id INTEGER,
    pronoun_regex TEXT,
    gsheet_spreadsheet_id TEXT,
    gsheet_worksheet_name TEXT,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

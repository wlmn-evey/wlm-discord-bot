-- =============================================================================
-- Migration 0014: Scheduled Announcements & Member Profiles / Birthdays
-- =============================================================================

CREATE TABLE IF NOT EXISTS scheduled_messages (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    channel_id BIGINT NOT NULL,
    content TEXT NOT NULL CHECK (char_length(content) >= 1 AND char_length(content) <= 2000),
    mention_mode TEXT NOT NULL DEFAULT 'none'
        CHECK (mention_mode IN ('none', 'users_roles', 'everyone')),
    scheduled_at TEXT NOT NULL,
    created_by BIGINT NOT NULL,
    posted_at TEXT,
    posted_message_id BIGINT,
    failed_at TEXT,
    failure_reason TEXT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso(),
    CHECK (NOT (posted_at IS NOT NULL AND failed_at IS NOT NULL))
);

CREATE INDEX IF NOT EXISTS idx_scheduled_messages_due
    ON scheduled_messages (guild_id, scheduled_at ASC, id ASC)
    WHERE posted_at IS NULL AND failed_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_scheduled_messages_guild_created
    ON scheduled_messages (guild_id, created_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS profile_birthday_settings (
    guild_id BIGINT PRIMARY KEY,
    scheduled_announcements_enabled BOOLEAN NOT NULL DEFAULT TRUE,
    birthday_announcements_enabled BOOLEAN NOT NULL DEFAULT FALSE,
    birthday_channel_id BIGINT,
    guild_timezone TEXT NOT NULL DEFAULT 'UTC',
    birthday_announce_hour BIGINT NOT NULL DEFAULT 9
        CHECK (birthday_announce_hour >= 0 AND birthday_announce_hour <= 23),
    birthday_message_template TEXT NOT NULL DEFAULT '🎂 Happy Birthday to {mentions}! Wishing you a wonderful day!',
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE TABLE IF NOT EXISTS member_profiles (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    display_name TEXT NOT NULL CHECK (char_length(display_name) >= 1 AND char_length(display_name) <= 100),
    pronouns TEXT CHECK (pronouns IS NULL OR char_length(pronouns) <= 50),
    bio TEXT CHECK (bio IS NULL OR char_length(bio) <= 500),
    location TEXT CHECK (location IS NULL OR char_length(location) <= 100),
    timezone TEXT CHECK (timezone IS NULL OR char_length(timezone) <= 50),
    birthday_month SMALLINT CHECK (birthday_month IS NULL OR (birthday_month >= 1 AND birthday_month <= 12)),
    birthday_day SMALLINT CHECK (birthday_day IS NULL OR (birthday_day >= 1 AND birthday_day <= 31)),
    avatar_url TEXT CHECK (avatar_url IS NULL OR char_length(avatar_url) <= 500),
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso(),
    UNIQUE (guild_id, user_id),
    CHECK ((birthday_month IS NULL) = (birthday_day IS NULL))
);

CREATE INDEX IF NOT EXISTS idx_member_profiles_guild_birthday
    ON member_profiles (guild_id, birthday_month, birthday_day)
    WHERE birthday_month IS NOT NULL AND birthday_day IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_member_profiles_guild_name
    ON member_profiles (guild_id, LOWER(display_name));

CREATE INDEX IF NOT EXISTS idx_member_profiles_user_id
    ON member_profiles (user_id);

CREATE TABLE IF NOT EXISTS birthday_announcement_log (
    guild_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    announced_date TEXT NOT NULL,
    announced_at TEXT NOT NULL DEFAULT utc_now_iso(),
    PRIMARY KEY (guild_id, user_id, announced_date)
);

CREATE INDEX IF NOT EXISTS idx_birthday_announcement_log_guild_date
    ON birthday_announcement_log (guild_id, announced_date);

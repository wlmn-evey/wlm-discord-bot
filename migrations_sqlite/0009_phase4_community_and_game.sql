-- Phase 4: Community onboarding, Welcome Wagon celebrations, XP exclusions, and level role rewards.

ALTER TABLE guild_settings ADD COLUMN welcome_celebration_channel_id INTEGER;
ALTER TABLE guild_settings ADD COLUMN xp_excluded_channel_ids TEXT;
ALTER TABLE guild_settings ADD COLUMN xp_excluded_category_ids TEXT;

CREATE TABLE IF NOT EXISTS level_role_rewards (
    guild_id INTEGER NOT NULL,
    level INTEGER NOT NULL,
    role_id INTEGER NOT NULL,
    bonus_coins INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    PRIMARY KEY (guild_id, level)
);

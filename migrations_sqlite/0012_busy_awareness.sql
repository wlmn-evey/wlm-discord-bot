-- Busy-Awareness Mode: adaptive channel pacing and level-up overflow behavior.
ALTER TABLE guild_settings ADD COLUMN busy_mode TEXT NOT NULL DEFAULT 'balanced';
ALTER TABLE guild_settings ADD COLUMN busy_exempt_channel_ids TEXT NOT NULL DEFAULT '[]';
ALTER TABLE guild_settings ADD COLUMN busy_exempt_category_ids TEXT NOT NULL DEFAULT '[]';
ALTER TABLE guild_settings ADD COLUMN level_up_overflow_only INTEGER NOT NULL DEFAULT 0;

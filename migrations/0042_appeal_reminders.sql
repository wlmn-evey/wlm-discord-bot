-- When the team was reminded that an appeal runs out soon, so that it happens once.
ALTER TABLE moderation_appeals ADD COLUMN IF NOT EXISTS reminded_at TEXT;

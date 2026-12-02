-- ============================================================
-- Migration 0005: Member OAuth Sessions & Public Q&A API Toggle
-- ============================================================

ALTER TABLE sessions
    ADD COLUMN IF NOT EXISTS is_guild_member BOOLEAN NOT NULL DEFAULT TRUE;

ALTER TABLE sessions
    ADD COLUMN IF NOT EXISTS session_scope TEXT NOT NULL DEFAULT 'staff'
        CHECK (session_scope IN ('staff', 'member'));

ALTER TABLE qa_settings
    ADD COLUMN IF NOT EXISTS public_web_enabled BOOLEAN NOT NULL DEFAULT TRUE;

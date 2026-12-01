-- =============================================================================
-- Community Q&A — Discord Forum Integration (Phase 2)
-- =============================================================================

ALTER TABLE qa_settings
    ADD COLUMN IF NOT EXISTS default_forum_channel_id BIGINT,
    ADD COLUMN IF NOT EXISTS forum_sync_enabled BOOLEAN NOT NULL DEFAULT TRUE,
    ADD COLUMN IF NOT EXISTS forum_auto_archive_on_close BOOLEAN NOT NULL DEFAULT TRUE;

ALTER TABLE qa_categories
    ADD COLUMN IF NOT EXISTS forum_channel_id BIGINT;

ALTER TABLE qa_questions
    ADD COLUMN IF NOT EXISTS forum_channel_id BIGINT,
    ADD COLUMN IF NOT EXISTS forum_thread_id BIGINT,
    ADD COLUMN IF NOT EXISTS forum_starter_message_id BIGINT;

ALTER TABLE qa_answers
    ADD COLUMN IF NOT EXISTS forum_message_id BIGINT;

CREATE INDEX IF NOT EXISTS idx_qa_questions_forum_thread
    ON qa_questions (guild_id, forum_thread_id)
    WHERE forum_thread_id IS NOT NULL;

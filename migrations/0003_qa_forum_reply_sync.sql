-- =============================================================================
-- Community Q&A — Record Direct Discord Forum Text Replies (Phase 2.1)
-- =============================================================================
-- Track where an answer originated ('modal' vs 'forum'), relax the 1-answer-per-user
-- constraint to apply only to modal submissions (so members can post multiple replies
-- in a Forum thread), and enforce unique forum_message_id per guild for idempotent
-- live capture, edit/delete sync, and thread backfill.

ALTER TABLE qa_answers
    ADD COLUMN IF NOT EXISTS source TEXT NOT NULL DEFAULT 'modal'
        CHECK (source IN ('modal', 'forum'));

ALTER TABLE qa_answers
    DROP CONSTRAINT IF EXISTS qa_answers_question_id_author_id_key;

CREATE UNIQUE INDEX IF NOT EXISTS idx_qa_answers_modal_unique_author
    ON qa_answers (question_id, author_id)
    WHERE source = 'modal';

CREATE UNIQUE INDEX IF NOT EXISTS idx_qa_answers_forum_message_id
    ON qa_answers (guild_id, forum_message_id)
    WHERE forum_message_id IS NOT NULL;

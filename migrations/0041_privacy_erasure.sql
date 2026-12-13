-- The raw confirmation exists only in the member's preview. Any new preview
-- replaces it, and session deletion cleans up the challenge automatically.
ALTER TABLE sessions
    ADD COLUMN erasure_preview_hash TEXT,
    ADD COLUMN erasure_preview_expires_at TIMESTAMPTZ;

-- Only Discord object references or internal card IDs. Never copy member content.
-- A new enqueue allocates a fresh ID, so a stale acknowledgement cannot swallow it.
CREATE TABLE privacy_discord_cleanup (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL CHECK (guild_id > 0),
    kind TEXT NOT NULL CHECK (kind IN
      ('ask_thread','qa_question','qa_answer','suggestion','moderator_message','thread_name')),
    source_table TEXT NOT NULL,
    source_id BIGINT NOT NULL CHECK (source_id > 0),
    target_id BIGINT NOT NULL CHECK (target_id > 0),
    channel_id BIGINT NOT NULL DEFAULT 0,
    attempts INTEGER NOT NULL DEFAULT 0,
    restore_archive BOOLEAN NOT NULL DEFAULT FALSE,
    next_attempt TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE(guild_id, kind, target_id, channel_id)
);
CREATE INDEX privacy_discord_cleanup_due ON privacy_discord_cleanup (next_attempt, id);

-- The same mapping drives both historical repair and new deletions. The view
-- stores no data. A native member reply is never edited by the bot. Only its
-- excerpt on a bot-owned starter card is refreshed if the reply was accepted.
CREATE VIEW privacy_discord_targets AS
    SELECT author_id, guild_id, 'ask_thread'::text AS kind, thread_id AS target_id, thread_id AS channel_id,
           'ask_mod_threads'::text AS source_table, id AS source_id
    FROM ask_mod_threads
    UNION ALL
    SELECT author_id, guild_id, 'moderator_message', starter_message_id, thread_id, 'ask_mod_threads', id FROM ask_mod_threads
    UNION ALL
    SELECT author_id, guild_id, 'moderator_message', staff_alert_message_id, staff_alert_channel_id, 'ask_mod_threads', id FROM ask_mod_threads
    UNION ALL
    SELECT erased.author_id, m.guild_id, 'moderator_message', m.discord_message_id, t.thread_id, 'ask_mod_threads', t.id
    FROM ask_mod_messages m JOIN ask_mod_threads t ON m.guild_id=t.guild_id AND m.inquiry_id=t.id
    CROSS JOIN LATERAL (VALUES (m.author_id), (t.author_id)) AS erased(author_id)
    WHERE m.via_dashboard AND m.deleted_at IS NULL
    UNION ALL
    SELECT t.author_id, r.guild_id, 'moderator_message', r.discord_message_id, t.thread_id, 'ask_mod_threads', t.id
    FROM ask_mod_reply_requests r JOIN ask_mod_threads t ON t.guild_id=r.guild_id AND t.id=r.inquiry_id
    WHERE r.discord_message_id IS NOT NULL
    UNION ALL
    SELECT author_id, guild_id, 'qa_question', id, forum_thread_id, 'qa_questions', id FROM qa_questions
    UNION ALL
    SELECT a.author_id, q.guild_id, 'qa_question', q.id, q.forum_thread_id, 'qa_questions', q.id
    FROM qa_questions q JOIN qa_answers a ON a.guild_id=q.guild_id AND a.id=q.accepted_answer_id
    UNION ALL
    SELECT a.author_id, a.guild_id, 'qa_answer', a.forum_message_id, q.forum_thread_id, 'qa_answers', a.id
    FROM qa_answers a JOIN qa_questions q ON a.guild_id=q.guild_id AND a.question_id=q.id
    WHERE a.source <> 'forum'
    UNION ALL
    SELECT author_id, guild_id, 'suggestion', board_message_id,
           CASE WHEN board_thread_id = board_message_id THEN board_thread_id ELSE board_channel_id END, 'suggestions', id
    FROM suggestions
    UNION ALL
    SELECT author_id, guild_id, 'thread_name', board_thread_id, board_thread_id, 'suggestions', id FROM suggestions
    UNION ALL
    SELECT author_id, guild_id, 'thread_name', forum_thread_id, forum_thread_id, 'qa_questions', id FROM qa_questions
    UNION ALL
    SELECT author_id, guild_id, 'moderator_message', mod_alert_message_id, mod_alert_channel_id, 'qa_questions', id FROM qa_questions
    UNION ALL
    SELECT author_id, guild_id, 'moderator_message', mod_alert_message_id, mod_alert_channel_id, 'qa_answers', id FROM qa_answers
    UNION ALL
    SELECT author_id, guild_id, 'moderator_message', mod_alert_message_id, mod_alert_channel_id, 'suggestions', id FROM suggestions;

INSERT INTO privacy_discord_cleanup (guild_id, kind, target_id, channel_id, source_table, source_id)
SELECT DISTINCT guild_id, kind, target_id, channel_id, source_table, source_id FROM privacy_discord_targets
WHERE author_id = 0 AND guild_id > 0 AND channel_id > 0 AND target_id > 0
ON CONFLICT DO NOTHING;

-- A Discord send can be in flight when erasure runs. Whichever commits last
-- (the redaction or the new delivery coordinates) must see both pieces. Use
-- the same mapping for these late arrivals as for the initial erasure.
CREATE FUNCTION enqueue_late_privacy_cleanup() RETURNS TRIGGER AS $$
DECLARE
    origin TEXT := TG_TABLE_NAME;
    object_id BIGINT;
BEGIN
    IF TG_TABLE_NAME = 'ask_mod_reply_requests' THEN
        origin := 'ask_mod_threads';
        object_id := NEW.inquiry_id;
        -- Share the parent lock with erasure even when the receipt arrives
        -- before the transcript. Avoid rescanning ordinary live transcripts.
        PERFORM 1 FROM ask_mod_threads WHERE id = object_id AND guild_id = NEW.guild_id
            AND author_id > 0 FOR SHARE;
        IF FOUND THEN
            RETURN NULL;
        END IF;
    ELSE
        object_id := NEW.id;
    END IF;
    INSERT INTO privacy_discord_cleanup (guild_id, kind, target_id, channel_id, source_table, source_id)
    SELECT DISTINCT guild_id, kind, target_id, channel_id, source_table, source_id
    FROM privacy_discord_targets
    WHERE source_table = origin AND source_id = object_id AND guild_id = NEW.guild_id
      AND author_id = 0 AND guild_id > 0 AND channel_id > 0 AND target_id > 0
    ON CONFLICT (guild_id, kind, target_id, channel_id) DO UPDATE
    SET id = EXCLUDED.id, next_attempt = NOW(), attempts = 0;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER privacy_ask_delivery
AFTER UPDATE OF author_id, starter_message_id, staff_alert_message_id ON ask_mod_threads
FOR EACH ROW WHEN (NEW.author_id = 0) EXECUTE FUNCTION enqueue_late_privacy_cleanup();
CREATE TRIGGER privacy_reply_delivery
AFTER UPDATE OF discord_message_id ON ask_mod_reply_requests
FOR EACH ROW WHEN (NEW.discord_message_id IS NOT NULL) EXECUTE FUNCTION enqueue_late_privacy_cleanup();
CREATE TRIGGER privacy_question_delivery
AFTER UPDATE OF author_id, forum_thread_id, forum_starter_message_id, mod_alert_message_id ON qa_questions
FOR EACH ROW WHEN (NEW.author_id = 0 OR NEW.accepted_answer_id IS NOT NULL)
EXECUTE FUNCTION enqueue_late_privacy_cleanup();
CREATE TRIGGER privacy_answer_delivery
AFTER UPDATE OF author_id, forum_message_id, mod_alert_message_id ON qa_answers
FOR EACH ROW WHEN (NEW.author_id = 0) EXECUTE FUNCTION enqueue_late_privacy_cleanup();
CREATE TRIGGER privacy_suggestion_delivery
AFTER UPDATE OF author_id, board_message_id, board_thread_id, mod_alert_message_id ON suggestions
FOR EACH ROW WHEN (NEW.author_id = 0) EXECUTE FUNCTION enqueue_late_privacy_cleanup();

-- Redactions made before Q&A reconciliation enforced them must survive a replay.
INSERT INTO qa_deleted_forum_messages (guild_id, forum_message_id)
SELECT guild_id, forum_message_id FROM qa_answers
WHERE author_id = 0 AND source = 'forum' AND forum_message_id IS NOT NULL
ON CONFLICT (guild_id, forum_message_id) DO NOTHING;

UPDATE qa_answers
SET body = '[redacted]', show_author_name = FALSE, updated_at = utc_now_iso()
WHERE author_id = 0 AND source = 'forum'
  AND (body <> '[redacted]' OR show_author_name);

-- Keep the transcript position and deletion marker, not the removed content.
UPDATE ask_mod_messages
SET content = '[redacted]', attachments_json = '[]',
    author_id = 0, author_name = '[deleted]'
WHERE (author_id = 0 OR deleted_at IS NOT NULL)
  AND (content <> '[redacted]' OR attachments_json <> '[]'
       OR author_id <> 0 OR author_name <> '[deleted]');

-- Short-lived send receipts. The key includes a random per-draft token.
-- No moderator name, ID, message body or attachment is stored here.
CREATE TABLE ask_mod_reply_requests (
    guild_id BIGINT NOT NULL,
    inquiry_id BIGINT NOT NULL REFERENCES ask_mod_threads(id) ON DELETE CASCADE,
    request_key BYTEA NOT NULL,
    discord_message_id BIGINT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (guild_id, inquiry_id, request_key)
);
CREATE INDEX idx_ask_mod_reply_requests_age
    ON ask_mod_reply_requests (guild_id, created_at);

-- =============================================================================
-- Migration 0011: Security, Privacy, Sessions & Donations Hardening
-- =============================================================================

-- 1. Fix utc_now_iso() volatility: clock_timestamp() is VOLATILE, not STABLE.
CREATE OR REPLACE FUNCTION utc_now_iso() RETURNS TEXT LANGUAGE SQL VOLATILE AS $$
    SELECT to_char(timezone('UTC', clock_timestamp()), 'YYYY-MM-DD"T"HH24:MI:SS"Z"')
$$;

-- 2. CRITICAL C1: Exclude anonymized sentinel author_id = 0 from the modal answer
--    uniqueness index so GDPR erasure of two members who answered the same Q&A
--    question never fails with 23505.
DROP INDEX IF EXISTS idx_qa_answers_modal_unique_author;
CREATE UNIQUE INDEX IF NOT EXISTS idx_qa_answers_modal_unique_author
    ON qa_answers (question_id, author_id)
    WHERE source = 'modal' AND author_id <> 0;

-- 3. Scope active DSR uniqueness index by guild_id so multi-guild requests stay isolated.
DROP INDEX IF EXISTS idx_dsr_pending_unique;
CREATE UNIQUE INDEX IF NOT EXISTS idx_dsr_pending_unique
    ON data_subject_requests (guild_id, discord_user_id, request_type)
    WHERE status IN ('pending', 'in_progress');

-- 4. Add FK constraint on qa_questions.accepted_answer_id (ON DELETE SET NULL)
--    after clearing any dangling references.
UPDATE qa_questions q
SET accepted_answer_id = NULL
WHERE accepted_answer_id IS NOT NULL
  AND NOT EXISTS (
      SELECT 1 FROM qa_answers a WHERE a.id = q.accepted_answer_id
  );

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conname = 'fk_qa_questions_accepted_answer'
    ) THEN
        ALTER TABLE qa_questions
            ADD CONSTRAINT fk_qa_questions_accepted_answer
            FOREIGN KEY (accepted_answer_id)
            REFERENCES qa_answers(id)
            ON DELETE SET NULL;
    END IF;
END $$;

-- 5. Allow 'processing' state on donation_webhook_events so failed webhook deliveries
--    can be safely reclaimed on retry without idempotency poisoning.
DO $$
DECLARE
    c_name TEXT;
BEGIN
    FOR c_name IN
        SELECT conname
        FROM pg_constraint
        WHERE conrelid = 'donation_webhook_events'::regclass
          AND contype = 'c'
          AND pg_get_constraintdef(oid) LIKE '%status%'
    LOOP
        EXECUTE format('ALTER TABLE donation_webhook_events DROP CONSTRAINT %I', c_name);
    END LOOP;

    ALTER TABLE donation_webhook_events
        ADD CONSTRAINT donation_webhook_events_status_check
        CHECK (status IN ('processing', 'processed', 'duplicate', 'ignored', 'invalid_signature', 'failed'));
END $$;

-- 6. Invalidate pre-upgrade unhashed bearer tokens once upon migrating to SHA-256 hashed sessions.id.
DELETE FROM sessions;

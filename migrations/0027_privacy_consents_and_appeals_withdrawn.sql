-- Migration 0027: Extend `processing_restrictions` for `profile_data`/`census_data` (PRIV-03 / Decision 5A)
-- and `moderation_appeals.status` for `withdrawn` on GDPR erasure (CHAOS-01).

-- 1. Extend processing_restrictions CHECK constraint to allow 'profile_data' and 'census_data'
DO $$
DECLARE
    v_conname TEXT;
BEGIN
    FOR v_conname IN
        SELECT c.conname
        FROM pg_constraint c
        WHERE c.conrelid = 'processing_restrictions'::regclass
          AND c.contype = 'c'
          AND pg_get_constraintdef(c.oid) LIKE '%restriction_type%'
    LOOP
        EXECUTE format('ALTER TABLE processing_restrictions DROP CONSTRAINT %I', v_conname);
    END LOOP;

    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conrelid = 'processing_restrictions'::regclass
          AND conname = 'processing_restrictions_restriction_type_check'
    ) THEN
        ALTER TABLE processing_restrictions
            ADD CONSTRAINT processing_restrictions_restriction_type_check
            CHECK (restriction_type IN (
                'xp_tracking',
                'game_participation',
                'qa_participation',
                'birthday_announcements',
                'checkin_dms',
                'profile_data',
                'census_data',
                'profile_analytics'
            ));
    END IF;
END $$;

-- 2. Extend moderation_appeals CHECK constraint to allow 'withdrawn'
DO $$
DECLARE
    v_conname TEXT;
BEGIN
    FOR v_conname IN
        SELECT c.conname
        FROM pg_constraint c
        WHERE c.conrelid = 'moderation_appeals'::regclass
          AND c.contype = 'c'
          AND pg_get_constraintdef(c.oid) LIKE '%status%'
    LOOP
        EXECUTE format('ALTER TABLE moderation_appeals DROP CONSTRAINT %I', v_conname);
    END LOOP;

    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conrelid = 'moderation_appeals'::regclass
          AND conname = 'moderation_appeals_status_check'
    ) THEN
        ALTER TABLE moderation_appeals
            ADD CONSTRAINT moderation_appeals_status_check
            CHECK (status IN (
                'pending',
                'upheld',
                'reduced',
                'overturned',
                'withdrawn'
            ));
    END IF;
END $$;

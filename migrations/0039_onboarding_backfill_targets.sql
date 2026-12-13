-- Older jobs kept their member list only in process memory. No role grant
-- can be inferred safely from the count after a restart.
UPDATE onboarding_backfill_jobs
SET status = 'failed', finished_at = utc_now_iso(),
    last_error = 'Interrupted before durable member tracking. Review existing Discord grants and approvals before starting a new backfill.'
WHERE status = 'running';

-- Ephemeral. Remove each target in the transaction that updates the approval
-- and counters. Cancelling removes undispatched targets, erasure drops all.
CREATE TABLE onboarding_backfill_targets (
    job_id TEXT NOT NULL REFERENCES onboarding_backfill_jobs(id) ON DELETE CASCADE,
    guild_id BIGINT NOT NULL CHECK (guild_id > 0),
    user_id BIGINT NOT NULL CHECK (user_id > 0),
    exclude_unapproved BOOLEAN NOT NULL,
    unapproved_role_id BIGINT,
    claim_token TEXT,
    lease_until TIMESTAMPTZ,
    attempts INTEGER NOT NULL DEFAULT 0,
    role_confirmed BOOLEAN NOT NULL DEFAULT FALSE,
    PRIMARY KEY (job_id, user_id)
);
CREATE INDEX onboarding_backfill_targets_member ON onboarding_backfill_targets(user_id, guild_id);

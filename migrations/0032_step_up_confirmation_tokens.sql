-- Generalized Step-Up Re-Confirmation tokens for high-impact destructive admin mutations.
-- Plaintext confirmation tokens are NEVER stored in PostgreSQL; only their lowercase hex
-- SHA-256 digest is persisted so database snapshots or read access cannot replay live challenges.

CREATE TABLE IF NOT EXISTS step_up_confirmation_tokens (
    token_hash TEXT PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    actor_user_id BIGINT NOT NULL,
    action_type TEXT NOT NULL,
    target_id TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    used_at TEXT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_step_up_tokens_guild_expires
    ON step_up_confirmation_tokens (guild_id, expires_at DESC);

CREATE INDEX IF NOT EXISTS idx_step_up_tokens_actor
    ON step_up_confirmation_tokens (actor_user_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_step_up_tokens_target_active
    ON step_up_confirmation_tokens (guild_id, action_type, target_id)
    WHERE used_at IS NULL;

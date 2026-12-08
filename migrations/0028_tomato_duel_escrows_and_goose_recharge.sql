-- =============================================================================
-- Migration 0028: Tomato Duel Escrows (CHAOS-08 / GAME-09) &
--                 Goose Lively Chat Recharge Window (GAME-01)
-- =============================================================================

-- 1. Track a fixed 15-minute recharge window per (guild_id, user_id) in
--    goose_activity so continuous lively chat does not slide last_active_at
--    indefinitely and starve Lively Chat Recharges.
ALTER TABLE goose_activity
    ADD COLUMN IF NOT EXISTS recharge_window_started_at TIMESTAMPTZ;

UPDATE goose_activity
SET recharge_window_started_at = last_active_at::timestamptz
WHERE recharge_window_started_at IS NULL
  AND last_active_at IS NOT NULL
  AND last_active_at <> '';

-- 2. Persist escrowed Tomato Duel wagers in PostgreSQL so crashes / hard
--    restarts can refund stale 'active' escrows on startup and mid-duel GDPR
--    erasure does not resurrect erased tomato_stats rows.
CREATE TABLE IF NOT EXISTS tomato_duel_escrows (
    id            BIGSERIAL PRIMARY KEY,
    scope_key     TEXT NOT NULL,
    guild_id      BIGINT NOT NULL,
    challenger_id BIGINT NOT NULL,
    opponent_id   BIGINT NOT NULL,
    wager_coins   BIGINT NOT NULL CHECK (wager_coins > 0),
    status        TEXT NOT NULL DEFAULT 'active'
                  CHECK (status IN ('active', 'settled', 'refunded')),
    created_at    TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_tomato_duel_escrows_scope_status
    ON tomato_duel_escrows (scope_key, status);

CREATE INDEX IF NOT EXISTS idx_tomato_duel_escrows_active_created
    ON tomato_duel_escrows (created_at)
    WHERE status = 'active';

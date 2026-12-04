-- =============================================================================
-- Migration 0020: Public Web Leaderboards (Per-Guild Opt-In Settings)
-- =============================================================================

CREATE TABLE IF NOT EXISTS public_leaderboard_settings (
    guild_id BIGINT PRIMARY KEY,
    enabled BOOLEAN NOT NULL DEFAULT FALSE,
    show_xp BOOLEAN NOT NULL DEFAULT TRUE,
    show_tomato BOOLEAN NOT NULL DEFAULT TRUE,
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

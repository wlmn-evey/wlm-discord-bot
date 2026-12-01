-- Migration 0007: Non-destructive channel lock snapshots for /lock and /unlock
-- Stores exact pre-lock role permission overwrites per channel so /unlock restores
-- original allow/deny bits cleanly and never strips read-only permissions from
-- channels like #rules or #announcements that were not locked via /lock.

CREATE TABLE IF NOT EXISTS channel_locks (
    guild_id INTEGER NOT NULL,
    channel_id INTEGER NOT NULL,
    role_id INTEGER NOT NULL,
    had_overwrite INTEGER NOT NULL DEFAULT 0,
    prev_allow INTEGER NOT NULL DEFAULT 0,
    prev_deny INTEGER NOT NULL DEFAULT 0,
    locked_by INTEGER NOT NULL,
    locked_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    PRIMARY KEY (channel_id, role_id)
);

CREATE INDEX IF NOT EXISTS idx_channel_locks_guild_channel
    ON channel_locks (guild_id, channel_id);

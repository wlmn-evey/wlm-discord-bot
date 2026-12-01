-- Migration 0005: Native SQLite SAM Appraisal History
-- Replaces external Google Sheets sync with native DB-backed server & per-channel
-- health snapshots and automatic retention pruning.

CREATE TABLE IF NOT EXISTS sam_appraisal_runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    guild_id INTEGER NOT NULL,
    channel_count INTEGER NOT NULL,
    avg_score REAL NOT NULL,
    underutilized_count INTEGER NOT NULL,
    triggered_by TEXT NOT NULL DEFAULT 'scheduled',
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE INDEX IF NOT EXISTS idx_sam_runs_guild_time
    ON sam_appraisal_runs (guild_id, created_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS sam_report_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id INTEGER NOT NULL REFERENCES sam_appraisal_runs(id) ON DELETE CASCADE,
    guild_id INTEGER NOT NULL,
    channel_id INTEGER NOT NULL,
    channel_name TEXT NOT NULL,
    category_name TEXT NOT NULL,
    health_score INTEGER NOT NULL,
    message_count_14d INTEGER NOT NULL,
    moderation_actions_14d INTEGER NOT NULL,
    is_underutilized INTEGER NOT NULL DEFAULT 0,
    recorded_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

CREATE INDEX IF NOT EXISTS idx_sam_history_guild_channel_time
    ON sam_report_history (guild_id, channel_id, recorded_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_sam_history_run
    ON sam_report_history (run_id);

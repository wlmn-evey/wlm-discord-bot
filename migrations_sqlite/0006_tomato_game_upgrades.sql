-- Migration 0006: Tomato Game Streaks, Golden Pity, Reflex Catches, Duels & Opt-Out
ALTER TABLE tomato_stats ADD COLUMN daily_streak INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tomato_stats ADD COLUMN best_daily_streak INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tomato_stats ADD COLUMN lootbox_pity INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tomato_stats ADD COLUMN current_hit_streak INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tomato_stats ADD COLUMN best_hit_streak INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tomato_stats ADD COLUMN current_dodge_streak INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tomato_stats ADD COLUMN best_dodge_streak INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tomato_stats ADD COLUMN perfect_catches INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tomato_stats ADD COLUMN fastest_dodge_ms INTEGER;
ALTER TABLE tomato_stats ADD COLUMN duels_won INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tomato_stats ADD COLUMN duels_lost INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tomato_stats ADD COLUMN opted_out INTEGER NOT NULL DEFAULT 0;

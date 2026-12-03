-- =============================================================================
-- Migration 0013: Community, Levels, Q&A & Games Hardening
-- =============================================================================

-- 1. Track claimed level-milestone bonus coin rewards so admin XP adjustments
--    or resets cannot be used to farm bonus_coins repeatedly.
CREATE TABLE IF NOT EXISTS level_coin_rewards_claimed (
    guild_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    level BIGINT NOT NULL,
    coins_awarded BIGINT NOT NULL DEFAULT 0,
    claimed_at TEXT NOT NULL DEFAULT utc_now_iso(),
    PRIMARY KEY (guild_id, user_id, level)
);

-- 2. Enforce non-negative tomato_stats.coins and index active splatted expiries.
UPDATE tomato_stats
SET coins = 0
WHERE coins < 0;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM pg_constraint
        WHERE conname = 'chk_tomato_stats_coins_non_negative'
          AND conrelid = 'tomato_stats'::regclass
    ) THEN
        ALTER TABLE tomato_stats
            ADD CONSTRAINT chk_tomato_stats_coins_non_negative CHECK (coins >= 0);
    END IF;
END $$;

CREATE INDEX IF NOT EXISTS idx_tomato_stats_splatted_until
    ON tomato_stats (splatted_until)
    WHERE splatted_until IS NOT NULL;

-- 3. Deduplicate Goose new_member_bonus actions per (rampage_id, actor_id) and
--    enforce at most one bonus per joining member per rampage.
DELETE FROM goose_actions a
USING goose_actions b
WHERE a.action_type = 'new_member_bonus'
  AND b.action_type = 'new_member_bonus'
  AND a.rampage_id = b.rampage_id
  AND a.actor_id IS NOT NULL
  AND a.actor_id = b.actor_id
  AND a.id > b.id;

CREATE UNIQUE INDEX IF NOT EXISTS uq_goose_actions_new_member_bonus_per_rampage_actor
    ON goose_actions (rampage_id, actor_id)
    WHERE action_type = 'new_member_bonus' AND actor_id IS NOT NULL;

-- 4. Tombstone deleted Q&A Forum reply message IDs so startup/resume/manual
--    reconciliation never resurrects replies deleted by staff or authors.
CREATE TABLE IF NOT EXISTS qa_deleted_forum_messages (
    guild_id BIGINT NOT NULL,
    forum_message_id BIGINT NOT NULL,
    deleted_at TEXT NOT NULL DEFAULT utc_now_iso(),
    PRIMARY KEY (guild_id, forum_message_id)
);

-- Migration 0025: Staff Automod Rule & Promotion Proposals Queue (Decision 6B)
-- Allows Moderators and Welcome Wagon staff to propose new automod rules or tier
-- promotions (`shadow -> soft/enforce`, `soft -> enforce`) into an Admin review queue.

CREATE TABLE IF NOT EXISTS automod_rule_proposals (
    id                BIGSERIAL PRIMARY KEY,
    guild_id          BIGINT NOT NULL,
    proposal_kind     TEXT NOT NULL
                      CHECK (proposal_kind IN ('create_rule', 'promote_rule')),
    target_rule_id    BIGINT REFERENCES automod_rules(id) ON DELETE SET NULL,
    proposed_tier     TEXT NOT NULL
                      CHECK (proposed_tier IN ('shadow', 'soft', 'enforce')),
    rule_payload_json JSONB,
    rationale         TEXT NOT NULL,
    status            TEXT NOT NULL DEFAULT 'pending'
                      CHECK (status IN ('pending', 'approved', 'rejected', 'withdrawn')),
    proposed_by       BIGINT NOT NULL,
    proposed_by_name  TEXT NOT NULL,
    proposed_by_role  TEXT NOT NULL,
    reviewed_by       BIGINT,
    reviewed_by_name  TEXT,
    review_note       TEXT,
    enacted_rule_id   BIGINT REFERENCES automod_rules(id) ON DELETE SET NULL,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    reviewed_at       TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_automod_rule_proposals_guild_status_created
    ON automod_rule_proposals (guild_id, status, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_automod_rule_proposals_guild_created
    ON automod_rule_proposals (guild_id, created_at DESC);

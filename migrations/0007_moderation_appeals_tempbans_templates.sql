-- Migration 0007: Moderation Appeals, Temp Bans, Case Voiding, Case Comments & Reason Templates

ALTER TABLE moderation_logs
    ADD COLUMN IF NOT EXISTS voided_at TEXT,
    ADD COLUMN IF NOT EXISTS voided_by BIGINT,
    ADD COLUMN IF NOT EXISTS void_reason TEXT,
    ADD COLUMN IF NOT EXISTS track TEXT NOT NULL DEFAULT 'conduct'
        CHECK (track IN ('content', 'conduct')),
    ADD COLUMN IF NOT EXISTS severity_weight BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS duration_minutes BIGINT;

CREATE INDEX IF NOT EXISTS idx_moderation_logs_target_track
    ON moderation_logs (guild_id, target_user_id, track, created_at DESC)
    WHERE voided_at IS NULL;

-- Internal staff comment thread attached to an individual moderation case
CREATE TABLE IF NOT EXISTS moderation_case_comments (
    id         BIGSERIAL PRIMARY KEY,
    guild_id   BIGINT NOT NULL,
    case_id    BIGINT NOT NULL REFERENCES moderation_logs(id) ON DELETE CASCADE,
    author_id  BIGINT NOT NULL,
    content    TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_moderation_case_comments_case
    ON moderation_case_comments (guild_id, case_id, id ASC);

-- Member moderation appeals (1 per moderation case, 72h review window, COI lock)
CREATE TABLE IF NOT EXISTS moderation_appeals (
    id                    BIGSERIAL PRIMARY KEY,
    guild_id              BIGINT NOT NULL,
    case_id               BIGINT NOT NULL UNIQUE REFERENCES moderation_logs(id) ON DELETE CASCADE,
    appellant_id          BIGINT NOT NULL,
    original_moderator_id BIGINT NOT NULL,
    action                TEXT NOT NULL,
    reason                TEXT NOT NULL,
    status                TEXT NOT NULL DEFAULT 'pending'
                          CHECK (status IN ('pending', 'upheld', 'reduced', 'overturned')),
    reviewer_id           BIGINT,
    reviewer_reason       TEXT,
    timeout_at            TEXT NOT NULL,
    resolved_at           TEXT,
    created_at            TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at            TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_moderation_appeals_guild_status
    ON moderation_appeals (guild_id, status, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_moderation_appeals_appellant
    ON moderation_appeals (guild_id, appellant_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_moderation_appeals_pending_timeout
    ON moderation_appeals (timeout_at ASC)
    WHERE status = 'pending';

-- Temporary bans with scheduled auto-unban expiry
CREATE TABLE IF NOT EXISTS temp_bans (
    id            BIGSERIAL PRIMARY KEY,
    guild_id      BIGINT NOT NULL,
    user_id       BIGINT NOT NULL,
    case_id       BIGINT REFERENCES moderation_logs(id) ON DELETE SET NULL,
    moderator_id  BIGINT NOT NULL,
    reason        TEXT NOT NULL,
    expires_at    TEXT NOT NULL,
    lifted_at     TEXT,
    lifted_reason TEXT,
    created_at    TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_temp_bans_active_user
    ON temp_bans (guild_id, user_id)
    WHERE lifted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_temp_bans_due
    ON temp_bans (expires_at ASC)
    WHERE lifted_at IS NULL;

-- Guild-managed canned moderation reason templates
CREATE TABLE IF NOT EXISTS moderation_templates (
    id                       BIGSERIAL PRIMARY KEY,
    guild_id                 BIGINT NOT NULL,
    name                     TEXT NOT NULL,
    action                   TEXT NOT NULL
                             CHECK (action IN ('warn_yellow', 'warn_red', 'timeout', 'kick', 'ban', 'tempban')),
    track                    TEXT NOT NULL DEFAULT 'conduct'
                             CHECK (track IN ('content', 'conduct')),
    reason                   TEXT NOT NULL,
    default_duration_minutes BIGINT,
    created_by               BIGINT NOT NULL,
    created_at               TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at               TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_moderation_templates_guild_name
    ON moderation_templates (guild_id, LOWER(name));

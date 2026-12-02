-- ============================================================
-- Migration 0006: GDPR & Member Privacy Suite
-- ============================================================

CREATE TABLE IF NOT EXISTS processing_restrictions (
    id BIGSERIAL PRIMARY KEY,
    user_id BIGINT NOT NULL,
    restriction_type TEXT NOT NULL CHECK (
        restriction_type IN (
            'xp_tracking',
            'game_participation',
            'qa_participation',
            'birthday_announcements',
            'profile_analytics'
        )
    ),
    reason TEXT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    lifted_at TEXT,
    lifted_by BIGINT
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_processing_restrictions_active_unique
    ON processing_restrictions (user_id, restriction_type)
    WHERE lifted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_processing_restrictions_user_active
    ON processing_restrictions (user_id)
    WHERE lifted_at IS NULL;

CREATE TABLE IF NOT EXISTS privacy_consents (
    id BIGSERIAL PRIMARY KEY,
    user_id BIGINT NOT NULL,
    consent_type TEXT NOT NULL CHECK (
        consent_type IN (
            'data_processing',
            'xp_tracking',
            'game_participation',
            'qa_participation',
            'profile_data',
            'census_data'
        )
    ),
    source TEXT NOT NULL DEFAULT 'bot_command' CHECK (
        source IN ('onboarding', 'bot_command', 'web_dashboard', 'api', 'admin')
    ),
    granted_at TEXT NOT NULL DEFAULT utc_now_iso(),
    revoked_at TEXT
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_privacy_consents_active_unique
    ON privacy_consents (user_id, consent_type)
    WHERE revoked_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_privacy_consents_user_active
    ON privacy_consents (user_id)
    WHERE revoked_at IS NULL;

CREATE TABLE IF NOT EXISTS data_subject_requests (
    id BIGSERIAL PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    discord_user_id BIGINT NOT NULL,
    discord_username TEXT,
    request_type TEXT NOT NULL CHECK (
        request_type IN (
            'access',
            'erasure',
            'rectification',
            'portability',
            'restriction',
            'objection'
        )
    ),
    status TEXT NOT NULL DEFAULT 'pending' CHECK (
        status IN ('pending', 'in_progress', 'completed', 'rejected')
    ),
    identity_verified BOOLEAN NOT NULL DEFAULT FALSE,
    identity_verified_by BIGINT,
    identity_verified_at TEXT,
    requester_notes TEXT NOT NULL DEFAULT '',
    admin_notes TEXT NOT NULL DEFAULT '',
    completed_by BIGINT,
    completed_at TEXT,
    created_at TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_dsr_pending_unique
    ON data_subject_requests (discord_user_id, request_type)
    WHERE status IN ('pending', 'in_progress');

CREATE INDEX IF NOT EXISTS idx_dsr_guild_status_created
    ON data_subject_requests (guild_id, status, created_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS dsr_compliance_archive (
    id BIGSERIAL PRIMARY KEY,
    original_dsr_id BIGINT NOT NULL UNIQUE,
    user_id_hash TEXT NOT NULL,
    request_type TEXT NOT NULL,
    final_status TEXT NOT NULL,
    identity_verified BOOLEAN NOT NULL,
    requested_at TEXT NOT NULL,
    completed_at TEXT,
    archived_at TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_dsr_archive_archived_at
    ON dsr_compliance_archive (archived_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS privacy_settings (
    guild_id BIGINT PRIMARY KEY,
    public_dsr_url TEXT,
    retention_days BIGINT NOT NULL DEFAULT 90 CHECK (retention_days >= 30 AND retention_days <= 3650),
    dsr_archive_days BIGINT NOT NULL DEFAULT 365 CHECK (dsr_archive_days >= 365 AND dsr_archive_days <= 3650),
    updated_at TEXT NOT NULL DEFAULT utc_now_iso()
);

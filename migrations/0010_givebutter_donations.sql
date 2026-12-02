-- Migration 0010: Givebutter Donor Integration (/donate, Supporter Role Linking, Webhooks & Reconciliation)
-- Privacy-first: plaintext donor emails are NEVER persisted in any table; only HMAC-SHA256 hashes and masked forms.

CREATE TABLE IF NOT EXISTS donation_settings (
    guild_id                   BIGINT PRIMARY KEY,
    donation_url               TEXT NOT NULL DEFAULT 'https://givebutter.com/wlmn',
    supporter_role_id          BIGINT,
    alert_channel_id           BIGINT,
    self_service_claim_enabled BOOLEAN NOT NULL DEFAULT TRUE,
    auto_revoke_on_refund      BOOLEAN NOT NULL DEFAULT TRUE,
    send_confirmation_dm       BOOLEAN NOT NULL DEFAULT TRUE,
    code_ttl_minutes           BIGINT NOT NULL DEFAULT 15
                               CHECK (code_ttl_minutes >= 5 AND code_ttl_minutes <= 60),
    max_verify_attempts        BIGINT NOT NULL DEFAULT 5
                               CHECK (max_verify_attempts >= 1 AND max_verify_attempts <= 10),
    updated_at                 TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE TABLE IF NOT EXISTS donation_records (
    id                      BIGSERIAL PRIMARY KEY,
    guild_id                BIGINT NOT NULL,
    provider                TEXT NOT NULL DEFAULT 'givebutter',
    external_transaction_id TEXT NOT NULL,
    donor_email_hash        TEXT
                            CHECK (donor_email_hash IS NULL OR donor_email_hash ~ '^[0-9a-f]{64}$'),
    masked_email            TEXT,
    amount_cents            BIGINT NOT NULL CHECK (amount_cents >= 0),
    refunded_cents          BIGINT NOT NULL DEFAULT 0 CHECK (refunded_cents >= 0),
    currency                TEXT NOT NULL DEFAULT 'USD',
    status                  TEXT NOT NULL DEFAULT 'succeeded'
                            CHECK (status IN ('succeeded', 'refunded', 'partially_refunded', 'failed', 'pending')),
    is_recurring            BOOLEAN NOT NULL DEFAULT FALSE,
    campaign_code           TEXT,
    donated_at              TEXT NOT NULL,
    refunded_at             TEXT,
    source                  TEXT NOT NULL DEFAULT 'webhook'
                            CHECK (source IN ('webhook', 'reconciliation', 'manual')),
    created_at              TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at              TEXT NOT NULL DEFAULT utc_now_iso(),
    CONSTRAINT uq_donation_records_provider_tx UNIQUE (guild_id, provider, external_transaction_id)
);

CREATE INDEX IF NOT EXISTS idx_donation_records_guild_email
    ON donation_records (guild_id, donor_email_hash)
    WHERE donor_email_hash IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_donation_records_guild_donated
    ON donation_records (guild_id, donated_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS donor_member_links (
    id                  BIGSERIAL PRIMARY KEY,
    guild_id            BIGINT NOT NULL,
    member_id           BIGINT NOT NULL,
    donor_email_hash    TEXT NOT NULL CHECK (donor_email_hash ~ '^[0-9a-f]{64}$'),
    masked_email        TEXT NOT NULL,
    status              TEXT NOT NULL DEFAULT 'pending'
                        CHECK (status IN ('pending', 'verified', 'expired', 'revoked')),
    verification_method TEXT NOT NULL DEFAULT 'admin'
                        CHECK (verification_method IN ('admin', 'self_service_email')),
    linked_by           BIGINT,
    verified_by         BIGINT,
    revoked_by          BIGINT,
    revocation_reason   TEXT,
    linked_at           TEXT NOT NULL DEFAULT utc_now_iso(),
    verified_at         TEXT,
    revoked_at          TEXT,
    role_synced_at      TEXT,
    updated_at          TEXT NOT NULL DEFAULT utc_now_iso(),
    CONSTRAINT uq_donor_member_links_pair UNIQUE (guild_id, donor_email_hash, member_id)
);

-- Prevent two different Discord accounts from simultaneously holding a verified link for the same donor email.
CREATE UNIQUE INDEX IF NOT EXISTS uq_donor_member_links_verified_email
    ON donor_member_links (guild_id, donor_email_hash)
    WHERE status = 'verified';

CREATE INDEX IF NOT EXISTS idx_donor_member_links_guild_status
    ON donor_member_links (guild_id, status, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_donor_member_links_guild_member
    ON donor_member_links (guild_id, member_id, status);

CREATE TABLE IF NOT EXISTS donation_claim_challenges (
    id              BIGSERIAL PRIMARY KEY,
    guild_id        BIGINT NOT NULL,
    member_id       BIGINT NOT NULL,
    email_hash      TEXT NOT NULL CHECK (email_hash ~ '^[0-9a-f]{64}$'),
    masked_email    TEXT NOT NULL,
    source_hash     TEXT NOT NULL CHECK (source_hash ~ '^[0-9a-f]{64}$'),
    code_hash       TEXT NOT NULL CHECK (code_hash ~ '^[0-9a-f]{64}$'),
    max_attempts    BIGINT NOT NULL CHECK (max_attempts > 0),
    attempts_used   BIGINT NOT NULL DEFAULT 0 CHECK (attempts_used >= 0 AND attempts_used <= max_attempts),
    expires_at      TEXT NOT NULL,
    consumed_at     TEXT,
    last_attempt_at TEXT,
    created_at      TEXT NOT NULL DEFAULT utc_now_iso(),
    updated_at      TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_donation_claim_challenges_lookup
    ON donation_claim_challenges (guild_id, member_id, email_hash, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_donation_claim_challenges_cleanup
    ON donation_claim_challenges (created_at);

CREATE TABLE IF NOT EXISTS donation_webhook_events (
    id                      BIGSERIAL PRIMARY KEY,
    guild_id                BIGINT NOT NULL,
    provider                TEXT NOT NULL DEFAULT 'givebutter',
    idempotency_key         TEXT NOT NULL UNIQUE,
    event_type              TEXT NOT NULL,
    external_transaction_id TEXT,
    status                  TEXT NOT NULL
                            CHECK (status IN ('processed', 'duplicate', 'ignored', 'invalid_signature', 'failed')),
    detail_json             TEXT NOT NULL DEFAULT '{}',
    received_at             TEXT NOT NULL DEFAULT utc_now_iso(),
    processed_at            TEXT
);

CREATE INDEX IF NOT EXISTS idx_donation_webhook_events_guild_received
    ON donation_webhook_events (guild_id, received_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS donation_reconciliation_runs (
    id                BIGSERIAL PRIMARY KEY,
    guild_id          BIGINT NOT NULL,
    trigger           TEXT NOT NULL CHECK (trigger IN ('scheduler', 'webhook', 'manual', 'claim_sync')),
    status            TEXT NOT NULL
                      CHECK (status IN ('ok', 'drift_detected', 'skipped_unconfigured', 'failed')),
    provider_count    BIGINT NOT NULL DEFAULT 0,
    ledger_count      BIGINT NOT NULL DEFAULT 0,
    records_upserted  BIGINT NOT NULL DEFAULT 0,
    refunds_processed BIGINT NOT NULL DEFAULT 0,
    roles_revoked     BIGINT NOT NULL DEFAULT 0,
    drift_count       BIGINT NOT NULL DEFAULT 0,
    error_message     TEXT,
    started_at        TEXT NOT NULL DEFAULT utc_now_iso(),
    completed_at      TEXT
);

CREATE INDEX IF NOT EXISTS idx_donation_reconciliation_runs_guild_started
    ON donation_reconciliation_runs (guild_id, started_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS donation_claim_audit_events (
    id           BIGSERIAL PRIMARY KEY,
    guild_id     BIGINT NOT NULL,
    challenge_id BIGINT REFERENCES donation_claim_challenges (id) ON DELETE SET NULL,
    member_id    BIGINT,
    event_type   TEXT NOT NULL,
    email_hash   TEXT CHECK (email_hash IS NULL OR email_hash ~ '^[0-9a-f]{64}$'),
    detail_json  TEXT NOT NULL DEFAULT '{}',
    created_at   TEXT NOT NULL DEFAULT utc_now_iso()
);

CREATE INDEX IF NOT EXISTS idx_donation_claim_audit_events_guild_created
    ON donation_claim_audit_events (guild_id, created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_donation_claim_audit_events_member
    ON donation_claim_audit_events (member_id)
    WHERE member_id IS NOT NULL;

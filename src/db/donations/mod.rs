pub mod crypto;
pub mod links;
pub mod records;
pub mod settings;

use thiserror::Error;

pub const DEFAULT_DONATION_URL: &str = "https://givebutter.com";
pub const DEFAULT_CODE_TTL_MINUTES: i64 = 15;
pub const DEFAULT_MAX_VERIFY_ATTEMPTS: i64 = 5;
pub const MIN_HASH_SECRET_LEN: usize = 32;

#[derive(Debug, Error)]
pub enum DonationError {
    #[error("validation error: {0}")]
    Validation(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
}

pub type DonationResult<T> = Result<T, DonationError>;

pub use crypto::{
    constant_time_eq_bytes, generate_verification_code, hash_claim_code, hash_donor_email,
    hash_source_id, hmac_sha256_bytes, hmac_sha256_hex, mask_email, normalize_email,
    normalize_verification_code, verify_givebutter_signature,
};
pub use links::{
    ChallengeAttemptOutcome, ClaimChallengeRow, DonorLinkAuditRow, DonorLinkListResult,
    DonorMemberLinkRow, PendingRevokedRoleCleanup, UpsertAdminLinkResult, append_claim_audit_event,
    attempt_verify_latest_challenge, create_claim_challenge, create_or_reactivate_admin_link,
    get_link_by_id, list_links_for_member, list_links_paginated,
    list_revoked_members_needing_role_cleanup, mark_link_role_synced,
    mark_revoked_links_role_synced_for_member, member_has_active_verified_link, revoke_link_by_id,
    revoke_links_for_refunded_email, revoke_links_for_refunded_email_across_guilds,
    search_links_paginated, verify_link_by_id, verify_self_service_link,
};
pub use records::{
    DonationOverviewStats, DonationReconciliationRunRow, DonationRecordRow,
    DonationWebhookEventRow, JOB_DONATION_TRUNCATION_ALERT, UpsertDonationRecordInput,
    UpsertDonationRecordOutcome, apply_webhook_donation, complete_reconciliation_run,
    count_ledger_records, create_reconciliation_run, email_hash_has_qualifying_donation,
    get_overview_stats, has_recent_truncation_alert, list_recent_donation_records,
    list_reconciliation_runs, list_webhook_events, record_truncation_alert_sent,
    record_webhook_event_if_new, update_webhook_event_status, upsert_donation_record,
    upsert_donation_record_with_refund_mode,
};
pub use settings::{DonationSettingsRow, DonationSettingsUpdate, get_settings, upsert_settings};

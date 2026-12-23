pub mod consents;
pub mod dsr;
pub mod erasure;
pub mod export;
pub mod restrictions;
pub mod retention;

use serde::{Deserialize, Serialize};

use crate::serde_snowflake;

/// Active restriction categories enforced across bot and web APIs.
pub const ACTIVE_RESTRICTION_TYPES: &[(&str, &str)] = &[
    ("xp_tracking", "XP tracking"),
    ("game_participation", "Game participation (Tomato & Goose)"),
    ("qa_participation", "Q&A participation"),
    ("birthday_announcements", "Birthday announcements"),
    ("checkin_dms", "Onboarding check-in DMs"),
    ("profile_data", "Community profile & details"),
    ("census_data", "Onboarding census responses"),
];

/// Full schema allowlist (retains legacy keys so historical restrictions can still be lifted/labeled).
pub const RESTRICTION_TYPES: &[(&str, &str)] = &[
    ("xp_tracking", "XP tracking"),
    ("game_participation", "Game participation (Tomato & Goose)"),
    ("qa_participation", "Q&A participation"),
    ("birthday_announcements", "Birthday announcements"),
    ("checkin_dms", "Onboarding check-in DMs"),
    ("profile_data", "Community profile & details"),
    ("census_data", "Onboarding census responses"),
    ("profile_analytics", "Profile analytics"),
];

/// Active consent categories corresponding to real, runtime-enforced bot/web features.
/// Legacy `"data_processing"` is retained only in [`CONSENT_TYPES`] for historical export/audit.
pub const ACTIVE_CONSENT_TYPES: &[(&str, &str)] = &[
    ("xp_tracking", "XP & leveling tracking"),
    ("game_participation", "Community game participation"),
    ("qa_participation", "Community Q&A participation"),
    ("profile_data", "Profile details"),
    ("census_data", "Community census responses"),
];

/// Full schema allowlist (retains legacy keys so historical consents can still be revoked/labeled).
pub const CONSENT_TYPES: &[(&str, &str)] = &[
    ("data_processing", "General data processing"),
    ("xp_tracking", "XP & leveling tracking"),
    ("game_participation", "Community game participation"),
    ("qa_participation", "Community Q&A participation"),
    ("profile_data", "Profile details"),
    ("census_data", "Community census responses"),
];

/// Overlapping categories whose `privacy_consents` and `processing_restrictions` rows stay
/// synchronized 1:1 (revoking consent activates the restriction; granting lifts it, and vice versa).
pub fn synced_restriction_for_consent(consent_type: &str) -> Option<&'static str> {
    match consent_type {
        "xp_tracking" => Some("xp_tracking"),
        "game_participation" => Some("game_participation"),
        "qa_participation" => Some("qa_participation"),
        _ => None,
    }
}

/// All consent categories backed by a real runtime enforcement key (overlapping opt-outs plus
/// `profile_data` and `census_data`).
pub fn enforced_restriction_for_consent(consent_type: &str) -> Option<&'static str> {
    match consent_type {
        "xp_tracking" => Some("xp_tracking"),
        "game_participation" => Some("game_participation"),
        "qa_participation" => Some("qa_participation"),
        "profile_data" => Some("profile_data"),
        "census_data" => Some("census_data"),
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum MutationTarget<'a> {
    Explicit(&'a str),
    Guild(u64),
}

impl MutationTarget<'_> {
    async fn lock_and_resolve(
        self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        user_id: u64,
    ) -> sqlx::Result<String> {
        lock_member_privacy(tx, user_id).await?;
        match self {
            Self::Explicit(key) => Ok(key.to_owned()),
            Self::Guild(gid) => crate::db::networks::resolve_privacy_scope_key_in_tx(tx, gid).await,
        }
    }
}

/// Clear saved `onboarding_census_responses` for `user_id` across the guild(s) represented by
/// `scope_key` (`guild:<id>` or `net:<id>`) when `census_data` consent is revoked or restricted.
pub(crate) async fn clear_census_responses_for_scope_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope_key: &str,
    user_id: u64,
) -> PrivacyResult<i64> {
    let uid = user_id as i64;
    let guilds = if let Some(raw_gid) = scope_key.strip_prefix("guild:")
        && let Ok(gid) = raw_gid.parse::<i64>()
    {
        vec![gid]
    } else if let Some(raw_nid) = scope_key.strip_prefix("net:")
        && let Ok(nid) = raw_nid.parse::<i64>()
    {
        sqlx::query_scalar("SELECT guild_id FROM guilds WHERE network_id = $1")
            .bind(nid)
            .fetch_all(&mut **tx)
            .await?
    } else {
        return Err(PrivacyError::Validation(
            "Unknown privacy scope.".to_owned(),
        ));
    };
    let deleted = sqlx::query(
        "DELETE FROM onboarding_census_responses WHERE user_id = $1 AND guild_id = ANY($2)",
    )
    .bind(uid)
    .bind(&guilds)
    .execute(&mut **tx)
    .await?;
    crate::db::onboarding::census::grants::queue_unused_in_tx(tx, uid, Some(&guilds)).await?;
    Ok(deleted.rows_affected() as i64)
}

pub const MIN_ARCHIVE_HASH_SECRET_LEN: usize = 32;

pub const DSR_TYPE_METADATA: &[(&str, &str, &str)] = &[
    (
        "access",
        "Get a copy of your data",
        "Get a copy of all the data we have about you.",
    ),
    (
        "erasure",
        "Delete your data",
        "Ask us to delete all the data we have about you.",
    ),
    (
        "rectification",
        "Correct your data",
        "Ask us to correct something we have wrong about you.",
    ),
    (
        "portability",
        "Export your data",
        "Get your data in a structured, machine-readable file you can take to another service.",
    ),
    (
        "restriction",
        "Pause use of your data",
        "Tell us to stop using your data while you decide what to do, without deleting it.",
    ),
    (
        "objection",
        "Object to a specific use",
        "Tell us to stop using your data for a specific purpose.",
    ),
];

pub const OPT_OUT_PERSISTENCE_NOTICE: &str = "Opting out stops future collection and usually does not delete saved data. The census is an exception. Pausing it permanently deletes answers across servers that share this preference. To remove other data, request deletion in Privacy Settings or through the public data rights form.";

pub fn opt_out_persistence_notice(key: &str) -> &'static str {
    if key.trim().eq_ignore_ascii_case("census_data") {
        "Pausing the census permanently deletes saved answers across servers sharing this preference. New answers are blocked until you re-enable it. Removing bot-assigned Discord roles can take longer. If an older role remains visible, ask a moderator to review it."
    } else {
        OPT_OUT_PERSISTENCE_NOTICE
    }
}

pub const NOTES_MAX_LEN: usize = 2_000;
pub const USERNAME_MAX_LEN: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrivacyError {
    Validation(String),
    NotFound(String),
    Forbidden(String),
    Conflict(String),
    Database(String),
}

impl std::fmt::Display for PrivacyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(m)
            | Self::NotFound(m)
            | Self::Forbidden(m)
            | Self::Conflict(m)
            | Self::Database(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for PrivacyError {}

impl From<sqlx::Error> for PrivacyError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err.to_string())
    }
}

pub type PrivacyResult<T> = Result<T, PrivacyError>;

pub fn restriction_label(key: &str) -> Option<&'static str> {
    RESTRICTION_TYPES
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, label)| *label)
}

pub fn consent_label(key: &str) -> Option<&'static str> {
    CONSENT_TYPES
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, label)| *label)
}

pub fn dsr_type_label(key: &str) -> Option<&'static str> {
    DSR_TYPE_METADATA
        .iter()
        .find(|(k, _, _)| *k == key)
        .map(|(_, label, _)| *label)
}

pub fn erasure_action_label(action: &str) -> &'static str {
    match action {
        "hard_delete" => "Deleted",
        "anonymize" | "sentinel" => "Anonymized",
        "exempt" => "Kept for legal reasons",
        "retained_shared_network" => "Retained (shared network)",
        _ => "Processed",
    }
}

/// Strip C0/C1 control characters, DEL, zero-width marks, bidi override/isolate controls, and BOM
/// to neutralize log injection and terminal/rendering spoofing.
pub fn sanitize_control_chars(raw: &str) -> String {
    raw.chars()
        .filter(|&c| {
            let code = c as u32;
            let is_allowed_ws = matches!(c, '\n' | '\t' | ' ');
            let is_c0_c1 = code <= 0x1F || (0x7F..=0x9F).contains(&code);
            let is_line_para_sep = matches!(code, 0x2028 | 0x2029);
            let is_zero_width_or_bidi = matches!(
                code,
                0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2069 | 0xFEFF
            );
            is_allowed_ws || (!is_c0_c1 && !is_line_para_sep && !is_zero_width_or_bidi)
        })
        .collect::<String>()
        .trim()
        .to_string()
}

/// Mask a Discord snowflake for wide-surface list responses (e.g. `1382...6289`).
pub fn mask_discord_id(user_id: i64) -> String {
    let s = user_id.to_string();
    if s.len() <= 8 {
        return "****".to_string();
    }
    format!("{}****{}", &s[..4], &s[s.len() - 4..])
}

/// Compute an RFC 2104 HMAC-SHA256 hash of a Discord user ID for immutable DSR compliance archives.
/// Fails closed if `secret` is shorter than 32 characters.
pub fn hash_user_id_for_archive(user_id: i64, secret: &str) -> PrivacyResult<String> {
    let key = secret.trim();
    if key.len() < MIN_ARCHIVE_HASH_SECRET_LEN {
        return Err(PrivacyError::Validation(format!(
            "PRIVACY_ARCHIVE_HASH_SECRET must be at least {MIN_ARCHIVE_HASH_SECRET_LEN} characters."
        )));
    }
    let msg = format!("wlm-discord-bot:dsr-archive-uid:v1:{user_id}");
    Ok(crate::db::donations::crypto::hmac_sha256_hex(
        key.as_bytes(),
        msg.as_bytes(),
    ))
}

/// Plain-English *"Your data rights"* notice appended to destructive moderation DMs (`ban`, `kick`, `timeout`)
/// when a public DSR form URL is configured. Never emits placeholder URLs.
pub fn build_privacy_rights_pointer(public_dsr_url: Option<&str>) -> Option<String> {
    let clean = public_dsr_url
        .map(str::trim)
        .filter(|u| u.starts_with("https://") || u.starts_with("http://"))?;
    Some(format!(
        "**Your data rights**\nYou can ask for a copy of your data, or ask us to delete it, at any time, even if you are no longer in the server. Use our request form: {clean}"
    ))
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ProcessingRestrictionRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub user_id: i64,
    pub restriction_type: String,
    pub reason: Option<String>,
    pub created_at: String,
    pub lifted_at: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub lifted_by: Option<i64>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct PrivacyConsentRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub user_id: i64,
    pub consent_type: String,
    pub source: String,
    pub granted_at: String,
    pub revoked_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct DsrRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub discord_user_id: i64,
    pub discord_username: Option<String>,
    pub request_type: String,
    pub status: String,
    pub identity_verified: bool,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub identity_verified_by: Option<i64>,
    pub identity_verified_at: Option<String>,
    pub requester_notes: String,
    pub admin_notes: String,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub completed_by: Option<i64>,
    pub completed_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct DsrArchiveRow {
    pub id: i64,
    pub original_dsr_id: i64,
    pub user_id_hash: String,
    pub request_type: String,
    pub final_status: String,
    pub identity_verified: bool,
    pub requested_at: String,
    pub completed_at: Option<String>,
    pub archived_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct PrivacySettingsRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub public_dsr_url: Option<String>,
    pub retention_days: i64,
    pub dsr_archive_days: i64,
    pub updated_at: Option<String>,
}

impl PrivacySettingsRow {
    pub fn defaults_for(guild_id: u64) -> Self {
        Self {
            guild_id: guild_id as i64,
            public_dsr_url: None,
            retention_days: 90,
            dsr_archive_days: 365,
            updated_at: None,
        }
    }
}

pub use consents::{
    grant_consent, grant_consent_for_guild, list_active_consents, revoke_consent,
    revoke_consent_for_guild,
};
pub use dsr::{
    DAYS_TO_ANSWER, PrivacySettingsUpdate, answer_by, execute_dsr_erasure_with_audit,
    execute_dsr_erasure_with_audit_outcome, execute_dsr_erasure_with_audit_outcome_named, get_dsr,
    get_privacy_settings, list_dsr_archive, list_dsr_archive_for_guild, list_dsrs,
    resolve_effective_dsr_url, submit_dsr, update_dsr, update_dsr_with_audit,
    update_dsr_with_audit_named, upsert_privacy_settings, verify_dsr_identity,
    verify_dsr_identity_with_audit, verify_dsr_identity_with_audit_named,
};
pub use erasure::{
    ErasureExecutionOptions, ErasureExecutionOutcome, ErasureStepResult, ErasureSummary,
    PrivacyScope, execute_member_erasure, execute_member_erasure_returning_donor_guilds,
    execute_member_erasure_scoped, execute_member_erasure_scoped_with_options,
    execute_network_member_erasure, execute_network_member_erasure_outcome,
    execute_network_member_erasure_outcome_named, lock_member_privacy, preview_member_erasure,
    preview_member_erasure_scoped, preview_network_member_erasure,
};
pub use export::{
    MemberDataExport, export_member_data, export_member_data_scoped, render_member_export_csv,
};
pub use restrictions::{
    add_restriction, add_restriction_for_guild, is_restricted, is_restricted_fail_closed,
    is_restricted_for_guild_fail_closed, lift_restriction, lift_restriction_for_guild,
    list_active_restrictions,
};
pub use retention::{RetentionRunReport, prune_global_admin_audit_logs, run_retention_cleanup};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_control_chars_strips_bidi_and_c0_while_keeping_newlines() {
        let dirty = "Hello\u{202E}World\x07\u{200B}\nLine 2\u{FEFF}";
        assert_eq!(sanitize_control_chars(dirty), "HelloWorld\nLine 2");
    }

    #[test]
    fn privacy_pointer_requires_valid_http_scheme_and_uses_plain_english() {
        assert!(build_privacy_rights_pointer(None).is_none());
        assert!(build_privacy_rights_pointer(Some("javascript:alert(1)")).is_none());
        let ptr = build_privacy_rights_pointer(Some("https://bot.wlmn.org/privacy/request"))
            .expect("valid https url");
        assert!(ptr.contains("Your data rights"));
        assert!(ptr.contains("https://bot.wlmn.org/privacy/request"));
        assert!(!ptr.contains("GDPR"));
        assert!(!ptr.contains("Art."));
        assert!(!ptr.contains(['—', '–']));
    }

    #[test]
    fn mask_and_hash_user_ids_work_deterministically() {
        assert_eq!(mask_discord_id(1_382_491_029_384_756_289), "1382****6289");
        assert!(hash_user_id_for_archive(12345, "too-short").is_err());
        assert!(hash_user_id_for_archive(12345, "").is_err());
        let secret_a = "archive-secret-a-0123456789abcdef0123456789";
        let secret_b = "archive-secret-b-0123456789abcdef0123456789";
        let h1 = hash_user_id_for_archive(12345, secret_a).unwrap();
        let h2 = hash_user_id_for_archive(12345, secret_a).unwrap();
        let h3 = hash_user_id_for_archive(12345, secret_b).unwrap();
        assert_eq!(h1, h2);
        assert_ne!(h1, h3);
        assert_eq!(h1.len(), 64);
    }

    #[test]
    fn erasure_action_label_uses_consistent_us_spelling() {
        assert_eq!(erasure_action_label("anonymize"), "Anonymized");
        assert_eq!(erasure_action_label("sentinel"), "Anonymized");
        assert_eq!(erasure_action_label("hard_delete"), "Deleted");
    }
}

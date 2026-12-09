//! Generalized Step-Up Re-Confirmation tokens for high-impact destructive Admin mutations.
//!
//! Security invariants:
//! - Challenge tokens carry 256 bits of CSPRNG entropy (64 lowercase hex characters).
//! - Only the SHA-256 hex digest (`token_hash`) is persisted in PostgreSQL; plaintext tokens are
//!   returned once to the requesting admin and NEVER stored in PostgreSQL or written to logs.
//! - Every token is strictly bound to `(guild_id, actor_user_id, action_type, target_id)`.
//! - Tokens expire after [`STEP_UP_TOKEN_TTL_MINS`] (5 minutes) and are consumed atomically via a
//!   single conditional `UPDATE ... WHERE used_at IS NULL AND expires_at >= $now RETURNING ...`
//!   so concurrent replay attempts can never succeed more than once.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Duration, Utc};
use rand::Rng;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use thiserror::Error;

use crate::db::admin_audit::AuditTargetType;

pub const STEP_UP_TOKEN_TTL_MINS: i64 = 5;
pub const STEP_UP_TOKEN_TTL_SECS: i64 = STEP_UP_TOKEN_TTL_MINS * 60;
pub const STEP_UP_MAX_TARGET_ID_CHARS: usize = 128;
const STEP_UP_TOKEN_BYTES: usize = 32;
const STEP_UP_MAX_RAW_TOKEN_LEN: usize = 256;

#[derive(Debug, Error)]
pub enum StepUpError {
    #[error("{0}")]
    Validation(String),
    #[error("Step-up confirmation token is invalid, expired, or has already been used.")]
    InvalidOrExpired,
    #[error("Database error: {0}")]
    Db(#[from] sqlx::Error),
}

pub type StepUpResult<T> = Result<T, StepUpError>;

/// High-impact destructive admin actions guarded by Generalized Step-Up Re-Confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepUpAction {
    PrivacyErasure,
    SessionRevoke,
    RoleDelete,
    RoleGrantAdministrator,
    ChannelDelete,
}

impl StepUpAction {
    pub const ALL: &'static [StepUpAction] = &[
        Self::PrivacyErasure,
        Self::SessionRevoke,
        Self::RoleDelete,
        Self::RoleGrantAdministrator,
        Self::ChannelDelete,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PrivacyErasure => "privacy_erasure",
            Self::SessionRevoke => "session_revoke",
            Self::RoleDelete => "role_delete",
            Self::RoleGrantAdministrator => "role_grant_administrator",
            Self::ChannelDelete => "channel_delete",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::PrivacyErasure => "Permanent GDPR personal data erasure",
            Self::SessionRevoke => "Force-revoke staff dashboard sessions",
            Self::RoleDelete => "Permanent Discord role deletion",
            Self::RoleGrantAdministrator => "Grant Discord Administrator permission",
            Self::ChannelDelete => "Permanent Discord channel deletion",
        }
    }

    pub const fn audit_target_type(self) -> AuditTargetType {
        match self {
            Self::PrivacyErasure => AuditTargetType::Dsr,
            Self::SessionRevoke => AuditTargetType::Session,
            Self::RoleDelete | Self::RoleGrantAdministrator => AuditTargetType::Role,
            Self::ChannelDelete => AuditTargetType::Channel,
        }
    }
}

impl FromStr for StepUpAction {
    type Err = &'static str;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "privacy_erasure" => Ok(Self::PrivacyErasure),
            "session_revoke" => Ok(Self::SessionRevoke),
            "role_delete" => Ok(Self::RoleDelete),
            "role_grant_administrator" => Ok(Self::RoleGrantAdministrator),
            "channel_delete" => Ok(Self::ChannelDelete),
            _ => Err(
                "Unsupported step-up action_type. Expected one of: privacy_erasure, session_revoke, role_delete, role_grant_administrator, channel_delete.",
            ),
        }
    }
}

/// Newly issued single-use step-up challenge.
///
/// Implements a custom [`fmt::Debug`] that redacts `confirmation_token` so tracing/debug output
/// can never leak plaintext tokens into logs.
#[derive(Clone, Serialize)]
pub struct StepUpChallenge {
    pub confirmation_token: String,
    pub action_type: String,
    pub target_id: String,
    pub expires_at: String,
    pub ttl_seconds: i64,
}

impl fmt::Debug for StepUpChallenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StepUpChallenge")
            .field("confirmation_token", &"[REDACTED]")
            .field("action_type", &self.action_type)
            .field("target_id", &self.target_id)
            .field("expires_at", &self.expires_at)
            .field("ttl_seconds", &self.ttl_seconds)
            .finish()
    }
}

/// Non-secret receipt returned when a step-up token is atomically consumed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsumedStepUpToken {
    pub guild_id: u64,
    pub actor_user_id: u64,
    pub action_type: StepUpAction,
    pub target_id: String,
    pub created_at: String,
    pub expires_at: String,
    pub used_at: String,
}

/// Compute the lowercase hexadecimal SHA-256 digest of a raw step-up confirmation token.
pub fn hash_step_up_token(raw_token: &str) -> String {
    let digest = Sha256::digest(raw_token.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Generate a 256-bit cryptographically random step-up token encoded as 64 lowercase hex chars.
pub fn generate_step_up_token() -> String {
    let mut rng = rand::rng();
    let mut out = String::with_capacity(STEP_UP_TOKEN_BYTES * 2);
    for _ in 0..STEP_UP_TOKEN_BYTES {
        let b: u8 = rng.random();
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Validate and normalize a step-up `target_id` for a specific [`StepUpAction`].
pub fn normalize_target_id(action: StepUpAction, raw: &str) -> StepUpResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(StepUpError::Validation(
            "target_id is required for step-up confirmation.".to_string(),
        ));
    }
    if trimmed.chars().count() > STEP_UP_MAX_TARGET_ID_CHARS {
        return Err(StepUpError::Validation(format!(
            "target_id must be at most {STEP_UP_MAX_TARGET_ID_CHARS} characters."
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(StepUpError::Validation(
            "target_id must not contain control characters.".to_string(),
        ));
    }

    match action {
        StepUpAction::PrivacyErasure => {
            let parsed = trimmed.parse::<i64>().map_err(|_| {
                StepUpError::Validation(
                    "target_id for privacy_erasure must be a positive data request ID.".to_string(),
                )
            })?;
            if parsed <= 0 {
                return Err(StepUpError::Validation(
                    "target_id for privacy_erasure must be a positive data request ID.".to_string(),
                ));
            }
            Ok(parsed.to_string())
        }
        StepUpAction::SessionRevoke | StepUpAction::RoleDelete | StepUpAction::ChannelDelete => {
            let parsed = crate::serde_snowflake::parse_snowflake(trimmed).map_err(|msg| {
                StepUpError::Validation(format!(
                    "target_id for {} must be a valid Discord ID: {msg}",
                    action.as_str()
                ))
            })?;
            Ok(parsed.get().to_string())
        }
        StepUpAction::RoleGrantAdministrator => {
            if let Some(rest) = trimmed.strip_prefix("create:") {
                let role_name = rest.trim();
                if role_name.is_empty() || role_name.chars().count() > 100 {
                    return Err(StepUpError::Validation(
                        "target_id for role_grant_administrator create must include a valid role name."
                            .to_string(),
                    ));
                }
                Ok(format!("create:{role_name}"))
            } else if let Some(rest) = trimmed.strip_prefix("clone:") {
                let parsed = crate::serde_snowflake::parse_snowflake(rest.trim()).map_err(|msg| {
                    StepUpError::Validation(format!(
                        "target_id for role_grant_administrator clone must include a valid Discord role ID: {msg}"
                    ))
                })?;
                Ok(format!("clone:{}", parsed.get()))
            } else {
                let parsed = crate::serde_snowflake::parse_snowflake(trimmed).map_err(|msg| {
                    StepUpError::Validation(format!(
                        "target_id for role_grant_administrator must be a role ID, clone:<role_id>, or create:<role_name>: {msg}"
                    ))
                })?;
                Ok(parsed.get().to_string())
            }
        }
    }
}

/// Issue a new single-use step-up challenge bound to `(guild_id, actor_user_id, action, target_id)`.
///
/// Only the SHA-256 hash is persisted in PostgreSQL; the plaintext token is returned once in
/// [`StepUpChallenge::confirmation_token`].
pub async fn issue_step_up_token(
    pool: &PgPool,
    guild_id: u64,
    actor_user_id: u64,
    action: StepUpAction,
    target_id: &str,
    now: DateTime<Utc>,
) -> StepUpResult<StepUpChallenge> {
    let normalized_target = normalize_target_id(action, target_id)?;
    let raw_token = generate_step_up_token();
    let token_hash = hash_step_up_token(&raw_token);
    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let expires_at = (now + Duration::minutes(STEP_UP_TOKEN_TTL_MINS))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    sqlx::query(
        r#"
        INSERT INTO step_up_confirmation_tokens (
            token_hash, guild_id, actor_user_id, action_type, target_id, expires_at, created_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        "#,
    )
    .bind(&token_hash)
    .bind(guild_id as i64)
    .bind(actor_user_id as i64)
    .bind(action.as_str())
    .bind(&normalized_target)
    .bind(&expires_at)
    .bind(&now_iso)
    .execute(pool)
    .await?;

    Ok(StepUpChallenge {
        confirmation_token: raw_token,
        action_type: action.as_str().to_string(),
        target_id: normalized_target,
        expires_at,
        ttl_seconds: STEP_UP_TOKEN_TTL_SECS,
    })
}

/// Atomically consume a single-use step-up confirmation token from the pool.
///
/// Fails with [`StepUpError::InvalidOrExpired`] if the token does not exist, has expired, was
/// already consumed, or was issued for a different guild, actor, action, or target.
pub async fn consume_step_up_token(
    pool: &PgPool,
    guild_id: u64,
    actor_user_id: u64,
    action: StepUpAction,
    target_id: &str,
    raw_token: &str,
    now: DateTime<Utc>,
) -> StepUpResult<ConsumedStepUpToken> {
    let trimmed = raw_token.trim();
    if trimmed.is_empty() || trimmed.len() > STEP_UP_MAX_RAW_TOKEN_LEN {
        return Err(StepUpError::InvalidOrExpired);
    }
    let normalized_target =
        normalize_target_id(action, target_id).map_err(|_| StepUpError::InvalidOrExpired)?;
    let token_hash = hash_step_up_token(trimmed);
    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();

    let row: Option<(String, String, String)> = sqlx::query_as(
        r#"
        UPDATE step_up_confirmation_tokens
        SET used_at = $6
        WHERE token_hash = $1
          AND guild_id = $2
          AND actor_user_id = $3
          AND action_type = $4
          AND target_id = $5
          AND used_at IS NULL
          AND expires_at >= $6
        RETURNING created_at, expires_at, used_at
        "#,
    )
    .bind(&token_hash)
    .bind(guild_id as i64)
    .bind(actor_user_id as i64)
    .bind(action.as_str())
    .bind(&normalized_target)
    .bind(&now_iso)
    .fetch_optional(pool)
    .await?;

    let Some((created_at, expires_at, used_at)) = row else {
        return Err(StepUpError::InvalidOrExpired);
    };

    Ok(ConsumedStepUpToken {
        guild_id,
        actor_user_id,
        action_type: action,
        target_id: normalized_target,
        created_at,
        expires_at,
        used_at,
    })
}

/// Atomically consume a single-use step-up confirmation token inside an open PostgreSQL transaction.
pub async fn consume_step_up_token_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    guild_id: u64,
    actor_user_id: u64,
    action: StepUpAction,
    target_id: &str,
    raw_token: &str,
    now: DateTime<Utc>,
) -> StepUpResult<ConsumedStepUpToken> {
    let trimmed = raw_token.trim();
    if trimmed.is_empty() || trimmed.len() > STEP_UP_MAX_RAW_TOKEN_LEN {
        return Err(StepUpError::InvalidOrExpired);
    }
    let normalized_target =
        normalize_target_id(action, target_id).map_err(|_| StepUpError::InvalidOrExpired)?;
    let token_hash = hash_step_up_token(trimmed);
    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();

    let row: Option<(String, String, String)> = sqlx::query_as(
        r#"
        UPDATE step_up_confirmation_tokens
        SET used_at = $6
        WHERE token_hash = $1
          AND guild_id = $2
          AND actor_user_id = $3
          AND action_type = $4
          AND target_id = $5
          AND used_at IS NULL
          AND expires_at >= $6
        RETURNING created_at, expires_at, used_at
        "#,
    )
    .bind(&token_hash)
    .bind(guild_id as i64)
    .bind(actor_user_id as i64)
    .bind(action.as_str())
    .bind(&normalized_target)
    .bind(&now_iso)
    .fetch_optional(&mut **tx)
    .await?;

    let Some((created_at, expires_at, used_at)) = row else {
        return Err(StepUpError::InvalidOrExpired);
    };

    Ok(ConsumedStepUpToken {
        guild_id,
        actor_user_id,
        action_type: action,
        target_id: normalized_target,
        created_at,
        expires_at,
        used_at,
    })
}

/// Prune consumed or expired step-up confirmation tokens for `guild_id` during retention cleanup.
pub async fn prune_used_or_expired_tokens(
    pool: &PgPool,
    guild_id: u64,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let res = sqlx::query(
        "DELETE FROM step_up_confirmation_tokens WHERE guild_id = $1 AND (used_at IS NOT NULL OR expires_at < $2)",
    )
    .bind(guild_id as i64)
    .bind(&now_iso)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_debug_redacts_plaintext_token() {
        let challenge = StepUpChallenge {
            confirmation_token: "super-secret-token-value-123456".to_string(),
            action_type: "role_delete".to_string(),
            target_id: "123456789012345678".to_string(),
            expires_at: "2026-12-09T12:00:00Z".to_string(),
            ttl_seconds: STEP_UP_TOKEN_TTL_SECS,
        };
        let rendered = format!("{challenge:?}");
        assert!(rendered.contains("[REDACTED]"));
        assert!(!rendered.contains("super-secret-token-value-123456"));
    }

    #[test]
    fn hash_produces_64_char_lowercase_sha256_hex() {
        let token = generate_step_up_token();
        assert_eq!(token.len(), 64);
        assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
        let hash = hash_step_up_token(&token);
        assert_eq!(hash.len(), 64);
        assert_ne!(hash, token);
        assert_eq!(hash, hash_step_up_token(&token));
    }

    #[test]
    fn normalize_target_id_validates_each_action_kind() {
        assert_eq!(
            normalize_target_id(StepUpAction::PrivacyErasure, " 42 ").unwrap(),
            "42"
        );
        assert!(normalize_target_id(StepUpAction::PrivacyErasure, "0").is_err());
        assert!(normalize_target_id(StepUpAction::PrivacyErasure, "abc").is_err());

        assert_eq!(
            normalize_target_id(StepUpAction::RoleDelete, "123456789012345678").unwrap(),
            "123456789012345678"
        );
        assert!(normalize_target_id(StepUpAction::RoleDelete, "not-a-snowflake").is_err());

        assert_eq!(
            normalize_target_id(
                StepUpAction::RoleGrantAdministrator,
                "create: Guild Steward "
            )
            .unwrap(),
            "create:Guild Steward"
        );
        assert_eq!(
            normalize_target_id(
                StepUpAction::RoleGrantAdministrator,
                "clone:123456789012345678"
            )
            .unwrap(),
            "clone:123456789012345678"
        );
        assert_eq!(
            normalize_target_id(StepUpAction::RoleGrantAdministrator, "123456789012345678")
                .unwrap(),
            "123456789012345678"
        );
        assert!(normalize_target_id(StepUpAction::RoleGrantAdministrator, "create:   ").is_err());
    }
}

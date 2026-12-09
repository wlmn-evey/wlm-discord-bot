//! Generalized Step-Up Re-Confirmation API (`POST /api/admin/step-up/request`) and
//! single-use enforcement helpers for high-impact destructive Admin mutations.

use std::fmt;
use std::str::FromStr;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tracing::warn;

use super::audit_log::staff_audit_entry;
use super::internal_db_error;
use crate::api::auth::{AdminAuth, ApiError, StaffSession};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::db::step_up::{ConsumedStepUpToken, STEP_UP_TOKEN_TTL_SECS, StepUpAction, StepUpError};
use crate::state::AppState;

/// HTTP header carrying the single-use step-up confirmation token (never query strings).
pub const STEP_UP_TOKEN_HEADER: &str = "x-wlm-step-up-token";
/// Canonical header capitalization advertised to dashboard clients.
pub const STEP_UP_TOKEN_HEADER_DISPLAY: &str = "X-WLM-Step-Up-Token";

#[derive(Debug, Deserialize)]
pub struct RequestStepUpRequest {
    pub action_type: String,
    pub target_id: String,
}

#[derive(Serialize)]
pub struct RequestStepUpResponse {
    pub confirmation_token: String,
    pub action_type: String,
    pub target_id: String,
    pub expires_at: String,
    pub ttl_seconds: i64,
    pub header_name: &'static str,
}

impl fmt::Debug for RequestStepUpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestStepUpResponse")
            .field("confirmation_token", &"[REDACTED]")
            .field("action_type", &self.action_type)
            .field("target_id", &self.target_id)
            .field("expires_at", &self.expires_at)
            .field("ttl_seconds", &self.ttl_seconds)
            .field("header_name", &self.header_name)
            .finish()
    }
}

#[derive(Deserialize)]
struct OptionalStepUpBody {
    step_up_token: Option<String>,
}

/// Extract a step-up confirmation token from the `X-WLM-Step-Up-Token` HTTP header.
pub fn extract_step_up_token_from_headers(headers: &HeaderMap) -> Option<String> {
    headers
        .get(STEP_UP_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Extract a step-up confirmation token from `X-WLM-Step-Up-Token` header first, falling back to
/// an optional `{ "step_up_token": "..." }` JSON request body when present.
pub fn extract_step_up_token_from_headers_or_body(
    headers: &HeaderMap,
    body: &[u8],
) -> Option<String> {
    if let Some(tok) = extract_step_up_token_from_headers(headers) {
        return Some(tok);
    }
    if body.is_empty() {
        return None;
    }
    serde_json::from_slice::<OptionalStepUpBody>(body)
        .ok()
        .and_then(|parsed| parsed.step_up_token)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// `POST /api/admin/step-up/request` (AdminAuth, rate-limited).
///
/// Issues a short-lived (5-minute) single-use confirmation token bound to
/// `(guild_id, actor_user_id, action_type, target_id)`. Only the SHA-256 hash is persisted.
pub async fn request_step_up_challenge(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<RequestStepUpRequest>,
) -> Result<Json<RequestStepUpResponse>, ApiError> {
    let guild_id = actor.require_guild_id()?;
    let actor_uid = actor.user_id.parse::<u64>().unwrap_or(0);

    if let Err(retry_after) = state.check_step_up_rate_limit(guild_id, actor_uid) {
        return Err(ApiError::with_code(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            format!(
                "Too many step-up confirmation requests. Please wait {retry_after} seconds and try again."
            ),
        )
        .with_extra_field("retry_after_seconds", retry_after));
    }

    let action = StepUpAction::from_str(&payload.action_type)
        .map_err(|msg| ApiError::with_code(StatusCode::BAD_REQUEST, "invalid_action_type", msg))?;

    let challenge = db::step_up::issue_step_up_token(
        &state.pool,
        guild_id,
        actor_uid,
        action,
        &payload.target_id,
        Utc::now(),
    )
    .await
    .map_err(|err| match err {
        StepUpError::Validation(msg) => {
            ApiError::with_code(StatusCode::BAD_REQUEST, "invalid_target_id", msg)
        }
        StepUpError::InvalidOrExpired => {
            ApiError::with_code(StatusCode::CONFLICT, "step_up_invalid", err.to_string())
        }
        StepUpError::Db(db_err) => internal_db_error("issue_step_up_token", db_err),
    })?;

    let target_label = if action == StepUpAction::SessionRevoke {
        format!("User {}", challenge.target_id)
    } else {
        format!("{} ({})", action.label(), challenge.target_id)
    };
    let mut audit_entry = staff_audit_entry(
        &actor,
        guild_id,
        AuditCategory::Security,
        "security.step_up_requested",
        format!("Requested step-up confirmation for {}", action.label()),
    )
    .target(
        action.audit_target_type(),
        &challenge.target_id,
        target_label,
    )
    .details(serde_json::json!({
        "action_type": challenge.action_type,
        "ttl_seconds": challenge.ttl_seconds,
    }));
    if action == StepUpAction::SessionRevoke
        && let Ok(target_uid) = challenge.target_id.parse::<u64>()
    {
        audit_entry = audit_entry.target_user_ref(target_uid);
    }
    db::admin_audit::record(&state.pool, audit_entry).await;

    Ok(Json(RequestStepUpResponse {
        confirmation_token: challenge.confirmation_token,
        action_type: challenge.action_type,
        target_id: challenge.target_id,
        expires_at: challenge.expires_at,
        ttl_seconds: challenge.ttl_seconds,
        header_name: STEP_UP_TOKEN_HEADER_DISPLAY,
    }))
}

/// Enforce and atomically consume a single-use step-up confirmation token for a high-impact
/// destructive Admin mutation, recording the outcome in `admin_audit_logs`.
///
/// - Missing token -> HTTP `428 Precondition Required` (`code: "step_up_required"`, `action_type`, `target_id`).
/// - Invalid, expired, replayed, or cross-bound token -> HTTP `409 Conflict` (`code: "step_up_invalid"`, `action_type`, `target_id`).
pub async fn require_and_consume_step_up_token(
    state: &AppState,
    actor: &StaffSession,
    guild_id: u64,
    action: StepUpAction,
    target_id: &str,
    provided_token: Option<&str>,
) -> Result<ConsumedStepUpToken, ApiError> {
    let actor_uid = actor.user_id.parse::<u64>().unwrap_or(0);
    let clean_target = target_id.trim();

    let Some(raw_token) = provided_token.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(ApiError::with_code(
            StatusCode::PRECONDITION_REQUIRED,
            "step_up_required",
            format!(
                "Step-up re-confirmation is required before completing: {}. Request a single-use challenge via POST /api/admin/step-up/request and pass it in the {} header.",
                action.label(),
                STEP_UP_TOKEN_HEADER_DISPLAY
            ),
        )
        .with_extra_field("action_type", action.as_str())
        .with_extra_field("target_id", clean_target)
        .with_extra_field("ttl_seconds", STEP_UP_TOKEN_TTL_SECS)
        .with_extra_field("header_name", STEP_UP_TOKEN_HEADER_DISPLAY));
    };

    match db::step_up::consume_step_up_token(
        &state.pool,
        guild_id,
        actor_uid,
        action,
        clean_target,
        raw_token,
        Utc::now(),
    )
    .await
    {
        Ok(consumed) => {
            let target_label = if action == StepUpAction::SessionRevoke {
                format!("User {}", consumed.target_id)
            } else {
                format!("{} ({})", action.label(), consumed.target_id)
            };
            let mut audit_entry = staff_audit_entry(
                actor,
                guild_id,
                AuditCategory::Security,
                "security.step_up_confirmed",
                format!(
                    "Verified single-use step-up confirmation for {}",
                    action.label()
                ),
            )
            .target(
                action.audit_target_type(),
                &consumed.target_id,
                target_label,
            )
            .details(serde_json::json!({
                "action_type": action.as_str(),
            }));
            if action == StepUpAction::SessionRevoke
                && let Ok(target_uid) = consumed.target_id.parse::<u64>()
            {
                audit_entry = audit_entry.target_user_ref(target_uid);
            }
            db::admin_audit::record(&state.pool, audit_entry).await;
            Ok(consumed)
        }
        Err(StepUpError::InvalidOrExpired | StepUpError::Validation(_)) => {
            warn!(
                guild_id,
                actor_uid,
                action_type = action.as_str(),
                target_id = clean_target,
                "Rejected invalid, expired, replayed, or mismatched step-up confirmation token"
            );
            let target_label = if action == StepUpAction::SessionRevoke {
                format!("User {clean_target}")
            } else {
                format!("{} ({clean_target})", action.label())
            };
            let mut audit_entry = staff_audit_entry(
                actor,
                guild_id,
                AuditCategory::Security,
                "security.step_up_rejected",
                format!("Rejected step-up confirmation for {}", action.label()),
            )
            .target(action.audit_target_type(), clean_target, target_label)
            .details(serde_json::json!({
                "action_type": action.as_str(),
                "reason": "invalid_expired_replayed_or_mismatched",
            }));
            if action == StepUpAction::SessionRevoke
                && let Ok(target_uid) = clean_target.parse::<u64>()
            {
                audit_entry = audit_entry.target_user_ref(target_uid);
            }
            db::admin_audit::record(&state.pool, audit_entry).await;
            Err(ApiError::with_code(
                StatusCode::CONFLICT,
                "step_up_invalid",
                "Step-up confirmation token is invalid, expired, or has already been used. Request a fresh confirmation and try again.",
            )
            .with_extra_field("action_type", action.as_str())
            .with_extra_field("target_id", clean_target)
            .with_extra_field("ttl_seconds", STEP_UP_TOKEN_TTL_SECS)
            .with_extra_field("header_name", STEP_UP_TOKEN_HEADER_DISPLAY))
        }
        Err(StepUpError::Db(db_err)) => Err(internal_db_error("consume_step_up_token", db_err)),
    }
}

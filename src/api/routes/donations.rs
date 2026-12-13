use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serenity::model::id::{GuildId, RoleId};
use tracing::{error, info, warn};

use super::entities::resolve_guild_entities;
use super::{
    AllowedChannelKinds, internal_db_error, parse_optional_snowflake, validate_guild_channel_strict,
};
use crate::api::auth::{AdminAuth, ApiError, MemberAuth, StaffSession};
use crate::api::{OptionalConnectInfo, extract_client_rate_limit_key};
use crate::bot::donations::email::send_claim_verification_email;
use crate::bot::donations::givebutter::{
    is_supported_donation_webhook_event, parse_webhook_payload,
};
use crate::bot::donations::reconcile::maybe_run_claim_freshness_sync;
use crate::bot::donations::{
    grant_supporter_role_across_participating_guilds, grant_supporter_role_and_notify,
    is_reserved_supporter_role, revoke_supporter_role_across_participating_guilds,
    revoke_supporter_role_and_notify, run_donation_reconciliation, validate_supporter_role,
};
use crate::db;
use crate::db::donations::{
    ChallengeAttemptOutcome, DonationError, DonationOverviewStats, DonationReconciliationRunRow,
    DonationRecordRow, DonationSettingsRow, DonationSettingsUpdate, DonationWebhookEventRow,
    DonorMemberLinkRow, generate_verification_code, hash_claim_code, hash_donor_email,
    hash_source_id, mask_email, normalize_email, normalize_verification_code,
    verify_givebutter_signature,
};
use crate::db::guilds::ResolvedGuildConfig;
use crate::serde_snowflake::{from_db_id, parse_snowflake};
use crate::state::AppState;

const GENERIC_CLAIM_REQUEST_MSG: &str = "If a matching Givebutter donation was found for that email address, we've sent a 6-digit verification code. Check your inbox (and spam folder) — codes expire shortly.";
const GENERIC_CLAIM_VERIFY_FAIL_MSG: &str = "That verification code is invalid, expired, or has reached the maximum number of attempts. Please request a new code and try again.";

// ---------------------------------------------------------------------------
// DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct WebhookReceiveResponse {
    pub status: &'static str,
    pub event_type: String,
    pub event_id: Option<String>,
    pub roles_revoked: i64,
}

#[derive(Debug, Serialize)]
pub struct MemberDonorLinkDto {
    pub id: i64,
    pub masked_email: String,
    pub status: String,
    pub verification_method: String,
    pub linked_at: String,
    pub verified_at: Option<String>,
    pub revoked_at: Option<String>,
    pub revocation_reason: Option<String>,
}

impl From<DonorMemberLinkRow> for MemberDonorLinkDto {
    fn from(r: DonorMemberLinkRow) -> Self {
        Self {
            id: r.id,
            masked_email: r.masked_email,
            status: r.status,
            verification_method: r.verification_method,
            linked_at: r.linked_at,
            verified_at: r.verified_at,
            revoked_at: r.revoked_at,
            revocation_reason: r.revocation_reason,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct MemberDonationStatusResponse {
    pub guild_id: String,
    pub guild_name: String,
    pub organization_name: String,
    pub donation_url: String,
    pub self_service_claim_enabled: bool,
    pub claim_ready: bool,
    pub email_delivery_configured: bool,
    pub is_guild_member: bool,
    pub has_supporter_link: bool,
    pub code_ttl_minutes: i64,
    pub links: Vec<MemberDonorLinkDto>,
}

#[derive(Debug, Deserialize)]
pub struct MemberClaimRequestPayload {
    pub email: String,
}

#[derive(Debug, Serialize)]
pub struct MemberClaimRequestResponse {
    pub accepted: bool,
    pub message: String,
}

#[derive(Debug, Deserialize)]
pub struct MemberClaimVerifyPayload {
    pub email: String,
    pub code: String,
}

#[derive(Debug, Serialize)]
pub struct MemberClaimVerifyResponse {
    pub verified: bool,
    pub role_granted: bool,
    pub masked_email: Option<String>,
    pub link_id: Option<i64>,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct MemberUnlinkResponse {
    pub ok: bool,
    pub role_removed: bool,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct AdminDonationOverviewResponse {
    pub stats: DonationOverviewStats,
    pub givebutter_api_configured: bool,
    pub webhook_secret_configured: bool,
    pub hash_secret_configured: bool,
    pub email_provider: &'static str,
    pub supporter_role_id: Option<String>,
    pub webhook_endpoint_url: String,
    pub public_claim_url: Option<String>,
    pub donation_url: String,
    pub latest_run: Option<DonationReconciliationRunRow>,
}

#[derive(Debug, Serialize)]
pub struct DonationSettingsDto {
    pub enabled: bool,
    pub donation_url: String,
    pub supporter_role_id: Option<String>,
    pub alert_channel_id: Option<String>,
    pub self_service_claim_enabled: bool,
    pub auto_revoke_on_refund: bool,
    pub send_confirmation_dm: bool,
    pub code_ttl_minutes: i64,
    pub max_verify_attempts: i64,
    pub updated_at: String,
}

impl From<DonationSettingsRow> for DonationSettingsDto {
    fn from(r: DonationSettingsRow) -> Self {
        Self {
            enabled: r.enabled,
            donation_url: r.donation_url,
            supporter_role_id: r.supporter_role_id.map(|id| id.to_string()),
            alert_channel_id: r.alert_channel_id.map(|id| id.to_string()),
            self_service_claim_enabled: r.self_service_claim_enabled,
            auto_revoke_on_refund: r.auto_revoke_on_refund,
            send_confirmation_dm: r.send_confirmation_dm,
            code_ttl_minutes: r.code_ttl_minutes,
            max_verify_attempts: r.max_verify_attempts,
            updated_at: r.updated_at,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct UpdateDonationSettingsRequest {
    #[serde(default)]
    pub enabled: Option<bool>,
    pub donation_url: String,
    pub supporter_role_id: Option<String>,
    pub alert_channel_id: Option<String>,
    pub self_service_claim_enabled: bool,
    pub auto_revoke_on_refund: bool,
    pub send_confirmation_dm: bool,
    pub code_ttl_minutes: i64,
    pub max_verify_attempts: i64,
}

#[derive(Debug, Serialize)]
pub struct AdminDonorLinkDto {
    pub id: i64,
    pub member_id: String,
    pub member_name: String,
    pub member_avatar_url: Option<String>,
    pub masked_email: String,
    pub status: String,
    pub verification_method: String,
    pub linked_by: Option<String>,
    pub linked_by_name: Option<String>,
    pub verified_by: Option<String>,
    pub verified_by_name: Option<String>,
    pub revoked_by: Option<String>,
    pub revoked_by_name: Option<String>,
    pub revocation_reason: Option<String>,
    pub linked_at: String,
    pub verified_at: Option<String>,
    pub revoked_at: Option<String>,
    pub role_synced_at: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Deserialize, Default)]
pub struct AdminDonorLinksQuery {
    pub status: Option<String>,
    pub search: Option<String>,
    pub page: Option<i64>,
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct AdminDonorLinksListResponse {
    pub links: Vec<AdminDonorLinkDto>,
    pub total: i64,
    pub page: i64,
    pub limit: i64,
}

#[derive(Debug, Deserialize)]
pub struct CreateAdminDonorLinkRequest {
    pub member_id: String,
    pub donor_email: String,
    #[serde(default = "super::default_true")]
    pub auto_verify: bool,
}

#[derive(Debug, Serialize)]
pub struct AdminDonorLinkMutationResponse {
    pub link: AdminDonorLinkDto,
    pub role_synced: bool,
    pub message: String,
}

#[derive(Debug, Deserialize, Default)]
pub struct RevokeAdminDonorLinkRequest {
    pub reason: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct DonationsPaginationQuery {
    pub page: Option<i64>,
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct AdminWebhookEventsResponse {
    pub events: Vec<DonationWebhookEventRow>,
    pub total: i64,
    pub page: i64,
    pub limit: i64,
}

#[derive(Debug, Serialize)]
pub struct AdminDonationRecordDto {
    pub id: i64,
    pub provider: String,
    pub external_transaction_id: String,
    pub masked_email: Option<String>,
    pub amount_cents: i64,
    pub refunded_cents: i64,
    pub currency: String,
    pub status: String,
    pub is_recurring: bool,
    pub campaign_code: Option<String>,
    pub donated_at: String,
    pub refunded_at: Option<String>,
    pub source: String,
}

impl From<DonationRecordRow> for AdminDonationRecordDto {
    fn from(r: DonationRecordRow) -> Self {
        Self {
            id: r.id,
            provider: r.provider,
            external_transaction_id: r.external_transaction_id,
            masked_email: r.masked_email,
            amount_cents: r.amount_cents,
            refunded_cents: r.refunded_cents,
            currency: r.currency,
            status: r.status,
            is_recurring: r.is_recurring,
            campaign_code: r.campaign_code,
            donated_at: r.donated_at,
            refunded_at: r.refunded_at,
            source: r.source,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct AdminReconciliationOverviewResponse {
    pub runs: Vec<DonationReconciliationRunRow>,
    pub records: Vec<AdminDonationRecordDto>,
    pub total_records: i64,
    pub page: i64,
    pub limit: i64,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

async fn require_givebutter_eligible(
    state: &AppState,
    guild_id: u64,
) -> Result<(Arc<ResolvedGuildConfig>, u64), ApiError> {
    let gcfg = state.guild_config(guild_id).await;
    if !gcfg.share_givebutter_supporters {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "donations_not_enabled_for_guild",
            "Givebutter Supporter perks are only available on the primary server and connected Community Network servers.",
        ));
    }
    let ledger_guild_id = state.primary_guild_id().await.unwrap_or(guild_id);
    Ok((gcfg, ledger_guild_id))
}

async fn require_givebutter_ledger_admin(
    state: &AppState,
    admin: &StaffSession,
    guild_id: u64,
) -> Result<(Arc<ResolvedGuildConfig>, u64), ApiError> {
    let (gcfg, ledger_guild_id) = require_givebutter_eligible(state, guild_id).await?;
    if !gcfg.is_primary && !admin.is_bot_owner {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "primary_guild_admin_required",
            "Shared Givebutter donor ledger administration is restricted to Primary Server admins and Bot Owners. Secondary network servers may configure their local Supporter role and alerts in Settings.",
        ));
    }
    Ok((gcfg, ledger_guild_id))
}

async fn load_guild_donation_settings(
    state: &AppState,
    guild_id: u64,
    gcfg: &ResolvedGuildConfig,
) -> Result<DonationSettingsRow, ApiError> {
    let fallback_role = gcfg
        .is_primary
        .then_some(state.config.supporter_role_id)
        .flatten();
    db::donations::get_settings(
        &state.pool,
        guild_id,
        &state.config.givebutter_donation_url,
        fallback_role,
    )
    .await
    .map_err(map_donation_error)
}

async fn load_ledger_donation_settings(
    state: &AppState,
    ledger_guild_id: u64,
    guild_id: u64,
    gcfg: &ResolvedGuildConfig,
) -> Result<DonationSettingsRow, ApiError> {
    if ledger_guild_id == guild_id {
        return load_guild_donation_settings(state, guild_id, gcfg).await;
    }
    let ledger_gcfg = state.guild_config(ledger_guild_id).await;
    load_guild_donation_settings(state, ledger_guild_id, &ledger_gcfg).await
}

fn map_donation_error(err: DonationError) -> ApiError {
    match err {
        DonationError::Validation(msg) => ApiError::new(StatusCode::BAD_REQUEST, msg),
        DonationError::NotFound(msg) => ApiError::new(StatusCode::NOT_FOUND, msg),
        DonationError::Conflict(msg) => ApiError::new(StatusCode::CONFLICT, msg),
        DonationError::Db(db_err) => internal_db_error("donations_db", db_err),
    }
}

fn webhook_endpoint_display_url(state: &AppState) -> String {
    if let Some(claim) = state.config.resolved_public_donate_claim_url()
        && let Ok(parsed) = url::Url::parse(&claim)
        && let Some(host) = parsed.host_str()
    {
        let authority = match parsed.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.to_string(),
        };
        return format!("{}://{authority}/api/webhooks/givebutter", parsed.scheme());
    }
    "/api/webhooks/givebutter".to_string()
}

async fn enrich_donor_links(
    state: &AppState,
    guild_id: u64,
    rows: Vec<DonorMemberLinkRow>,
) -> Vec<AdminDonorLinkDto> {
    let mut user_ids = HashSet::new();
    for r in &rows {
        if let Some(nz) = from_db_id(r.member_id) {
            user_ids.insert(nz.get());
        }
        if let Some(nz) = r.linked_by.and_then(from_db_id) {
            user_ids.insert(nz.get());
        }
        if let Some(nz) = r.verified_by.and_then(from_db_id) {
            user_ids.insert(nz.get());
        }
        if let Some(nz) = r.revoked_by.and_then(from_db_id) {
            user_ids.insert(nz.get());
        }
    }
    let entities = resolve_guild_entities(state, guild_id, &user_ids, &HashSet::new()).await;
    rows.into_iter()
        .map(|r| AdminDonorLinkDto {
            id: r.id,
            member_name: entities.user_name(r.member_id),
            member_avatar_url: entities.user_avatar(r.member_id),
            member_id: r.member_id.to_string(),
            masked_email: r.masked_email,
            status: r.status,
            verification_method: r.verification_method,
            linked_by_name: r.linked_by.map(|id| entities.user_name(id)),
            linked_by: r.linked_by.map(|id| id.to_string()),
            verified_by_name: r.verified_by.map(|id| entities.user_name(id)),
            verified_by: r.verified_by.map(|id| id.to_string()),
            revoked_by_name: r.revoked_by.map(|id| entities.user_name(id)),
            revoked_by: r.revoked_by.map(|id| id.to_string()),
            revocation_reason: r.revocation_reason,
            linked_at: r.linked_at,
            verified_at: r.verified_at,
            revoked_at: r.revoked_at,
            role_synced_at: r.role_synced_at,
            updated_at: r.updated_at,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 1. Givebutter Webhook Ingress (HMAC-SHA256 authenticated; NO browser cookies/CSRF)
// ---------------------------------------------------------------------------

pub async fn receive_givebutter_webhook(
    State(state): State<AppState>,
    OptionalConnectInfo(peer_addr): OptionalConnectInfo,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<WebhookReceiveResponse>), ApiError> {
    let client_key = extract_client_rate_limit_key(&headers, peer_addr, &state.config);
    if state.check_webhook_rate_limit(&client_key).is_err() {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many webhook requests. Please retry shortly.",
        ));
    }

    let guild_id = state.primary_guild_id().await.ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "No primary Discord server is configured for Givebutter webhooks.",
        )
    })?;

    let Some(webhook_secret) = state
        .config
        .givebutter_webhook_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "GIVEBUTTER_WEBHOOK_SECRET is not configured.",
        ));
    };

    let Some(hash_secret) = state.config.valid_donation_hash_secret() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "DONATION_CLAIM_HASH_SECRET (min 32 chars) is not configured.",
        ));
    };

    let sig_header = headers
        .get("signature")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    if !verify_givebutter_signature(sig_header, webhook_secret) {
        // Never write PostgreSQL rows for unauthenticated invalid-signature requests;
        // track them via bounded in-memory counters + structured logs to prevent DB flooding.
        state.record_invalid_webhook_signature(guild_id);
        warn!(
            guild_id,
            client_key = %client_key,
            "Rejected Givebutter webhook with invalid signature"
        );
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "Invalid webhook signature.",
        ));
    }

    let parsed =
        parse_webhook_payload(&body).map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

    let idempotency_key = format!("givebutter:{}", parsed.event_id);

    if !is_supported_donation_webhook_event(&parsed.event_type) {
        let inserted = db::donations::record_webhook_event_if_new(
            &state.pool,
            guild_id,
            "givebutter",
            &idempotency_key,
            &parsed.event_type,
            None,
            "ignored",
            r#"{"reason":"unsupported_event_type"}"#,
        )
        .await
        .map_err(map_donation_error)?;

        let status = if inserted.is_some() {
            "ignored"
        } else {
            "duplicate"
        };
        return Ok((
            StatusCode::OK,
            Json(WebhookReceiveResponse {
                status,
                event_type: parsed.event_type,
                event_id: Some(parsed.event_id),
                roles_revoked: 0,
            }),
        ));
    }

    let tx_id_opt = parsed
        .transaction
        .as_ref()
        .map(|t| t.external_transaction_id.clone());

    let Some(event_row) = db::donations::record_webhook_event_if_new(
        &state.pool,
        guild_id,
        "givebutter",
        &idempotency_key,
        &parsed.event_type,
        tx_id_opt.as_deref(),
        "processing",
        r#"{"stage":"claimed"}"#,
    )
    .await
    .map_err(map_donation_error)?
    else {
        info!(
            guild_id,
            idempotency_key = %idempotency_key,
            "Skipped duplicate Givebutter webhook event"
        );
        return Ok((
            StatusCode::OK,
            Json(WebhookReceiveResponse {
                status: "duplicate",
                event_type: parsed.event_type,
                event_id: Some(parsed.event_id),
                roles_revoked: 0,
            }),
        ));
    };

    let Some(tx) = parsed.transaction else {
        let _ = db::donations::update_webhook_event_status(
            &state.pool,
            event_row.id,
            "failed",
            r#"{"reason":"missing_transaction_payload"}"#,
        )
        .await;
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Webhook donation event is missing transaction fields.",
        ));
    };

    let is_incremental_refund_delta = tx.is_incremental_refund_delta;
    let upsert_input = match tx.into_upsert_input(guild_id, "webhook", hash_secret) {
        Ok(inp) => inp,
        Err(err) => {
            let _ = db::donations::update_webhook_event_status(
                &state.pool,
                event_row.id,
                "failed",
                r#"{"reason":"hash_error"}"#,
            )
            .await;
            return Err(map_donation_error(err));
        }
    };

    let outcome = match db::donations::records::apply_webhook_donation_with_refund_id(
        &state.pool,
        event_row.id,
        &upsert_input,
        is_incremental_refund_delta,
        parsed.refund_id.as_deref(),
    )
    .await
    {
        Ok(o) => o,
        Err(err) => {
            let _ = db::donations::update_webhook_event_status(
                &state.pool,
                event_row.id,
                "failed",
                r#"{"reason":"db_upsert_failed"}"#,
            )
            .await;
            return Err(map_donation_error(err));
        }
    };

    let mut roles_revoked = 0i64;
    if !outcome.requires_refund_review
        && outcome.record.is_fully_refunded()
        && let Some(ref email_hash) = outcome.record.donor_email_hash
    {
        let settings = match db::donations::get_settings(
            &state.pool,
            guild_id,
            &state.config.givebutter_donation_url,
            state.config.supporter_role_id,
        )
        .await
        {
            Ok(s) => s,
            Err(err) => {
                let _ = db::donations::update_webhook_event_status(
                    &state.pool,
                    event_row.id,
                    "failed",
                    r#"{"reason":"settings_load_failed"}"#,
                )
                .await;
                return Err(map_donation_error(err));
            }
        };

        if settings.auto_revoke_on_refund {
            match db::donations::revoke_links_for_refunded_email(
                &state.pool,
                guild_id,
                email_hash,
                "Automatically revoked after full Givebutter refund/chargeback",
            )
            .await
            {
                Ok(revoked) => {
                    for (link, still_has_other_verified) in revoked {
                        let _ = db::donations::append_claim_audit_event(
                            &state.pool,
                            guild_id,
                            None,
                            from_db_id(link.member_id).map(|nz| nz.get()),
                            "donor_link.auto_revoked_refund",
                            Some(&link.donor_email_hash),
                            serde_json::json!({
                                "link_id": link.id,
                                "trigger": "webhook",
                                "transaction_id": outcome.record.external_transaction_id,
                                "still_has_other_verified": still_has_other_verified,
                            }),
                        )
                        .await;
                        if !still_has_other_verified && let Some(uid) = from_db_id(link.member_id) {
                            let removed_primary = revoke_supporter_role_and_notify(
                                &state,
                                guild_id,
                                uid.get(),
                                &settings,
                                "Auto-revoked after Givebutter refund webhook",
                                true,
                            )
                            .await;
                            let removed_others = revoke_supporter_role_across_participating_guilds(
                                &state,
                                uid.get(),
                                "Auto-revoked after Givebutter refund webhook",
                            )
                            .await;
                            if removed_primary || removed_others > 0 {
                                roles_revoked += 1;
                            }
                        }
                    }
                }
                Err(err) => {
                    warn!(error = %err, "Failed auto-revoking donor links on refund webhook");
                    let _ = db::donations::update_webhook_event_status(
                        &state.pool,
                        event_row.id,
                        "failed",
                        r#"{"reason":"refund_revoke_failed"}"#,
                    )
                    .await;
                    return Err(map_donation_error(err));
                }
            }
        }
    }

    let detail = serde_json::json!({
        "inserted": outcome.inserted,
        "status": outcome.record.status,
        "refunded": outcome.record.is_fully_refunded(),
        "roles_revoked": roles_revoked,
    })
    .to_string();
    db::donations::update_webhook_event_status(&state.pool, event_row.id, "processed", &detail)
        .await
        .map_err(map_donation_error)?;

    info!(
        guild_id,
        event_type = %parsed.event_type,
        tx_id = %outcome.record.external_transaction_id,
        roles_revoked,
        "Processed Givebutter webhook event"
    );

    Ok((
        StatusCode::OK,
        Json(WebhookReceiveResponse {
            status: "processed",
            event_type: parsed.event_type,
            event_id: Some(parsed.event_id),
            roles_revoked,
        }),
    ))
}

// ---------------------------------------------------------------------------
// 2. Member Self-Service Claim Flow (Discord OAuth-bound via MemberAuth)
// ---------------------------------------------------------------------------

pub async fn get_member_donation_status(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
) -> Result<Json<MemberDonationStatusResponse>, ApiError> {
    let guild_id = member.require_guild_id()?;
    let (gcfg, ledger_guild_id) = require_givebutter_eligible(&state, guild_id).await?;
    let member_uid = parse_snowflake(&member.user_id)
        .map(|nz| nz.get())
        .unwrap_or(0);

    let ledger_settings =
        load_ledger_donation_settings(&state, ledger_guild_id, guild_id, &gcfg).await?;

    let rows = if member_uid > 0 {
        db::donations::list_links_for_member(&state.pool, ledger_guild_id, member_uid)
            .await
            .map_err(map_donation_error)?
    } else {
        Vec::new()
    };

    let has_supporter_link = rows.iter().any(|r| r.status == "verified");
    let email_delivery_configured = state.config.donation_email_provider() != "unconfigured";
    let claim_ready = ledger_settings.self_service_claim_enabled
        && email_delivery_configured
        && state.config.valid_donation_hash_secret().is_some();

    let live_guild_name = if let Some(handle) = state.discord_handle().await {
        handle
            .cache
            .guild(GuildId::new(guild_id))
            .map(|g| g.name.to_string())
    } else {
        None
    };
    let guild_name = live_guild_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            gcfg.guild_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(str::to_string)
        .unwrap_or_else(|| format!("Server {guild_id}"));
    let organization_name = gcfg.effective_organization_name(&state.config);

    Ok(Json(MemberDonationStatusResponse {
        guild_id: guild_id.to_string(),
        guild_name,
        organization_name,
        donation_url: ledger_settings.donation_url,
        self_service_claim_enabled: ledger_settings.self_service_claim_enabled,
        claim_ready,
        email_delivery_configured,
        is_guild_member: member.is_guild_member,
        has_supporter_link,
        code_ttl_minutes: ledger_settings.code_ttl_minutes,
        links: rows.into_iter().map(MemberDonorLinkDto::from).collect(),
    }))
}

pub async fn request_member_donation_claim(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
    Json(req): Json<MemberClaimRequestPayload>,
) -> Result<(StatusCode, Json<MemberClaimRequestResponse>), ApiError> {
    let guild_id = member.require_guild_id()?;
    let (gcfg, ledger_guild_id) = require_givebutter_eligible(&state, guild_id).await?;
    if !member.is_guild_member {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "You must be a current member of the Discord server to claim the Supporter role.",
        ));
    }
    let member_uid = parse_snowflake(&member.user_id)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid member ID: {msg}")))?
        .get();

    // Enforce global self-service claim policy strictly from the Primary Guild ledger row.
    let settings = load_ledger_donation_settings(&state, ledger_guild_id, guild_id, &gcfg).await?;

    if !settings.self_service_claim_enabled {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Self-service Supporter claiming is currently disabled. Please open /ask-a-mod open in Discord for admin assistance.",
        ));
    }

    let Some(hash_secret) = state.config.valid_donation_hash_secret() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Donation claiming is not configured yet on this server. Please contact an administrator.",
        ));
    };

    if state.config.donation_email_provider() == "unconfigured" {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Verification email delivery is not configured yet. Please open /ask-a-mod open in Discord so an admin can link your donation.",
        ));
    }

    let normalized_email = normalize_email(&req.email).ok_or_else(|| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "Please enter a valid email address.",
        )
    })?;
    let email_hash =
        hash_donor_email(&normalized_email, hash_secret).map_err(map_donation_error)?;
    let masked = mask_email(&normalized_email);
    let source_hash =
        hash_source_id(&format!("member:{member_uid}"), hash_secret).map_err(map_donation_error)?;

    // Enforce global per-member and per-email_hash quotas BEFORE inserting a per-pair key
    // so attackers cannot churn arbitrary `(member, email_hash)` keys once rate-limited.
    let per_member_key = format!("req_member:{member_uid}");
    let per_email_key = format!("req_email:{email_hash}");
    let per_pair_key = format!("req:{member_uid}:{email_hash}");
    if state
        .check_donation_claim_rate_limit(&per_member_key, 10)
        .is_err()
        || state
            .check_donation_claim_rate_limit(&per_email_key, 10)
            .is_err()
        || state
            .check_donation_claim_rate_limit(&per_pair_key, 5)
            .is_err()
    {
        if state.should_write_rate_limit_audit(&format!("audit_req:{member_uid}")) {
            let _ = db::donations::append_claim_audit_event(
                &state.pool,
                ledger_guild_id,
                None,
                Some(member_uid),
                "claim.request.rate_limited",
                Some(&email_hash),
                serde_json::json!({}),
            )
            .await;
        }
        // Return identical generic 202 response to prevent email enumeration.
        return Ok((
            StatusCode::ACCEPTED,
            Json(MemberClaimRequestResponse {
                accepted: true,
                message: GENERIC_CLAIM_REQUEST_MSG.to_string(),
            }),
        ));
    }

    // Offload ledger lookup, cooldown-guarded Givebutter sync, challenge persistence, and
    // outbound email delivery to a background task so HTTP latency is uniform whether or not
    // the submitted email matches a donor (eliminating the timing side-channel).
    let bg_state = state.clone();
    let bg_hash_secret = hash_secret.to_string();
    state.spawn_tracked(async move {
        let mut has_qualifying = match db::donations::email_hash_has_qualifying_donation(
            &bg_state.pool,
            ledger_guild_id,
            &email_hash,
        )
        .await
        {
            Ok(v) => v,
            Err(err) => {
                warn!(guild_id = ledger_guild_id, error = %err, "Failed checking qualifying donation in claim worker");
                return;
            }
        };

        // If not in ledger yet and Givebutter API is configured, perform a bounded,
        // single-flight freshness sync (at most CLAIM_REFRESH_MAX_PAGES recent pages,
        // guild-wide CLAIM_REFRESH_COOLDOWN_SECS cooldown, zero #mod-log alert spam).
        if !has_qualifying
            && bg_state.config.givebutter_api_key.is_some()
            && maybe_run_claim_freshness_sync(&bg_state, ledger_guild_id).await
        {
            has_qualifying = db::donations::email_hash_has_qualifying_donation(
                &bg_state.pool,
                ledger_guild_id,
                &email_hash,
            )
            .await
            .unwrap_or(false);
        }

        if !has_qualifying {
            let _ = db::donations::append_claim_audit_event(
                &bg_state.pool,
                ledger_guild_id,
                None,
                Some(member_uid),
                "claim.request.challenge_skipped",
                Some(&email_hash),
                serde_json::json!({"reason": "no_qualifying_donation"}),
            )
            .await;
            return;
        }

        let code = generate_verification_code();
        let Ok(code_hash) = hash_claim_code(&email_hash, &code, &bg_hash_secret) else {
            warn!(
                guild_id = ledger_guild_id,
                "Failed hashing claim verification code in claim worker"
            );
            return;
        };

        let challenge = match db::donations::create_claim_challenge(
            &bg_state.pool,
            ledger_guild_id,
            member_uid,
            &email_hash,
            &masked,
            &source_hash,
            &code_hash,
            settings.code_ttl_minutes,
            settings.max_verify_attempts,
        )
        .await
        {
            Ok(ch) => ch,
            Err(err) => {
                warn!(guild_id = ledger_guild_id, error = %err, "Failed creating donation claim challenge");
                return;
            }
        };

        let _ = db::donations::append_claim_audit_event(
            &bg_state.pool,
            ledger_guild_id,
            Some(challenge.id),
            Some(member_uid),
            "claim.request.challenge_created",
            Some(&email_hash),
            serde_json::json!({}),
        )
        .await;

        match send_claim_verification_email(
            &bg_state,
            guild_id,
            &normalized_email,
            &code,
            settings.code_ttl_minutes,
        )
        .await
        {
            Ok(provider) => {
                let _ = db::donations::append_claim_audit_event(
                    &bg_state.pool,
                    ledger_guild_id,
                    Some(challenge.id),
                    Some(member_uid),
                    "claim.request.code_sent",
                    Some(&email_hash),
                    serde_json::json!({"provider": provider}),
                )
                .await;
            }
            Err(err) => {
                warn!(
                    guild_id = ledger_guild_id,
                    challenge_id = challenge.id,
                    error = %err,
                    "Donation claim verification email delivery failed"
                );
                let _ = db::donations::append_claim_audit_event(
                    &bg_state.pool,
                    ledger_guild_id,
                    Some(challenge.id),
                    Some(member_uid),
                    "claim.request.delivery_failed",
                    Some(&email_hash),
                    serde_json::json!({"reason": "delivery_error"}),
                )
                .await;
            }
        }
    });

    Ok((
        StatusCode::ACCEPTED,
        Json(MemberClaimRequestResponse {
            accepted: true,
            message: GENERIC_CLAIM_REQUEST_MSG.to_string(),
        }),
    ))
}

pub async fn verify_member_donation_claim(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
    Json(req): Json<MemberClaimVerifyPayload>,
) -> Result<(StatusCode, Json<MemberClaimVerifyResponse>), ApiError> {
    let guild_id = member.require_guild_id()?;
    let (gcfg, ledger_guild_id) = require_givebutter_eligible(&state, guild_id).await?;
    if !member.is_guild_member {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "You must be a current member of the Discord server to claim the Supporter role.",
        ));
    }
    let member_uid = parse_snowflake(&member.user_id)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid member ID: {msg}")))?
        .get();

    let ledger_settings =
        load_ledger_donation_settings(&state, ledger_guild_id, guild_id, &gcfg).await?;

    if !ledger_settings.self_service_claim_enabled {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Self-service Supporter claiming is currently disabled.",
        ));
    }

    let settings = load_guild_donation_settings(&state, guild_id, &gcfg).await?;

    let Some(hash_secret) = state.config.valid_donation_hash_secret() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Donation claiming is not configured yet on this server.",
        ));
    };

    let normalized_email = normalize_email(&req.email).ok_or_else(|| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "Please enter a valid email address.",
        )
    })?;
    let email_hash =
        hash_donor_email(&normalized_email, hash_secret).map_err(map_donation_error)?;
    let masked = mask_email(&normalized_email);

    let rate_key = format!("ver:{member_uid}");
    if state
        .check_donation_claim_rate_limit(&rate_key, 15)
        .is_err()
    {
        if state.should_write_rate_limit_audit(&format!("audit_ver:{member_uid}")) {
            let _ = db::donations::append_claim_audit_event(
                &state.pool,
                ledger_guild_id,
                None,
                Some(member_uid),
                "claim.verify.rate_limited",
                Some(&email_hash),
                serde_json::json!({}),
            )
            .await;
        }
        return Ok((
            StatusCode::TOO_MANY_REQUESTS,
            Json(MemberClaimVerifyResponse {
                verified: false,
                role_granted: false,
                masked_email: None,
                link_id: None,
                message: "Too many verification attempts. Please wait a bit before trying again."
                    .to_string(),
            }),
        ));
    }

    let expected_code_hash = normalize_verification_code(&req.code)
        .and_then(|c| hash_claim_code(&email_hash, &c, hash_secret).ok());

    let outcome = db::donations::attempt_verify_latest_challenge(
        &state.pool,
        ledger_guild_id,
        member_uid,
        &email_hash,
        expected_code_hash.as_deref(),
        Utc::now(),
    )
    .await
    .map_err(map_donation_error)?;

    let challenge = match outcome {
        ChallengeAttemptOutcome::Succeeded(ch) => ch,
        ChallengeAttemptOutcome::ChallengeMissing => {
            let _ = db::donations::append_claim_audit_event(
                &state.pool,
                ledger_guild_id,
                None,
                Some(member_uid),
                "claim.verify.challenge_missing",
                Some(&email_hash),
                serde_json::json!({}),
            )
            .await;
            return Ok((
                StatusCode::BAD_REQUEST,
                Json(MemberClaimVerifyResponse {
                    verified: false,
                    role_granted: false,
                    masked_email: None,
                    link_id: None,
                    message: GENERIC_CLAIM_VERIFY_FAIL_MSG.to_string(),
                }),
            ));
        }
        ChallengeAttemptOutcome::Replayed(ch) => {
            let _ = db::donations::append_claim_audit_event(
                &state.pool,
                ledger_guild_id,
                Some(ch.id),
                Some(member_uid),
                "claim.verify.replayed",
                Some(&email_hash),
                serde_json::json!({}),
            )
            .await;
            return Ok((
                StatusCode::BAD_REQUEST,
                Json(MemberClaimVerifyResponse {
                    verified: false,
                    role_granted: false,
                    masked_email: None,
                    link_id: None,
                    message: GENERIC_CLAIM_VERIFY_FAIL_MSG.to_string(),
                }),
            ));
        }
        ChallengeAttemptOutcome::Expired(ch) => {
            let _ = db::donations::append_claim_audit_event(
                &state.pool,
                ledger_guild_id,
                Some(ch.id),
                Some(member_uid),
                "claim.verify.expired",
                Some(&email_hash),
                serde_json::json!({}),
            )
            .await;
            return Ok((
                StatusCode::BAD_REQUEST,
                Json(MemberClaimVerifyResponse {
                    verified: false,
                    role_granted: false,
                    masked_email: None,
                    link_id: None,
                    message: GENERIC_CLAIM_VERIFY_FAIL_MSG.to_string(),
                }),
            ));
        }
        ChallengeAttemptOutcome::LockedOut(ch) => {
            let _ = db::donations::append_claim_audit_event(
                &state.pool,
                ledger_guild_id,
                Some(ch.id),
                Some(member_uid),
                "claim.verify.locked_out",
                Some(&email_hash),
                serde_json::json!({
                    "attempts_used": ch.attempts_used,
                    "max_attempts": ch.max_attempts,
                }),
            )
            .await;
            return Ok((
                StatusCode::BAD_REQUEST,
                Json(MemberClaimVerifyResponse {
                    verified: false,
                    role_granted: false,
                    masked_email: None,
                    link_id: None,
                    message: GENERIC_CLAIM_VERIFY_FAIL_MSG.to_string(),
                }),
            ));
        }
        ChallengeAttemptOutcome::InvalidCode(ch) => {
            let _ = db::donations::append_claim_audit_event(
                &state.pool,
                ledger_guild_id,
                Some(ch.id),
                Some(member_uid),
                "claim.verify.failed",
                Some(&email_hash),
                serde_json::json!({
                    "attempts_used": ch.attempts_used,
                    "max_attempts": ch.max_attempts,
                }),
            )
            .await;
            return Ok((
                StatusCode::BAD_REQUEST,
                Json(MemberClaimVerifyResponse {
                    verified: false,
                    role_granted: false,
                    masked_email: None,
                    link_id: None,
                    message: GENERIC_CLAIM_VERIFY_FAIL_MSG.to_string(),
                }),
            ));
        }
    };

    // Double-check qualifying donation still exists (guards against refund between request & verify).
    let still_qualifies = db::donations::email_hash_has_qualifying_donation(
        &state.pool,
        ledger_guild_id,
        &email_hash,
    )
    .await
    .map_err(map_donation_error)?;
    if !still_qualifies {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "No active non-refunded Givebutter donation matches that email right now.",
        ));
    }

    let link = db::donations::verify_self_service_link(
        &state.pool,
        ledger_guild_id,
        member_uid,
        &email_hash,
        &masked,
    )
    .await
    .map_err(map_donation_error)?;

    let local_granted = grant_supporter_role_and_notify(
        &state,
        guild_id,
        member_uid,
        link.id,
        &settings,
        "Self-service Givebutter Supporter claim verified",
    )
    .await;
    let extra_granted = grant_supporter_role_across_participating_guilds(
        &state,
        member_uid,
        "Self-service Givebutter Supporter claim verified",
    )
    .await;
    let role_granted = local_granted || extra_granted > 0;

    let _ = db::donations::append_claim_audit_event(
        &state.pool,
        ledger_guild_id,
        Some(challenge.id),
        Some(member_uid),
        "claim.verify.succeeded",
        Some(&email_hash),
        serde_json::json!({
            "link_id": link.id,
            "role_granted": role_granted,
        }),
    )
    .await;

    let org_name = gcfg.effective_organization_name(&state.config);
    let message = if role_granted {
        format!(
            "Donation verified! Your Discord Supporter role is now active. Thank you for supporting {org_name}!"
        )
    } else {
        "Donation verified and linked to your account! An admin will finish syncing the Supporter role shortly.".to_string()
    };

    Ok((
        StatusCode::OK,
        Json(MemberClaimVerifyResponse {
            verified: true,
            role_granted,
            masked_email: Some(link.masked_email),
            link_id: Some(link.id),
            message,
        }),
    ))
}

pub async fn unlink_my_donor_link(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
    Path(link_id): Path<i64>,
) -> Result<Json<MemberUnlinkResponse>, ApiError> {
    let guild_id = member.require_guild_id()?;
    let (gcfg, ledger_guild_id) = require_givebutter_eligible(&state, guild_id).await?;
    let member_uid = parse_snowflake(&member.user_id)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid member ID: {msg}")))?
        .get();

    let existing = db::donations::get_link_by_id(&state.pool, ledger_guild_id, link_id)
        .await
        .map_err(map_donation_error)?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Donor link not found."))?;

    if existing.member_id != member_uid as i64 {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "You can only unlink your own donor links.",
        ));
    }

    let (revoked, still_has_other) = db::donations::revoke_link_by_id(
        &state.pool,
        ledger_guild_id,
        link_id,
        member_uid,
        Some("Unlinked by member via self-service portal"),
    )
    .await
    .map_err(map_donation_error)?;

    let mut role_removed = false;
    if !still_has_other {
        let settings = load_guild_donation_settings(&state, guild_id, &gcfg).await?;

        let local_removed = revoke_supporter_role_and_notify(
            &state,
            guild_id,
            member_uid,
            &settings,
            "Member unlinked their Givebutter Supporter link",
            false,
        )
        .await;
        let extra_removed = revoke_supporter_role_across_participating_guilds(
            &state,
            member_uid,
            "Member unlinked their Givebutter Supporter link",
        )
        .await;
        role_removed = local_removed || extra_removed > 0;
    }

    let _ = db::donations::append_claim_audit_event(
        &state.pool,
        ledger_guild_id,
        None,
        Some(member_uid),
        "donor_link.member_unlinked",
        Some(&revoked.donor_email_hash),
        serde_json::json!({
            "link_id": revoked.id,
            "role_removed": role_removed,
        }),
    )
    .await;

    Ok(Json(MemberUnlinkResponse {
        ok: true,
        role_removed,
        message: if role_removed {
            "Donor link removed and Supporter role cleared.".to_string()
        } else {
            "Donor link removed.".to_string()
        },
    }))
}

// ---------------------------------------------------------------------------
// 3. Admin Dashboard APIs (AdminAuth RBAC)
// ---------------------------------------------------------------------------

pub async fn get_admin_donation_overview(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<AdminDonationOverviewResponse>, ApiError> {
    let guild_id = admin.require_guild_id()?;
    let (gcfg, ledger_guild_id) = require_givebutter_ledger_admin(&state, &admin, guild_id).await?;
    let mut stats = db::donations::get_overview_stats(&state.pool, ledger_guild_id)
        .await
        .map_err(map_donation_error)?;
    stats.failed_webhooks_24h = stats
        .failed_webhooks_24h
        .saturating_add(state.count_invalid_webhook_signatures_24h(ledger_guild_id));
    let settings = load_guild_donation_settings(&state, guild_id, &gcfg).await?;
    let runs = db::donations::list_reconciliation_runs(&state.pool, ledger_guild_id, 1)
        .await
        .map_err(map_donation_error)?;

    Ok(Json(AdminDonationOverviewResponse {
        stats,
        givebutter_api_configured: state.config.givebutter_api_key.is_some(),
        webhook_secret_configured: state.config.givebutter_webhook_secret.is_some(),
        hash_secret_configured: state.config.valid_donation_hash_secret().is_some(),
        email_provider: state.config.donation_email_provider(),
        supporter_role_id: settings.supporter_role_id.map(|id| id.to_string()),
        webhook_endpoint_url: webhook_endpoint_display_url(&state),
        public_claim_url: state.config.resolved_public_donate_claim_url(),
        donation_url: settings.donation_url,
        latest_run: runs.into_iter().next(),
    }))
}

pub async fn get_admin_donation_settings(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<DonationSettingsDto>, ApiError> {
    let guild_id = admin.require_guild_id()?;
    let (gcfg, ledger_guild_id) = require_givebutter_eligible(&state, guild_id).await?;
    let mut settings = load_guild_donation_settings(&state, guild_id, &gcfg).await?;
    if guild_id != ledger_guild_id {
        let ledger_settings =
            load_ledger_donation_settings(&state, ledger_guild_id, guild_id, &gcfg).await?;
        settings.donation_url = ledger_settings.donation_url;
        settings.self_service_claim_enabled = ledger_settings.self_service_claim_enabled;
        settings.auto_revoke_on_refund = ledger_settings.auto_revoke_on_refund;
        settings.code_ttl_minutes = ledger_settings.code_ttl_minutes;
        settings.max_verify_attempts = ledger_settings.max_verify_attempts;
    }
    Ok(Json(DonationSettingsDto::from(settings)))
}

pub async fn update_admin_donation_settings(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    Json(req): Json<UpdateDonationSettingsRequest>,
) -> Result<Json<DonationSettingsDto>, ApiError> {
    let guild_id = admin.require_guild_id()?;
    let (gcfg, ledger_guild_id) = require_givebutter_eligible(&state, guild_id).await?;
    let can_edit_shared_policy = gcfg.is_primary || admin.is_bot_owner;
    let supporter_role_id =
        parse_optional_snowflake(req.supporter_role_id.as_deref(), "supporter_role_id")?;
    let alert_channel_id =
        parse_optional_snowflake(req.alert_channel_id.as_deref(), "alert_channel_id")?;

    let prev_settings = load_guild_donation_settings(&state, guild_id, &gcfg).await?;
    let prev_supporter_role_id = prev_settings
        .supporter_role_id
        .and_then(from_db_id)
        .map(|nz| nz.get());
    let prev_alert_channel_id = prev_settings
        .alert_channel_id
        .and_then(from_db_id)
        .map(|nz| nz.get());

    let (
        effective_donation_url,
        effective_self_service,
        effective_auto_revoke,
        effective_code_ttl,
        effective_max_attempts,
    ) = if can_edit_shared_policy {
        (
            req.donation_url,
            req.self_service_claim_enabled,
            req.auto_revoke_on_refund,
            req.code_ttl_minutes,
            req.max_verify_attempts,
        )
    } else {
        let ledger_settings =
            load_ledger_donation_settings(&state, ledger_guild_id, guild_id, &gcfg).await?;
        let policy_changed = req.self_service_claim_enabled
            != ledger_settings.self_service_claim_enabled
            || req.auto_revoke_on_refund != ledger_settings.auto_revoke_on_refund
            || req.code_ttl_minutes != ledger_settings.code_ttl_minutes
            || req.max_verify_attempts != ledger_settings.max_verify_attempts
            || (!req.donation_url.trim().is_empty()
                && req.donation_url.trim() != ledger_settings.donation_url.trim());
        if policy_changed {
            return Err(ApiError::with_code(
                StatusCode::FORBIDDEN,
                "primary_guild_admin_required",
                "Shared Givebutter claim and refund policies can only be changed on the Primary Server (or by a Bot Owner). Secondary servers may update their local Supporter role, alert channel, and DM preference.",
            ));
        }
        (
            ledger_settings.donation_url,
            ledger_settings.self_service_claim_enabled,
            ledger_settings.auto_revoke_on_refund,
            ledger_settings.code_ttl_minutes,
            ledger_settings.max_verify_attempts,
        )
    };

    let splatted_role_id = gcfg.tomato_splatted_role_id;

    if let Some(rid) = supporter_role_id
        && is_reserved_supporter_role(guild_id, rid, &gcfg, splatted_role_id)
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "That role is reserved for @everyone, staff, onboarding, or Tomato Splatted. Pick a dedicated cosmetic Supporter role.",
        ));
    }

    if let Some(cid) = alert_channel_id
        && alert_channel_id != prev_alert_channel_id
    {
        validate_guild_channel_strict(
            &state,
            guild_id,
            cid,
            "Donation alert channel",
            AllowedChannelKinds::TextOrNews,
            false,
            false,
        )
        .await?;
    }

    let mut validated_supporter_role = false;
    if let Some(handle) = state.discord_handle().await
        && let Some(guild) = handle.cache.guild(GuildId::new(guild_id))
        && let Some(rid) = supporter_role_id
    {
        let bot_id = handle.cache.current_user().id;
        let Some(role) = guild.roles.get(&RoleId::new(rid)) else {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("Supporter role (`{rid}`) was not found in this Discord server."),
            ));
        };
        if let Err(reason) = validate_supporter_role(&guild, bot_id, role, &gcfg, splatted_role_id)
        {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, reason));
        }
        validated_supporter_role = true;
    }

    if supporter_role_id.is_some()
        && supporter_role_id != prev_supporter_role_id
        && !validated_supporter_role
    {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Discord bot is currently offline; reconnect the bot before changing the Supporter role so its permissions and hierarchy can be verified.",
        ));
    }

    let saved = db::donations::upsert_settings(
        &state.pool,
        guild_id,
        &DonationSettingsUpdate {
            enabled: req.enabled,
            donation_url: effective_donation_url,
            supporter_role_id,
            alert_channel_id,
            self_service_claim_enabled: effective_self_service,
            auto_revoke_on_refund: effective_auto_revoke,
            send_confirmation_dm: req.send_confirmation_dm,
            code_ttl_minutes: effective_code_ttl,
            max_verify_attempts: effective_max_attempts,
        },
    )
    .await
    .map_err(map_donation_error)?;

    let admin_uid = admin.user_id.parse::<u64>().unwrap_or(0);
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "donation_settings_update",
        None,
        None,
        admin_uid,
        &format!(
            "Updated Givebutter donation settings (enabled={}, self_service={}, auto_revoke_on_refund={})",
            saved.enabled, saved.self_service_claim_enabled, saved.auto_revoke_on_refund
        ),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &admin,
            guild_id,
            db::admin_audit::AuditCategory::Donations,
            "donations.settings_updated",
            "Updated Givebutter donation settings",
        )
        .target(
            db::admin_audit::AuditTargetType::Settings,
            guild_id,
            "Donation Settings",
        )
        .details(serde_json::json!({
            "enabled": saved.enabled,
            "self_service_claim_enabled": saved.self_service_claim_enabled,
            "auto_revoke_on_refund": saved.auto_revoke_on_refund,
            "send_confirmation_dm": saved.send_confirmation_dm,
        })),
    )
    .await;

    Ok(Json(DonationSettingsDto::from(saved)))
}

pub async fn list_admin_donor_links(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    Query(query): Query<AdminDonorLinksQuery>,
) -> Result<Json<AdminDonorLinksListResponse>, ApiError> {
    let guild_id = admin.require_guild_id()?;
    let (_, ledger_guild_id) = require_givebutter_ledger_admin(&state, &admin, guild_id).await?;
    let page = query.page.unwrap_or(1).clamp(1, 100_000);
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let offset = page.saturating_sub(1).saturating_mul(limit);

    let search_raw = query
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // If search is a valid snowflake, filter directly by exact member_id; otherwise collect
    // cached guild member IDs matching the username/display name and run SQL-backed pagination
    // across the full table (no 100-row ceiling).
    let direct_member_id = search_raw.and_then(|s| parse_snowflake(s).ok().map(|nz| nz.get()));

    if let Some(needle) = search_raw
        && direct_member_id.is_none()
    {
        let needle_lower = needle.to_ascii_lowercase();
        let candidate_member_ids: Vec<i64> = if let Some(handle) = state.discord_handle().await {
            handle
                .cache
                .guild(GuildId::new(guild_id))
                .map(|g| {
                    g.members
                        .iter()
                        .filter(|m| {
                            m.user.name.to_ascii_lowercase().contains(&needle_lower)
                                || m.display_name()
                                    .to_ascii_lowercase()
                                    .contains(&needle_lower)
                        })
                        .map(|m| m.user.id.get() as i64)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let list = db::donations::search_links_paginated(
            &state.pool,
            ledger_guild_id,
            query.status.as_deref(),
            &candidate_member_ids,
            needle,
            limit,
            offset,
        )
        .await
        .map_err(map_donation_error)?;

        let links = enrich_donor_links(&state, guild_id, list.links).await;
        return Ok(Json(AdminDonorLinksListResponse {
            links,
            total: list.total,
            page,
            limit,
        }));
    }

    let list = db::donations::list_links_paginated(
        &state.pool,
        ledger_guild_id,
        query.status.as_deref(),
        direct_member_id,
        limit,
        offset,
    )
    .await
    .map_err(map_donation_error)?;

    let links = enrich_donor_links(&state, guild_id, list.links).await;
    Ok(Json(AdminDonorLinksListResponse {
        links,
        total: list.total,
        page,
        limit,
    }))
}

pub async fn create_admin_donor_link(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    Json(req): Json<CreateAdminDonorLinkRequest>,
) -> Result<(StatusCode, Json<AdminDonorLinkMutationResponse>), ApiError> {
    let guild_id = admin.require_guild_id()?;
    let (gcfg, ledger_guild_id) = require_givebutter_ledger_admin(&state, &admin, guild_id).await?;
    let Some(hash_secret) = state.config.valid_donation_hash_secret() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "DONATION_CLAIM_HASH_SECRET (min 32 chars) must be configured before creating donor links.",
        ));
    };

    let member_uid = parse_snowflake(&req.member_id)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid member_id: {msg}")))?
        .get();
    let admin_uid = admin.user_id.parse::<u64>().unwrap_or(0);

    let result = db::donations::create_or_reactivate_admin_link(
        &state.pool,
        ledger_guild_id,
        member_uid,
        &req.donor_email,
        admin_uid,
        req.auto_verify,
        hash_secret,
    )
    .await
    .map_err(map_donation_error)?;

    let mut role_synced = false;
    if result.newly_verified {
        let settings = load_guild_donation_settings(&state, guild_id, &gcfg).await?;
        let reason = format!(
            "Admin ({}) verified donor link #{}",
            admin.username, result.link.id
        );
        let local_synced = grant_supporter_role_and_notify(
            &state,
            guild_id,
            member_uid,
            result.link.id,
            &settings,
            &reason,
        )
        .await;
        let extra_synced =
            grant_supporter_role_across_participating_guilds(&state, member_uid, &reason).await;
        role_synced = local_synced || extra_synced > 0;
    }

    let _ = db::donations::append_claim_audit_event(
        &state.pool,
        ledger_guild_id,
        None,
        Some(member_uid),
        if result.newly_verified {
            "donor_link.admin_created_verified"
        } else {
            "donor_link.admin_created"
        },
        Some(&result.link.donor_email_hash),
        serde_json::json!({
            "link_id": result.link.id,
            "admin_id": admin_uid.to_string(),
            "role_synced": role_synced,
        }),
    )
    .await;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "donor_link_create",
        Some(member_uid),
        None,
        admin_uid,
        &format!(
            "Linked donor ({}, status={}, role_synced={})",
            result.link.masked_email, result.link.status, role_synced
        ),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &admin,
            guild_id,
            db::admin_audit::AuditCategory::Donations,
            "donations.link_created",
            format!(
                "Created donor link #{} (status={}, role_synced={})",
                result.link.id, result.link.status, role_synced
            ),
        )
        .target(
            db::admin_audit::AuditTargetType::DonorLink,
            result.link.id,
            &result.link.masked_email,
        )
        .target_user_ref(member_uid)
        .details(serde_json::json!({
            "link_id": result.link.id,
            "masked_email": result.link.masked_email,
            "status": result.link.status,
            "role_synced": role_synced,
        })),
    )
    .await;

    let dto = enrich_donor_links(&state, guild_id, vec![result.link])
        .await
        .into_iter()
        .next()
        .expect("single enriched donor link");

    let status_code = if result.created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    let message = if result.newly_verified && role_synced {
        "Donor link verified and Discord Supporter role applied.".to_string()
    } else if result.newly_verified {
        "Donor link verified (configure a Supporter role in Settings to apply it in Discord)."
            .to_string()
    } else if result.created {
        "Pending donor link created.".to_string()
    } else {
        "Donor link updated.".to_string()
    };

    Ok((
        status_code,
        Json(AdminDonorLinkMutationResponse {
            link: dto,
            role_synced,
            message,
        }),
    ))
}

pub async fn verify_admin_donor_link(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    Path(link_id): Path<i64>,
) -> Result<Json<AdminDonorLinkMutationResponse>, ApiError> {
    let guild_id = admin.require_guild_id()?;
    let (gcfg, ledger_guild_id) = require_givebutter_ledger_admin(&state, &admin, guild_id).await?;
    let admin_uid = admin.user_id.parse::<u64>().unwrap_or(0);

    let (link, newly_verified) =
        db::donations::verify_link_by_id(&state.pool, ledger_guild_id, link_id, admin_uid)
            .await
            .map_err(map_donation_error)?;

    let settings = load_guild_donation_settings(&state, guild_id, &gcfg).await?;

    let role_synced = if let Some(member_uid) = from_db_id(link.member_id) {
        let reason = format!(
            "Admin ({}) verified donor link #{}",
            admin.username, link.id
        );
        let local_synced = grant_supporter_role_and_notify(
            &state,
            guild_id,
            member_uid.get(),
            link.id,
            &settings,
            &reason,
        )
        .await;
        let extra_synced =
            grant_supporter_role_across_participating_guilds(&state, member_uid.get(), &reason)
                .await;
        local_synced || extra_synced > 0
    } else {
        false
    };

    let _ = db::donations::append_claim_audit_event(
        &state.pool,
        ledger_guild_id,
        None,
        from_db_id(link.member_id).map(|nz| nz.get()),
        "donor_link.admin_verified",
        Some(&link.donor_email_hash),
        serde_json::json!({
            "link_id": link.id,
            "admin_id": admin_uid.to_string(),
            "role_synced": role_synced,
        }),
    )
    .await;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "donor_link_verify",
        from_db_id(link.member_id).map(|nz| nz.get()),
        None,
        admin_uid,
        &format!(
            "Verified donor link #{} ({}, role_synced={})",
            link.id, link.masked_email, role_synced
        ),
    )
    .await;
    let mut verify_entry = super::audit_log::staff_audit_entry(
        &admin,
        guild_id,
        db::admin_audit::AuditCategory::Donations,
        "donations.link_verified",
        format!(
            "Verified donor link #{} (role_synced={})",
            link.id, role_synced
        ),
    )
    .target(
        db::admin_audit::AuditTargetType::DonorLink,
        link.id,
        &link.masked_email,
    )
    .details(serde_json::json!({
        "link_id": link.id,
        "masked_email": link.masked_email,
        "role_synced": role_synced,
    }));
    if let Some(uid) = from_db_id(link.member_id).map(|nz| nz.get()) {
        verify_entry = verify_entry.target_user_ref(uid);
    }
    db::admin_audit::record(&state.pool, verify_entry).await;

    let dto = enrich_donor_links(&state, guild_id, vec![link])
        .await
        .into_iter()
        .next()
        .expect("single enriched donor link");

    let message = if role_synced {
        "Donor link verified and Discord Supporter role applied.".to_string()
    } else if newly_verified {
        "Donor link verified.".to_string()
    } else {
        "Donor link was already verified; Supporter role sync re-checked.".to_string()
    };

    Ok(Json(AdminDonorLinkMutationResponse {
        link: dto,
        role_synced,
        message,
    }))
}

pub async fn revoke_admin_donor_link(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    Path(link_id): Path<i64>,
    body: Option<Json<RevokeAdminDonorLinkRequest>>,
) -> Result<Json<AdminDonorLinkMutationResponse>, ApiError> {
    let guild_id = admin.require_guild_id()?;
    let (gcfg, ledger_guild_id) = require_givebutter_ledger_admin(&state, &admin, guild_id).await?;
    let admin_uid = admin.user_id.parse::<u64>().unwrap_or(0);
    let reason = body.and_then(|Json(b)| b.reason);

    let (link, still_has_other_verified) = db::donations::revoke_link_by_id(
        &state.pool,
        ledger_guild_id,
        link_id,
        admin_uid,
        reason.as_deref(),
    )
    .await
    .map_err(map_donation_error)?;

    let mut role_removed = false;
    if !still_has_other_verified && let Some(member_uid) = from_db_id(link.member_id) {
        let settings = load_guild_donation_settings(&state, guild_id, &gcfg).await?;
        let audit_reason = format!("Admin ({}) revoked donor link #{}", admin.username, link.id);
        let local_removed = revoke_supporter_role_and_notify(
            &state,
            guild_id,
            member_uid.get(),
            &settings,
            &audit_reason,
            false,
        )
        .await;
        let extra_removed = revoke_supporter_role_across_participating_guilds(
            &state,
            member_uid.get(),
            &audit_reason,
        )
        .await;
        role_removed = local_removed || extra_removed > 0;
    }

    let _ = db::donations::append_claim_audit_event(
        &state.pool,
        ledger_guild_id,
        None,
        from_db_id(link.member_id).map(|nz| nz.get()),
        "donor_link.admin_revoked",
        Some(&link.donor_email_hash),
        serde_json::json!({
            "link_id": link.id,
            "admin_id": admin_uid.to_string(),
            "role_removed": role_removed,
            "still_has_other_verified": still_has_other_verified,
        }),
    )
    .await;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "donor_link_revoke",
        from_db_id(link.member_id).map(|nz| nz.get()),
        None,
        admin_uid,
        &format!(
            "Revoked donor link #{} ({}, role_removed={})",
            link.id, link.masked_email, role_removed
        ),
    )
    .await;
    let mut revoke_entry = super::audit_log::staff_audit_entry(
        &admin,
        guild_id,
        db::admin_audit::AuditCategory::Donations,
        "donations.link_revoked",
        format!(
            "Revoked donor link #{} (role_removed={})",
            link.id, role_removed
        ),
    )
    .target(
        db::admin_audit::AuditTargetType::DonorLink,
        link.id,
        &link.masked_email,
    )
    .details(serde_json::json!({
        "link_id": link.id,
        "masked_email": link.masked_email,
        "role_removed": role_removed,
        "still_has_other_verified": still_has_other_verified,
    }));
    if let Some(uid) = from_db_id(link.member_id).map(|nz| nz.get()) {
        revoke_entry = revoke_entry.target_user_ref(uid);
    }
    db::admin_audit::record(&state.pool, revoke_entry).await;

    let dto = enrich_donor_links(&state, guild_id, vec![link])
        .await
        .into_iter()
        .next()
        .expect("single enriched donor link");

    let message = if role_removed {
        "Donor link revoked and Discord Supporter role removed.".to_string()
    } else if still_has_other_verified {
        "Donor link revoked (member still holds another verified link, so their Supporter role was kept).".to_string()
    } else {
        "Donor link revoked.".to_string()
    };

    Ok(Json(AdminDonorLinkMutationResponse {
        link: dto,
        role_synced: role_removed,
        message,
    }))
}

pub async fn list_admin_donation_webhooks(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    Query(query): Query<DonationsPaginationQuery>,
) -> Result<Json<AdminWebhookEventsResponse>, ApiError> {
    let guild_id = admin.require_guild_id()?;
    let (_, ledger_guild_id) = require_givebutter_ledger_admin(&state, &admin, guild_id).await?;
    let page = query.page.unwrap_or(1).clamp(1, 100_000);
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let offset = page.saturating_sub(1).saturating_mul(limit);

    let (events, total) =
        db::donations::list_webhook_events(&state.pool, ledger_guild_id, limit, offset)
            .await
            .map_err(map_donation_error)?;

    Ok(Json(AdminWebhookEventsResponse {
        events,
        total,
        page,
        limit,
    }))
}

pub async fn get_admin_donation_reconciliation(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    Query(query): Query<DonationsPaginationQuery>,
) -> Result<Json<AdminReconciliationOverviewResponse>, ApiError> {
    let guild_id = admin.require_guild_id()?;
    let (_, ledger_guild_id) = require_givebutter_ledger_admin(&state, &admin, guild_id).await?;
    let page = query.page.unwrap_or(1).clamp(1, 100_000);
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let offset = page.saturating_sub(1).saturating_mul(limit);

    let runs = db::donations::list_reconciliation_runs(&state.pool, ledger_guild_id, 20)
        .await
        .map_err(map_donation_error)?;
    let (records, total_records) =
        db::donations::list_recent_donation_records(&state.pool, ledger_guild_id, limit, offset)
            .await
            .map_err(map_donation_error)?;

    Ok(Json(AdminReconciliationOverviewResponse {
        runs,
        records: records
            .into_iter()
            .map(AdminDonationRecordDto::from)
            .collect(),
        total_records,
        page,
        limit,
    }))
}

pub async fn run_admin_donation_reconciliation(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<DonationReconciliationRunRow>, ApiError> {
    let guild_id = admin.require_guild_id()?;
    let (_, ledger_guild_id) = require_givebutter_ledger_admin(&state, &admin, guild_id).await?;
    let run = run_donation_reconciliation(&state, ledger_guild_id, "manual")
        .await
        .map_err(|msg| {
            error!(guild_id = ledger_guild_id, error = %msg, "Manual Givebutter reconciliation failed");
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Givebutter reconciliation failed. Check server logs for details.",
            )
        })?;

    let admin_uid = admin.user_id.parse::<u64>().unwrap_or(0);
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "donation_reconciliation_run",
        None,
        None,
        admin_uid,
        &format!(
            "Triggered Givebutter reconciliation (status={}, fetched={}, updated={}, roles_revoked={})",
            run.status, run.provider_count, run.drift_count, run.roles_revoked
        ),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &admin,
            guild_id,
            db::admin_audit::AuditCategory::Donations,
            "donations.reconciliation_run",
            format!(
                "Ran manual Givebutter reconciliation (status={})",
                run.status
            ),
        )
        .target(
            db::admin_audit::AuditTargetType::Guild,
            guild_id,
            "Donation Reconciliation",
        )
        .details(serde_json::json!({
            "run_id": run.id,
            "status": run.status,
            "provider_count": run.provider_count,
            "drift_count": run.drift_count,
            "roles_revoked": run.roles_revoked,
        })),
    )
    .await;

    Ok(Json(run))
}

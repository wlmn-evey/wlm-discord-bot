use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use serde::{Deserialize, Serialize};
use tracing::error;

use crate::api::auth::{AdminAuth, ApiError, MemberAuth, SESSION_COOKIE_NAME};
use crate::db;
use crate::db::privacy::{
    self, CONSENT_TYPES, DSR_TYPE_METADATA, DsrArchiveRow, DsrRow, ErasureSummary,
    OPT_OUT_PERSISTENCE_NOTICE, PrivacyConsentRow, PrivacyError, PrivacySettingsRow,
    PrivacySettingsUpdate, ProcessingRestrictionRow, RESTRICTION_TYPES, RetentionRunReport,
    consent_label, dsr_type_label, mask_discord_id, restriction_label,
};
use crate::serde_snowflake::{from_db_id, parse_snowflake};
use crate::state::AppState;

fn map_privacy_error(err: PrivacyError) -> ApiError {
    match err {
        PrivacyError::Validation(msg) => {
            ApiError::with_code(StatusCode::BAD_REQUEST, "validation", msg)
        }
        PrivacyError::NotFound(msg) => ApiError::with_code(StatusCode::NOT_FOUND, "not_found", msg),
        PrivacyError::Forbidden(msg) => {
            ApiError::with_code(StatusCode::FORBIDDEN, "forbidden", msg)
        }
        PrivacyError::Conflict(msg) => ApiError::with_code(StatusCode::CONFLICT, "conflict", msg),
        PrivacyError::Database(msg) => super::internal_db_error("privacy", msg),
    }
}

fn require_guild_id(state: &AppState) -> Result<u64, ApiError> {
    state.config.guild_id.ok_or_else(|| {
        ApiError::with_code(
            StatusCode::SERVICE_UNAVAILABLE,
            "guild_not_configured",
            "GUILD_ID is not configured.",
        )
    })
}

fn extract_client_rate_limit_key(headers: &HeaderMap) -> String {
    // Use the right-most proxy hop if present (single trusted reverse proxy) or fall back to user-agent.
    if let Some(xff) = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next_back())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return format!("ip:{xff}");
    }
    if let Some(real_ip) = headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return format!("ip:{real_ip}");
    }
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("unknown");
    format!("ua:{}", &ua[..ua.len().min(80)])
}

fn build_export_download(
    export: &privacy::MemberDataExport,
    format: Option<&str>,
    filename_prefix: &str,
) -> Result<Response, ApiError> {
    let fmt = format
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "json".to_string());

    match fmt.as_str() {
        "csv" => {
            let csv = privacy::render_member_export_csv(export);
            let mut resp = (StatusCode::OK, csv).into_response();
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/csv; charset=utf-8"),
            );
            if let Ok(cd) =
                HeaderValue::from_str(&format!("attachment; filename=\"{filename_prefix}.csv\""))
            {
                resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
            }
            Ok(resp)
        }
        "json" => {
            let body = serde_json::to_vec_pretty(export).map_err(|err| {
                error!(error = %err, "Failed to serialize member data export");
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to generate export.",
                )
            })?;
            let mut resp = (StatusCode::OK, body).into_response();
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json; charset=utf-8"),
            );
            if let Ok(cd) =
                HeaderValue::from_str(&format!("attachment; filename=\"{filename_prefix}.json\""))
            {
                resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
            }
            Ok(resp)
        }
        _ => Err(ApiError::with_code(
            StatusCode::BAD_REQUEST,
            "validation",
            "Format must be `json` or `csv`.",
        )),
    }
}

// ── Public (Unauthenticated) Privacy Policy & DSR Form API ──────────────────

#[derive(Debug, Serialize)]
pub struct PublicPrivacyPolicySection {
    pub heading: &'static str,
    pub body: &'static str,
}

#[derive(Debug, Serialize)]
pub struct PublicPrivacyPolicyResponse {
    pub version: &'static str,
    pub effective_date: &'static str,
    pub organization: &'static str,
    pub summary: &'static str,
    pub sections: Vec<PublicPrivacyPolicySection>,
    pub opt_out_persistence_notice: &'static str,
}

pub async fn get_public_privacy_policy() -> Json<PublicPrivacyPolicyResponse> {
    Json(PublicPrivacyPolicyResponse {
        version: "1.0",
        effective_date: "2026-12-01",
        organization: "Wanna Learn More Network (WLMN)",
        summary: "We collect only the minimum Discord activity and community data needed to run a safe, welcoming learning space — and you stay in control of your data at all times.",
        sections: vec![
            PublicPrivacyPolicySection {
                heading: "What Data We Store",
                body: "We store your Discord user ID alongside server participation data you create or trigger: onboarding approval status, Welcome Wagon message counts, XP and level totals, Tomato Game stats and bag inventory, Community Q&A questions/answers/votes, Suggestions, Ask a Mod thread transcripts, and moderation safety records.",
            },
            PublicPrivacyPolicySection {
                heading: "How We Protect Your Identity",
                body: "Community Q&A questions, answers, and Suggestions are anonymous publicly by default unless you choose to display your name. Public read-only APIs never expose raw Discord user IDs or internal moderator notes.",
            },
            PublicPrivacyPolicySection {
                heading: "Your Choices & Controls",
                body: "You can pause future collection for XP tracking, games, or Q&A at any time using /privacy opt-out in Discord or Privacy Settings on the web. You can also download a full copy of your data in JSON or CSV format, or request deletion of your personal data.",
            },
            PublicPrivacyPolicySection {
                heading: "How Deletion Works",
                body: "When you request deletion, we hard-delete your personal progression, game state, votes, preferences, and active sessions, and redact & anonymize text in community Q&A, Suggestions, and Ask a Mod threads. Safety warnings and moderation audit logs are retained where necessary for community safety and legal accountability.",
            },
            PublicPrivacyPolicySection {
                heading: "Retention & Response Times",
                body: "We respond to all formal data rights requests within 30 days. Completed data requests are archived with one-way hashed identifiers (no plaintext user IDs) after the retention window so we can prove compliance without keeping unnecessary personal details.",
            },
        ],
        opt_out_persistence_notice: OPT_OUT_PERSISTENCE_NOTICE,
    })
}

#[derive(Debug, Serialize)]
pub struct PublicDsrTypeOptionDto {
    pub value: &'static str,
    pub label: &'static str,
    pub description: &'static str,
}

#[derive(Debug, Serialize)]
pub struct PublicDsrSchemaResponse {
    pub title: &'static str,
    pub intro: &'static str,
    pub response_window_days: u32,
    pub request_types: Vec<PublicDsrTypeOptionDto>,
    pub opt_out_persistence_notice: &'static str,
}

pub async fn get_public_dsr_schema() -> Json<PublicDsrSchemaResponse> {
    let request_types = DSR_TYPE_METADATA
        .iter()
        .map(|&(value, label, description)| PublicDsrTypeOptionDto {
            value,
            label,
            description,
        })
        .collect();
    Json(PublicDsrSchemaResponse {
        title: "Submit a Data Rights Request",
        intro: "Use this form to ask for a copy of your data, request deletion, correct something we have wrong, or pause how we use your data — no login required.",
        response_window_days: 30,
        request_types,
        opt_out_persistence_notice: OPT_OUT_PERSISTENCE_NOTICE,
    })
}

#[derive(Debug, Deserialize)]
pub struct PublicDsrSubmitRequest {
    pub discord_user_id: String,
    pub discord_username: Option<String>,
    pub request_type: String,
    pub notes: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PublicDsrSubmitResponse {
    pub received: bool,
    pub message: String,
}

pub async fn submit_public_dsr(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<PublicDsrSubmitRequest>,
) -> Result<(StatusCode, Json<PublicDsrSubmitResponse>), ApiError> {
    let guild_id = require_guild_id(&state)?;
    let client_key = extract_client_rate_limit_key(&headers);
    if !state.check_public_dsr_rate_limit(&client_key) {
        return Err(ApiError::with_code(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "Too many requests from this network. Please wait an hour before submitting another request.",
        ));
    }

    let uid = parse_snowflake(payload.discord_user_id.trim())
        .map_err(|_| {
            ApiError::with_code(
                StatusCode::BAD_REQUEST,
                "validation",
                "Please enter a valid Discord User ID (17–20 digits).",
            )
        })?
        .get();

    // Idempotent insert: returns the exact same 201 generic confirmation whether new or duplicate
    // so an attacker cannot probe which Discord IDs have active requests.
    let _ = privacy::submit_dsr(
        &state.pool,
        guild_id,
        uid,
        payload.discord_username.as_deref(),
        &payload.request_type,
        payload.notes.as_deref(),
    )
    .await
    .map_err(map_privacy_error)?;

    Ok((
        StatusCode::CREATED,
        Json(PublicDsrSubmitResponse {
            received: true,
            message: "Your request has been received. Our team will verify your identity and respond within 30 days.".to_string(),
        }),
    ))
}

// ── Authenticated Member Self-Service Privacy Endpoints ─────────────────────

#[derive(Debug, Serialize)]
pub struct PrivacyOptionDto {
    pub key: &'static str,
    pub label: &'static str,
    pub active: bool,
}

#[derive(Debug, Serialize)]
pub struct MemberPrivacyStateResponse {
    pub user_id: String,
    pub restrictions: Vec<ProcessingRestrictionRow>,
    pub restriction_options: Vec<PrivacyOptionDto>,
    pub consents: Vec<PrivacyConsentRow>,
    pub consent_options: Vec<PrivacyOptionDto>,
    pub opt_out_persistence_notice: &'static str,
}

fn require_real_member_id(user_id: &str) -> Result<u64, ApiError> {
    let uid = user_id.parse::<u64>().unwrap_or(0);
    if uid == 0 {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "member_identity_required",
            "Sign in with a real Discord account to manage personal privacy settings.",
        ));
    }
    Ok(uid)
}

pub async fn get_member_privacy_state(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
) -> Result<Json<MemberPrivacyStateResponse>, ApiError> {
    let uid = require_real_member_id(&member.user_id)?;
    let restrictions = privacy::list_active_restrictions(&state.pool, uid)
        .await
        .map_err(map_privacy_error)?;
    let consents = privacy::list_active_consents(&state.pool, uid)
        .await
        .map_err(map_privacy_error)?;

    let restriction_options = RESTRICTION_TYPES
        .iter()
        .map(|&(key, label)| PrivacyOptionDto {
            key,
            label,
            active: restrictions.iter().any(|r| r.restriction_type == key),
        })
        .collect();
    let consent_options = CONSENT_TYPES
        .iter()
        .map(|&(key, label)| PrivacyOptionDto {
            key,
            label,
            active: consents.iter().any(|c| c.consent_type == key),
        })
        .collect();

    Ok(Json(MemberPrivacyStateResponse {
        user_id: member.user_id,
        restrictions,
        restriction_options,
        consents,
        consent_options,
        opt_out_persistence_notice: OPT_OUT_PERSISTENCE_NOTICE,
    }))
}

#[derive(Debug, Deserialize, Default)]
pub struct ExportFormatQuery {
    pub format: Option<String>,
}

pub async fn export_my_data(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
    Query(query): Query<ExportFormatQuery>,
) -> Result<Response, ApiError> {
    let uid = require_real_member_id(&member.user_id)?;
    let export = privacy::export_member_data(&state.pool, uid)
        .await
        .map_err(map_privacy_error)?;
    build_export_download(&export, query.format.as_deref(), "wlm-my-data")
}

#[derive(Debug, Deserialize)]
pub struct MemberSelfDeleteRequest {
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Serialize)]
pub struct MemberSelfDeleteResponse {
    pub deleted: bool,
    pub summary: ErasureSummary,
}

pub async fn delete_my_data(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
    plain_jar: CookieJar,
    Json(payload): Json<MemberSelfDeleteRequest>,
) -> Result<(CookieJar, Json<MemberSelfDeleteResponse>), ApiError> {
    let uid = require_real_member_id(&member.user_id)?;
    if !payload.confirm {
        let preview = privacy::preview_member_erasure(&state.pool, uid)
            .await
            .map_err(map_privacy_error)?;
        return Ok((
            plain_jar,
            Json(MemberSelfDeleteResponse {
                deleted: false,
                summary: preview,
            }),
        ));
    }

    let summary = privacy::execute_member_erasure(&state.pool, uid)
        .await
        .map_err(map_privacy_error)?;

    // Self-service audit entry is fail-open because erasure has already committed.
    if let Some(gid) = state.config.guild_id {
        let _ = db::moderation::record_action(
            &state.pool,
            gid,
            "privacy_self_erasure",
            Some(uid),
            None,
            uid,
            &format!(
                "Self-service erasure completed (deleted={}, anonymized={}, exempt={})",
                summary.total_deleted, summary.total_anonymized, summary.total_exempt
            ),
        )
        .await;
    }

    let secure_cookie = state
        .config
        .discord_redirect_uri
        .as_deref()
        .is_some_and(|u| u.starts_with("https://"));
    let mut removal = axum_extra::extract::cookie::Cookie::new(SESSION_COOKIE_NAME, "");
    removal.set_path("/");
    removal.set_http_only(true);
    removal.set_same_site(axum_extra::extract::cookie::SameSite::Lax);
    removal.set_secure(secure_cookie);
    removal.make_removal();

    Ok((
        plain_jar.add(removal),
        Json(MemberSelfDeleteResponse {
            deleted: true,
            summary,
        }),
    ))
}

#[derive(Debug, Deserialize)]
pub struct MemberRestrictionRequest {
    pub restriction_type: String,
    pub reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct MemberRestrictionMutationResponse {
    pub restriction: ProcessingRestrictionRow,
    pub label: String,
    pub created: bool,
    pub persistence_notice: &'static str,
}

pub async fn add_my_restriction(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
    Json(payload): Json<MemberRestrictionRequest>,
) -> Result<(StatusCode, Json<MemberRestrictionMutationResponse>), ApiError> {
    let uid = require_real_member_id(&member.user_id)?;
    let (row, created) = privacy::add_restriction(
        &state.pool,
        uid,
        &payload.restriction_type,
        payload.reason.as_deref(),
    )
    .await
    .map_err(map_privacy_error)?;
    let label = restriction_label(&row.restriction_type)
        .unwrap_or("Feature")
        .to_string();
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(MemberRestrictionMutationResponse {
            restriction: row,
            label,
            created,
            persistence_notice: OPT_OUT_PERSISTENCE_NOTICE,
        }),
    ))
}

pub async fn lift_my_restriction(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
    Path(restriction_type): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let uid = require_real_member_id(&member.user_id)?;
    let lifted = privacy::lift_restriction(&state.pool, uid, &restriction_type, uid)
        .await
        .map_err(map_privacy_error)?;
    Ok(Json(serde_json::json!({
        "lifted": lifted,
        "restriction_type": restriction_type,
        "label": restriction_label(&restriction_type).unwrap_or("Feature")
    })))
}

#[derive(Debug, Deserialize)]
pub struct MemberConsentRequest {
    pub consent_type: String,
}

pub async fn grant_my_consent(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
    Json(payload): Json<MemberConsentRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let uid = require_real_member_id(&member.user_id)?;
    let (row, created) =
        privacy::grant_consent(&state.pool, uid, &payload.consent_type, "web_dashboard")
            .await
            .map_err(map_privacy_error)?;
    let label = consent_label(&row.consent_type).unwrap_or("Consent");
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(serde_json::json!({
            "consent": row,
            "label": label,
            "created": created
        })),
    ))
}

pub async fn revoke_my_consent(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
    Path(consent_type): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let uid = require_real_member_id(&member.user_id)?;
    let revoked = privacy::revoke_consent(&state.pool, uid, &consent_type)
        .await
        .map_err(map_privacy_error)?;
    Ok(Json(serde_json::json!({
        "revoked": revoked,
        "consent_type": consent_type,
        "label": consent_label(&consent_type).unwrap_or("Consent")
    })))
}

// ── Admin Privacy & DSR Queue Endpoints (`AdminAuth`) ───────────────────────

#[derive(Debug, Serialize)]
pub struct AdminDsrListItemDto {
    pub id: i64,
    pub masked_user_id: String,
    pub discord_username: Option<String>,
    pub request_type: String,
    pub request_type_label: &'static str,
    pub status: String,
    pub identity_verified: bool,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: Option<String>,
}

impl From<DsrRow> for AdminDsrListItemDto {
    fn from(r: DsrRow) -> Self {
        let label = dsr_type_label(&r.request_type).unwrap_or("Data request");
        Self {
            id: r.id,
            masked_user_id: mask_discord_id(r.discord_user_id),
            discord_username: r.discord_username,
            request_type: r.request_type,
            request_type_label: label,
            status: r.status,
            identity_verified: r.identity_verified,
            created_at: r.created_at,
            updated_at: r.updated_at,
            completed_at: r.completed_at,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct AdminDsrListResponse {
    pub requests: Vec<AdminDsrListItemDto>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Deserialize, Default)]
pub struct AdminDsrListQuery {
    pub status: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

pub async fn list_admin_dsrs(
    AdminAuth(_admin): AdminAuth,
    State(state): State<AppState>,
    Query(query): Query<AdminDsrListQuery>,
) -> Result<Json<AdminDsrListResponse>, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);
    let (rows, total) = privacy::list_dsrs(
        &state.pool,
        guild_id,
        query.status.as_deref(),
        limit,
        offset,
    )
    .await
    .map_err(map_privacy_error)?;

    Ok(Json(AdminDsrListResponse {
        requests: rows.into_iter().map(AdminDsrListItemDto::from).collect(),
        total,
        limit,
        offset,
    }))
}

#[derive(Debug, Serialize)]
pub struct AdminDsrDetailResponse {
    #[serde(flatten)]
    pub request: DsrRow,
    pub request_type_label: &'static str,
}

pub async fn get_admin_dsr_detail(
    AdminAuth(_admin): AdminAuth,
    State(state): State<AppState>,
    Path(dsr_id): Path<i64>,
) -> Result<Json<AdminDsrDetailResponse>, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let row = privacy::get_dsr(&state.pool, guild_id, dsr_id)
        .await
        .map_err(map_privacy_error)?
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::NOT_FOUND,
                "not_found",
                "Data request not found.",
            )
        })?;
    let label = dsr_type_label(&row.request_type).unwrap_or("Data request");
    Ok(Json(AdminDsrDetailResponse {
        request: row,
        request_type_label: label,
    }))
}

pub async fn verify_admin_dsr_identity(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    Path(dsr_id): Path<i64>,
) -> Result<Json<AdminDsrDetailResponse>, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let admin_id = admin.user_id.parse::<u64>().unwrap_or(0);
    let updated = privacy::verify_dsr_identity(&state.pool, guild_id, dsr_id, admin_id)
        .await
        .map_err(map_privacy_error)?;

    // Fail-closed GDPR accountability audit write
    db::moderation::record_action(
        &state.pool,
        guild_id,
        "privacy_dsr_verify_identity",
        from_db_id(updated.discord_user_id).map(|n| n.get()),
        None,
        admin_id,
        &format!("Verified identity for DSR #{dsr_id}"),
    )
    .await
    .map_err(|err| {
        error!(error = %err, dsr_id, "Fail-closed: failed to write DSR verification audit log");
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Audit logging failed; verification state requires review.",
        )
    })?;

    let label = dsr_type_label(&updated.request_type).unwrap_or("Data request");
    Ok(Json(AdminDsrDetailResponse {
        request: updated,
        request_type_label: label,
    }))
}

pub async fn export_admin_dsr_data(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    Path(dsr_id): Path<i64>,
    Query(query): Query<ExportFormatQuery>,
) -> Result<Response, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let admin_id = admin.user_id.parse::<u64>().unwrap_or(0);
    let row = privacy::get_dsr(&state.pool, guild_id, dsr_id)
        .await
        .map_err(map_privacy_error)?
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::NOT_FOUND,
                "not_found",
                "Data request not found.",
            )
        })?;

    if !row.identity_verified {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "identity_not_verified",
            "Verify the requester's identity before exporting their data.",
        ));
    }

    let uid = from_db_id(row.discord_user_id)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "Invalid subject Discord user ID."))?
        .get();

    // Fail-closed audit write BEFORE flushing personal data to client
    db::moderation::record_action(
        &state.pool,
        guild_id,
        "privacy_dsr_export",
        Some(uid),
        None,
        admin_id,
        &format!(
            "Exported data for verified DSR #{dsr_id} (format={})",
            query.format.as_deref().unwrap_or("json")
        ),
    )
    .await
    .map_err(|err| {
        error!(error = %err, dsr_id, "Fail-closed: failed to write DSR export audit log");
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Audit log write failed; export aborted.",
        )
    })?;

    let export = privacy::export_member_data(&state.pool, uid)
        .await
        .map_err(map_privacy_error)?;
    build_export_download(
        &export,
        query.format.as_deref(),
        &format!("wlm-dsr-{dsr_id}-export"),
    )
}

#[derive(Debug, Deserialize, Default)]
pub struct ExecuteErasureQuery {
    pub confirm: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct ExecuteDsrErasureResponse {
    pub executed: bool,
    pub dsr_id: i64,
    pub summary: ErasureSummary,
}

pub async fn execute_admin_dsr_erasure(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    Path(dsr_id): Path<i64>,
    Query(query): Query<ExecuteErasureQuery>,
) -> Result<Json<ExecuteDsrErasureResponse>, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let admin_id = admin.user_id.parse::<u64>().unwrap_or(0);
    let row = privacy::get_dsr(&state.pool, guild_id, dsr_id)
        .await
        .map_err(map_privacy_error)?
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::NOT_FOUND,
                "not_found",
                "Data request not found.",
            )
        })?;

    if row.request_type != "erasure" {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "not_erasure_request",
            "Only erasure requests can be executed through the erasure workflow.",
        ));
    }
    if matches!(row.status.as_str(), "completed" | "rejected") {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "already_finalized",
            "This erasure request has already been finalized.",
        ));
    }
    if !row.identity_verified {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "identity_not_verified",
            "Verify the requester's identity before previewing or executing erasure.",
        ));
    }

    let uid = from_db_id(row.discord_user_id)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "Invalid subject Discord user ID."))?
        .get();

    if !query.confirm.unwrap_or(false) {
        let preview = privacy::preview_member_erasure(&state.pool, uid)
            .await
            .map_err(map_privacy_error)?;
        return Ok(Json(ExecuteDsrErasureResponse {
            executed: false,
            dsr_id,
            summary: preview,
        }));
    }

    let summary = privacy::execute_member_erasure(&state.pool, uid)
        .await
        .map_err(map_privacy_error)?;

    let summary_note = format!(
        "Executed platform-wide erasure (deleted={}, anonymized={}, exempt={}).",
        summary.total_deleted, summary.total_anonymized, summary.total_exempt
    );
    let _ = privacy::dsr::mark_erasure_dsr_completed(
        &state.pool,
        guild_id,
        dsr_id,
        admin_id,
        &summary_note,
    )
    .await
    .map_err(map_privacy_error)?;

    // Fail-closed GDPR accountability audit write
    db::moderation::record_action(
        &state.pool,
        guild_id,
        "privacy_dsr_erasure_executed",
        Some(uid),
        None,
        admin_id,
        &format!("DSR #{dsr_id}: {summary_note}"),
    )
    .await
    .map_err(|err| {
        error!(error = %err, dsr_id, "Fail-closed: failed to write DSR erasure audit log");
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Erasure ran, but audit log write failed.",
        )
    })?;

    Ok(Json(ExecuteDsrErasureResponse {
        executed: true,
        dsr_id,
        summary,
    }))
}

#[derive(Debug, Deserialize)]
pub struct UpdateAdminDsrRequest {
    pub status: Option<String>,
    pub admin_notes: Option<String>,
}

pub async fn update_admin_dsr(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    Path(dsr_id): Path<i64>,
    Json(payload): Json<UpdateAdminDsrRequest>,
) -> Result<Json<AdminDsrDetailResponse>, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let admin_id = admin.user_id.parse::<u64>().unwrap_or(0);
    let updated = privacy::update_dsr(
        &state.pool,
        guild_id,
        dsr_id,
        admin_id,
        payload.status.as_deref(),
        payload.admin_notes.as_deref(),
    )
    .await
    .map_err(map_privacy_error)?;

    // Audit records that status/notes changed without copying note text into the audit log
    db::moderation::record_action(
        &state.pool,
        guild_id,
        "privacy_dsr_updated",
        from_db_id(updated.discord_user_id).map(|n| n.get()),
        None,
        admin_id,
        &format!("Updated DSR #{dsr_id} (status={})", updated.status),
    )
    .await
    .map_err(|err| {
        error!(error = %err, dsr_id, "Fail-closed: failed to write DSR update audit log");
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Audit log write failed.")
    })?;

    let label = dsr_type_label(&updated.request_type).unwrap_or("Data request");
    Ok(Json(AdminDsrDetailResponse {
        request: updated,
        request_type_label: label,
    }))
}

#[derive(Debug, Serialize)]
pub struct AdminDsrArchiveResponse {
    pub entries: Vec<DsrArchiveRow>,
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

pub async fn list_admin_dsr_archive(
    AdminAuth(_admin): AdminAuth,
    State(state): State<AppState>,
    Query(query): Query<AdminDsrListQuery>,
) -> Result<Json<AdminDsrArchiveResponse>, ApiError> {
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);
    let (entries, total) = privacy::list_dsr_archive(&state.pool, limit, offset)
        .await
        .map_err(map_privacy_error)?;
    Ok(Json(AdminDsrArchiveResponse {
        entries,
        total,
        limit,
        offset,
    }))
}

pub async fn get_admin_privacy_settings(
    AdminAuth(_admin): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<PrivacySettingsRow>, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let mut row = privacy::get_privacy_settings(&state.pool, guild_id)
        .await
        .map_err(map_privacy_error)?;
    if row.public_dsr_url.is_none() {
        row.public_dsr_url = state.config.public_dsr_form_url.clone();
    }
    Ok(Json(row))
}

#[derive(Debug, Deserialize)]
pub struct UpdatePrivacySettingsRequest {
    pub public_dsr_url: Option<String>,
    pub retention_days: i64,
    pub dsr_archive_days: i64,
}

pub async fn update_admin_privacy_settings(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpdatePrivacySettingsRequest>,
) -> Result<Json<PrivacySettingsRow>, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let admin_id = admin.user_id.parse::<u64>().unwrap_or(0);
    let updated = privacy::upsert_privacy_settings(
        &state.pool,
        guild_id,
        &PrivacySettingsUpdate {
            public_dsr_url: payload.public_dsr_url,
            retention_days: payload.retention_days,
            dsr_archive_days: payload.dsr_archive_days,
        },
    )
    .await
    .map_err(map_privacy_error)?;

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "privacy_settings_updated",
        None,
        None,
        admin_id,
        &format!(
            "Updated privacy settings (retention={}d, dsr_archive={}d)",
            updated.retention_days, updated.dsr_archive_days
        ),
    )
    .await;

    Ok(Json(updated))
}

pub async fn run_admin_privacy_retention(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<RetentionRunReport>, ApiError> {
    let guild_id = require_guild_id(&state)?;
    let admin_id = admin.user_id.parse::<u64>().unwrap_or(0);
    let secret = state
        .config
        .session_secret
        .as_deref()
        .unwrap_or("wlm-default-archive-salt");

    let report = privacy::run_retention_cleanup(&state.pool, guild_id, secret)
        .await
        .map_err(map_privacy_error)?;

    let _ = db::jobs::record_run(&state.pool, crate::bot::privacy::JOB_PRIVACY_RETENTION).await;
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "privacy_retention_run",
        None,
        None,
        admin_id,
        &format!(
            "Manual retention sweep (archived={}, skipped={}, sessions={})",
            report.dsrs_archived, report.dsrs_skipped_integrity, report.stale_sessions_pruned
        ),
    )
    .await;

    Ok(Json(report))
}

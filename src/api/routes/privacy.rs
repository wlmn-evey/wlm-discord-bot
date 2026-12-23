use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tracing::{error, warn};

use crate::api::auth::{
    AdminAuth, ApiError, MemberAuth, RequiredGuild, ResolvedGuild, SESSION_COOKIE_NAME,
    StaffSession,
};
use crate::api::routes::step_up::{
    extract_step_up_token_from_headers_or_body, require_and_consume_step_up_token,
};
use crate::api::{OptionalConnectInfo, extract_client_rate_limit_key};
use crate::bot::donations::{
    revoke_supporter_role_across_participating_guilds, revoke_supporter_role_and_notify,
};
use crate::db;
use crate::db::privacy::{
    self, ACTIVE_CONSENT_TYPES, ACTIVE_RESTRICTION_TYPES, DAYS_TO_ANSWER, DSR_TYPE_METADATA,
    DsrArchiveRow, DsrRow, ErasureSummary, OPT_OUT_PERSISTENCE_NOTICE, PrivacyConsentRow,
    PrivacyError, PrivacyScope, PrivacySettingsRow, PrivacySettingsUpdate,
    ProcessingRestrictionRow, RetentionRunReport, consent_label, dsr_type_label, mask_discord_id,
    restriction_label,
};
use crate::serde_snowflake::{from_db_id, parse_snowflake, parse_stored_time};
use crate::state::AppState;

fn staff_audit_actor_name(staff: &StaffSession) -> &str {
    if !staff.display_name.trim().is_empty() {
        &staff.display_name
    } else {
        &staff.username
    }
}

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

pub(crate) async fn revoke_erased_supporter_roles(
    state: &AppState,
    user_id: u64,
    verified_donor_guilds: &[u64],
    audit_reason: &str,
) {
    let mut revoke_network = false;
    for &gid in verified_donor_guilds {
        let gcfg = state.guild_config(gid).await;
        if gcfg.share_givebutter_supporters {
            revoke_network = true;
        }
        let fallback_role = gcfg
            .is_primary
            .then_some(state.config.supporter_role_id)
            .flatten();
        let settings = match db::donations::get_settings(
            &state.pool,
            gid,
            &state.config.givebutter_donation_url,
            fallback_role,
        )
        .await
        {
            Ok(s) => s,
            Err(err) => {
                warn!(
                    guild_id = gid,
                    user_id,
                    error = %err,
                    "Failed loading donation settings to revoke Supporter role after GDPR erasure"
                );
                continue;
            }
        };
        if settings.supporter_role_id.is_some() {
            let removed = revoke_supporter_role_and_notify(
                state,
                gid,
                user_id,
                &settings,
                audit_reason,
                false,
            )
            .await;
            if !removed {
                warn!(
                    guild_id = gid,
                    user_id,
                    "Member erased active verified donor link, but Discord Supporter role could not be removed automatically (bot offline or role unmanageable); manual role check recommended"
                );
            }
        }
    }
    if revoke_network {
        let _ =
            revoke_supporter_role_across_participating_guilds(state, user_id, audit_reason).await;
    }
}

fn canonicalize_export_format(format: Option<&str>) -> Result<&'static str, ApiError> {
    let fmt = format
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "json".to_string());
    match fmt.as_str() {
        "json" => Ok("json"),
        "csv" => Ok("csv"),
        _ => Err(ApiError::with_code(
            StatusCode::BAD_REQUEST,
            "validation",
            "Format must be `json` or `csv`.",
        )),
    }
}

fn build_export_download(
    export: &privacy::MemberDataExport,
    canonical_format: &'static str,
    filename_prefix: &str,
) -> Result<Response, ApiError> {
    match canonical_format {
        "csv" => {
            if !export.failed_sections.is_empty() {
                return Err(ApiError::with_code(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "export_incomplete",
                    format!(
                        "CSV export incomplete. Failed sections include {}. Retry or download JSON for details.",
                        export.failed_sections.join(", ")
                    ),
                ));
            }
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

#[derive(Debug, Deserialize, Default)]
pub struct PublicPrivacyPolicyQuery {
    pub guild_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PublicPrivacyPolicySection {
    pub heading: &'static str,
    pub body: String,
}

#[derive(Debug, Serialize)]
pub struct PublicPrivacyPolicyResponse {
    pub version: &'static str,
    pub effective_date: &'static str,
    pub organization: String,
    pub summary: &'static str,
    pub sections: Vec<PublicPrivacyPolicySection>,
    pub opt_out_persistence_notice: &'static str,
}

pub async fn get_public_privacy_policy(
    State(state): State<AppState>,
    Query(query): Query<PublicPrivacyPolicyQuery>,
) -> Json<PublicPrivacyPolicyResponse> {
    let explicit_gid = query
        .guild_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| parse_snowflake(s).ok().map(|nz| nz.get()));
    let target_gid = match explicit_gid {
        Some(gid) => Some(gid),
        None => state.primary_guild_id().await,
    };

    let organization = match target_gid {
        Some(gid) => state
            .guild_config(gid)
            .await
            .effective_organization_name(&state.config),
        None => state
            .config
            .default_organization_name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| crate::config::DEFAULT_ORGANIZATION_NAME.to_string()),
    };

    Json(PublicPrivacyPolicyResponse {
        version: "2.0",
        effective_date: "2026-12-07",
        organization: organization.clone(),
        summary: "We collect only the minimum Discord activity and community data needed to run a safe, welcoming space, and you stay in control of your data at all times.",
        sections: vec![
            PublicPrivacyPolicySection {
                heading: "What Data We Store",
                body: "We store your Discord user ID alongside server participation records you create or trigger: (1) Onboarding and Welcome records (approval status, optional Onboarding Census responses, Welcome Wagon queue state, check-in DMs, and message counts); (2) Member Profiles and Birthdays (optional /profile details you enter, including display name, pronouns, bio, location, timezone, birthday month/day, avatar URL, and birthday announcement logs); (3) Levels and Games (XP totals, rolling XP ledger, level milestones, Tomato Game stats and bag inventory, and Goose Chaos tables covering arsenal, activity, rampages, and event actions); (4) Community Contributions (Community Q&A questions, answers, and votes; Suggestions and votes; and Ask a Mod private thread transcripts (deleting a message in Discord removes its stored text and attachment links once the deletion is received)); (5) Givebutter Donations and Supporter Links (transaction amounts, currency, refund status, campaign code, recurring flag, one-way HMAC-SHA256 donor email hashes, masked email previews such as a***e@e***.com, donor-to-Discord links, short-lived claim challenges with hashed codes and source hashes, and claim audit events; plaintext donor emails are never stored in our database); (6) Safety and Moderation Records (warnings, moderation logs, temporary bans, appeals, channel safety flags, and safety flag abuse controls including restrictions and rate-limit telemetry); and (7) Unified Admin Audit Logs and Dashboard OAuth2 Sessions (staff configuration/moderation accountability logs retained at least 365 days, plus active web sessions storing Discord username, display name, avatar URL, browser user-agent, and manageable guild metadata).".to_string(),
            },
            PublicPrivacyPolicySection {
                heading: "Lawful Bases for Processing",
                body: "We rely on clear lawful bases for each category: Consent (GDPR Art. 6(1)(a)) for optional member profiles and birthdays (profile_data), Onboarding Census responses (census_data), and explicit feature consents you grant and may withdraw at any time; Contract / Member-Requested Service (Art. 6(1)(b)) for linking verified Givebutter donations to grant Discord Supporter role perks when you initiate a claim and for maintaining your web sign-in session; Legitimate Interests (Art. 6(1)(f)) for community moderation, anti-abuse safety flag controls, onboarding support, XP/games/Q&A community features (each with opt-out controls), and administrative accountability logs; and Legal Obligation / Compliance (Art. 6(1)(c) and Art. 17(3)(b)) for hashed data-rights compliance archives, financial donation ledger integrity, and safety records.".to_string(),
            },
            PublicPrivacyPolicySection {
                heading: "Third-Party Sub-Processors & Transfers",
                body: "We rely on three external service providers: (1) Discord (bot gateway events, slash commands, role/channel updates, DMs, and OAuth2 authentication under Discord's Privacy Policy); (2) Givebutter (donation processing, webhooks, and REST ledger reconciliation when Supporter perks are enabled); and (3) Transactional Email Delivery (Resend or a configured custom email webhook), to which your email address is transmitted solely in transit when you request a one-time 6-digit Supporter claim verification code. We never sell personal data or share it with advertising brokers.".to_string(),
            },
            PublicPrivacyPolicySection {
                heading: "Community Network Cross-Server Sharing",
                body: "Servers linked together in a Community Network may optionally share Tomato Game stats/inventory, Givebutter Supporter perks (hosted on the Primary Server's donation ledger), or privacy opt-outs and consents across linked servers. When network sharing is active, Privacy Settings and /privacy info show which network applies. Single-server deletion removes local server data while retaining shared network records still used by other linked servers until you request platform-wide or network-wide erasure.".to_string(),
            },
            PublicPrivacyPolicySection {
                heading: "How We Protect Your Identity",
                body: "Community Q&A questions, answers, and Suggestions are anonymous publicly by default unless you choose to display your name. Public read-only APIs never expose raw Discord user IDs or internal staff notes. Donor emails are masked and hashed with keyed HMAC-SHA256, dashboard sessions use signed HttpOnly cookies, and administrative audit logs redact inline credentials and plaintext email addresses.".to_string(),
            },
            PublicPrivacyPolicySection {
                heading: "Your Choices & Controls",
                body: "You can pause future collection or withdraw consent at any time using /privacy opt-out, /privacy revoke-consent, /tomato-optout, or Privacy Settings on the web (covering XP tracking, Tomato & Goose games, Q&A, birthday announcements, onboarding check-in DMs, community profiles, and onboarding census responses). You can also download a full copy of your data in JSON or CSV format, request corrections, or erase your personal data.".to_string(),
            },
            PublicPrivacyPolicySection {
                heading: "How Deletion Works",
                body: "When you request deletion, we hard-delete your personal progression, member profile, census answers, game state, votes, preferences, donor links, and active sessions (preserving your current portal session only for single-server erasure so you can view your confirmation), close open Ask a Mod inquiries, queue Discord thread locking and bot message cleanup, withdraw pending appeals, and redact and anonymize text in Community Q&A, Suggestions, Ask a Mod threads, and non-exempt admin audit logs. Safety warnings, moderation records, and Givebutter financial transaction records (donation_records) are retained as exempt where necessary for community safety, accounting, and legal accountability, and self-erasure compliance entries are pseudonymized. Discord cleanup can take longer when the bot is offline or lacks permissions. Original Discord messages written by members are controlled separately in Discord.".to_string(),
            },
            PublicPrivacyPolicySection {
                heading: "Retention Windows & Response Times",
                body: format!(
                    "We respond to all formal data rights requests within {DAYS_TO_ANSWER} days. Automated daily retention sweeps enforce category windows: Dashboard OAuth2 sessions expire after 7 days and expired/revoked sessions are pruned daily; onboarding check-in DMs, graduated/departed welcome queue entries, posted/failed scheduled messages, and Goose Chaos activity/event identifiers are pruned or anonymized after max(server retention setting, 30 days); abandoned unclosed data rights requests are scrubbed and closed after 90 days; donation claim challenges are pruned after 90 days; XP ledger entries, donation webhook/claim audit logs, and safety flag abuse telemetry are pruned after max(server retention setting, 90 days); synced revoked or expired donor links and SAM channel health history are pruned after max(server retention setting, 180 days); unified admin audit logs and finalized data-rights request archival (into one-way HMAC-SHA256 hashed compliance proofs with no plaintext user IDs) use at least 365 days; birthday announcement logs are pruned after 400 days; lifted processing restrictions and revoked consent logs are anonymized after 730 days (with staff actor IDs scrubbed after 365 days); and moderation safety records and financial donation records are retained as needed for community safety and accounting compliance."
                ),
            },
            PublicPrivacyPolicySection {
                heading: "Data Controller & Contact",
                body: format!(
                    "Data processing is operated by {organization} and the administrators of each participating Discord server. You can exercise your privacy rights without signing in via the public Data Rights Request form (/privacy/request), manage settings directly in /privacy on the web or in Discord, or contact server administrators through /ask-a-mod in Discord."
                ),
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
    pub guild_id: Option<String>,
    pub guild_name: Option<String>,
    pub title: &'static str,
    pub intro: &'static str,
    pub response_window_days: i64,
    pub request_types: Vec<PublicDsrTypeOptionDto>,
    pub opt_out_persistence_notice: &'static str,
}

pub async fn get_public_dsr_schema(
    ResolvedGuild(guild_id): ResolvedGuild,
    State(state): State<AppState>,
) -> Result<Json<PublicDsrSchemaResponse>, ApiError> {
    let request_types = DSR_TYPE_METADATA
        .iter()
        .map(|&(value, label, description)| PublicDsrTypeOptionDto {
            value,
            label,
            description,
        })
        .collect();
    // Use the same public label as the privacy policy, never internal network metadata.
    let guild_name = match guild_id {
        Some(gid) => Some(
            state
                .guild_config(gid)
                .await
                .effective_organization_name(&state.config),
        ),
        None => None,
    };
    Ok(Json(PublicDsrSchemaResponse {
        guild_id: guild_id.map(|g| g.to_string()),
        guild_name,
        title: "Submit a Data Rights Request",
        intro: "Use this form to ask for a copy of your data, request deletion, correct something we have wrong, or pause how we use your data — no login required.",
        response_window_days: DAYS_TO_ANSWER,
        request_types,
        opt_out_persistence_notice: OPT_OUT_PERSISTENCE_NOTICE,
    }))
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
    RequiredGuild(guild_id): RequiredGuild,
    State(state): State<AppState>,
    OptionalConnectInfo(peer_addr): OptionalConnectInfo,
    headers: HeaderMap,
    Json(payload): Json<PublicDsrSubmitRequest>,
) -> Result<(StatusCode, Json<PublicDsrSubmitResponse>), ApiError> {
    let client_key = extract_client_rate_limit_key(&headers, peer_addr, &state.config);
    if !state.check_public_dsr_rate_limit(&client_key) {
        return Err(ApiError::with_code(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "Too many requests from this network. Please wait an hour before submitting another request.",
        ));
    }

    let cleaned_id = payload.discord_user_id.trim();
    if !(17..=19).contains(&cleaned_id.len()) || !cleaned_id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApiError::with_code(
            StatusCode::BAD_REQUEST,
            "validation",
            "Please enter a valid Discord User ID (17 to 19 digits).",
        ));
    }
    let uid = parse_snowflake(cleaned_id)
        .map_err(|_| {
            ApiError::with_code(
                StatusCode::BAD_REQUEST,
                "validation",
                "Please enter a valid Discord User ID (17 to 19 digits).",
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
            message: format!(
                "Your request has been received. Our team will verify your identity and respond within {DAYS_TO_ANSWER} days."
            ),
        }),
    ))
}

// ── Authenticated Member Self-Service Privacy Endpoints ─────────────────────

#[derive(Debug, Serialize)]
pub struct PrivacyOptionDto {
    pub key: &'static str,
    pub label: &'static str,
    pub active: bool,
    pub paused: bool,
}

#[derive(Debug, Serialize)]
pub struct MemberPrivacyStateResponse {
    pub user_id: String,
    pub guild_id: String,
    pub privacy_scope_shared: bool,
    pub privacy_scope_guild_count: usize,
    pub census_role_cleanup_pending: bool,
    pub network_name: Option<String>,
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
    let gid = member.require_guild_id()?;
    let gcfg = db::guilds::load_resolved_guild_config(&state.pool, &state.config, gid)
        .await
        .map_err(|e| super::internal_db_error("privacy scope", e))?;
    let privacy_scope_guild_count = match gcfg.network_id.filter(|_| gcfg.share_privacy_preferences)
    {
        Some(nid) => db::networks::list_network_guild_ids(&state.pool, nid)
            .await
            .map_err(|e| super::internal_db_error("shared privacy scope", e))?
            .len()
            .max(1),
        None => 1,
    };
    let uid = require_real_member_id(&member.user_id)?;
    let restrictions = privacy::list_active_restrictions(&state.pool, &gcfg.privacy_scope_key, uid)
        .await
        .map_err(map_privacy_error)?;
    let consents = privacy::list_active_consents(&state.pool, &gcfg.privacy_scope_key, uid)
        .await
        .map_err(map_privacy_error)?;

    let mut restriction_options = Vec::with_capacity(ACTIVE_RESTRICTION_TYPES.len());
    for &(key, label) in ACTIVE_RESTRICTION_TYPES {
        let active = restrictions.iter().any(|r| r.restriction_type == key);
        let paused = if active {
            true
        } else {
            privacy::is_restricted(&state.pool, &gcfg.privacy_scope_key, uid, key)
                .await
                .map_err(map_privacy_error)?
        };
        restriction_options.push(PrivacyOptionDto {
            key,
            label,
            active,
            paused,
        });
    }
    let mut consent_options = Vec::with_capacity(ACTIVE_CONSENT_TYPES.len());
    for &(key, label) in ACTIVE_CONSENT_TYPES {
        let active = consents.iter().any(|c| c.consent_type == key);
        let paused = privacy::is_restricted(&state.pool, &gcfg.privacy_scope_key, uid, key)
            .await
            .map_err(map_privacy_error)?;
        consent_options.push(PrivacyOptionDto {
            key,
            label,
            active,
            paused,
        });
    }

    Ok(Json(MemberPrivacyStateResponse {
        user_id: member.user_id,
        guild_id: gid.to_string(),
        privacy_scope_guild_count,
        census_role_cleanup_pending: db::onboarding::census::pending_role_cleanup_count(
            &state.pool,
            gid,
            uid,
        )
        .await
        .map_err(|e| super::internal_db_error("census role cleanup", e))?
            > 0,
        privacy_scope_shared: member.is_guild_member && gcfg.share_privacy_preferences,
        network_name: (member.is_guild_member && gcfg.share_privacy_preferences)
            .then_some(gcfg.network_name.clone())
            .flatten(),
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
    pub scope: Option<String>,
}

pub async fn export_my_data(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
    Query(query): Query<ExportFormatQuery>,
) -> Result<Response, ApiError> {
    let uid = require_real_member_id(&member.user_id)?;
    let fmt = canonicalize_export_format(query.format.as_deref())?;
    let export = if query
        .scope
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("guild"))
    {
        let gid = member.require_guild_id()?;
        let scope = PrivacyScope::for_guild(&state.pool, gid)
            .await
            .map_err(map_privacy_error)?;
        privacy::export_member_data_scoped(&state.pool, uid, &scope)
            .await
            .map_err(map_privacy_error)?
    } else {
        privacy::export_member_data(&state.pool, uid)
            .await
            .map_err(map_privacy_error)?
    };
    build_export_download(&export, fmt, "wlm-my-data")
}

#[derive(Deserialize)]
pub struct MemberSelfDeleteRequest {
    #[serde(default)]
    pub confirm: bool,
    pub scope: Option<String>,
    pub preview_token: Option<String>,
}

#[derive(Serialize)]
pub struct MemberSelfDeleteResponse {
    pub deleted: bool,
    pub session_cleared: bool,
    pub summary: ErasureSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_token: Option<String>,
    pub discord_cleanup_pending: bool,
}

fn invalid_preview() -> ApiError {
    ApiError::with_code(
        StatusCode::CONFLICT,
        "preview_required",
        "Open a new deletion preview for this server and scope before confirming.",
    )
}

// Use an independent, one-time challenge per session. A new preview invalidates
// the previous choice, including when the linked-server configuration changes.
fn preview_digest(
    token: &str,
    user: u64,
    selected_server: Option<u64>,
    scope: &PrivacyScope,
) -> Result<String, ApiError> {
    let data = serde_json::to_string(&(token, user, selected_server, scope))
        .map_err(|e| super::internal_db_error("prepare_erasure_preview", e))?;
    Ok(db::step_up::hash_step_up_token(&data))
}

pub async fn delete_my_data(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
    plain_jar: CookieJar,
    Json(payload): Json<MemberSelfDeleteRequest>,
) -> Result<(CookieJar, Json<MemberSelfDeleteResponse>), ApiError> {
    let uid = require_real_member_id(&member.user_id)?;
    let guild_only = match payload.scope.as_deref() {
        Some("guild") => true,
        Some("all") => false,
        _ => {
            return Err(ApiError::with_code(
                StatusCode::BAD_REQUEST,
                "invalid_scope",
                "Select this server or all servers explicitly.",
            ));
        }
    };
    let sid = member.session_id.as_deref().ok_or_else(invalid_preview)?;
    if guild_only {
        member.require_guild_id()?;
    }
    if !payload.confirm {
        let scope = if guild_only {
            PrivacyScope::for_guild(&state.pool, member.require_guild_id()?)
                .await
                .map_err(map_privacy_error)?
        } else {
            PrivacyScope::PlatformAll
        };
        let preview = privacy::preview_member_erasure_scoped(&state.pool, uid, &scope)
            .await
            .map_err(map_privacy_error)?;
        let token = db::step_up::generate_step_up_token();
        let digest = preview_digest(&token, uid, member.guild_id_u64, &scope)?;
        let saved = sqlx::query(
            "UPDATE sessions SET erasure_preview_hash = $1,
                    erasure_preview_expires_at = NOW() + INTERVAL '5 minutes'
             WHERE id = $2 AND user_id = $3 AND revoked_at IS NULL AND expires_at > utc_now_iso()",
        )
        .bind(digest)
        .bind(sid)
        .bind(uid as i64)
        .execute(&state.pool)
        .await
        .map_err(|e| super::internal_db_error("issue_erasure_preview", e))?;
        if saved.rows_affected() != 1 {
            return Err(invalid_preview());
        }
        return Ok((
            plain_jar,
            Json(MemberSelfDeleteResponse {
                deleted: false,
                session_cleared: false,
                summary: preview,
                preview_token: Some(token),
                discord_cleanup_pending: false,
            }),
        ));
    }
    let token = payload
        .preview_token
        .as_deref()
        .filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(invalid_preview)?;
    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|e| super::internal_db_error("begin_self_erasure", e))?;
    privacy::erasure::lock_member_privacy(&mut tx, uid)
        .await
        .map_err(|e| super::internal_db_error("lock_self_erasure", e))?;
    let target_scope = if guild_only {
        let gid = member.require_guild_id()?;
        db::networks::resolve_privacy_scope_key_in_tx(&mut tx, gid)
            .await
            .map_err(|e| super::internal_db_error("resolve_erasure_scope", e))?;
        PrivacyScope::for_guild_in_tx(&mut tx, gid)
            .await
            .map_err(map_privacy_error)?
    } else {
        PrivacyScope::PlatformAll
    };
    let digest = preview_digest(token, uid, member.guild_id_u64, &target_scope)?;
    let consumed = sqlx::query(
        "UPDATE sessions SET erasure_preview_hash = NULL, erasure_preview_expires_at = NULL
         WHERE id = $1 AND user_id = $2 AND erasure_preview_hash = $3
           AND erasure_preview_expires_at > clock_timestamp()
           AND revoked_at IS NULL AND expires_at > utc_now_iso()",
    )
    .bind(sid)
    .bind(uid as i64)
    .bind(digest)
    .execute(&mut *tx)
    .await
    .map_err(|e| super::internal_db_error("confirm_erasure_preview", e))?;
    if consumed.rows_affected() != 1 {
        return Err(invalid_preview());
    }
    let options = privacy::ErasureExecutionOptions {
        preserve_session_id: guild_only.then_some(sid),
    };
    let outcome = privacy::erasure::execute_member_erasure_in_tx_with_options(
        &mut tx,
        uid,
        &target_scope,
        options,
    )
    .await
    .map_err(map_privacy_error)?;
    tx.commit()
        .await
        .map_err(|e| super::internal_db_error("commit_self_erasure", e))?;
    let discord_cleanup_pending = outcome.discord_cleanup_pending;
    let summary = outcome.summary;
    let verified_donor_guilds = outcome.verified_donor_guilds;
    let splatted_guilds = outcome.splatted_guilds;
    let session_cleared = outcome.session_cleared;

    // Evict in-memory active voice XP sessions AND pending departed voice settlements under
    // `voice_xp_lock_for` (`CHAOS-11`), plus guild config cache (in case `flag_notify_user_ids`
    // was scrubbed) so erased members never accrue retroactive voice XP or receive stale alerts.
    match &target_scope {
        PrivacyScope::Guild { guild_id, .. } => {
            crate::bot::levels::voice::evict_user_voice_state(&state, Some(*guild_id), uid).await;
            state.invalidate_guild_config(*guild_id);
        }
        PrivacyScope::PlatformAll => {
            crate::bot::levels::voice::evict_user_voice_state(&state, None, uid).await;
            state.invalidate_all_guild_configs();
        }
        PrivacyScope::Network { guild_ids, .. } => {
            for &gid in guild_ids {
                crate::bot::levels::voice::evict_user_voice_state(&state, Some(gid), uid).await;
                state.invalidate_guild_config(gid);
            }
        }
    }

    // Best-effort remove active Discord `🍅 Splatted` roles without recreating DB state (`CHAOS-05`).
    crate::bot::tomato_game::clear_splatted_for_erased_guilds(&state, &splatted_guilds, uid).await;

    // Revoke Discord Supporter role if the member held any active verified donor links so
    // erasing donor_member_links cannot be used to bypass future refund revocation.
    revoke_erased_supporter_roles(
        &state,
        uid,
        &verified_donor_guilds,
        "Member self-service GDPR data erasure",
    )
    .await;

    // Self-service compliance entry is pseudonymized (`target_user_id = None`, `moderator_id = 0`)
    // so post-erasure `moderation_logs` never re-persist plaintext Discord user IDs (`PRIV-14`).
    let audit_gid = match member.guild_id_u64 {
        Some(gid) => Some(gid),
        None => state.primary_guild_id().await,
    };
    if let Some(gid) = audit_gid {
        let subject_tag = state
            .config
            .valid_privacy_archive_hash_secret()
            .and_then(|secret| privacy::hash_user_id_for_archive(uid as i64, secret).ok())
            .map(|h| format!("subject_hmac={h}"))
            .unwrap_or_else(|| "subject=pseudonymized".to_string());
        let _ = db::moderation::record_action(
            &state.pool,
            gid,
            "privacy_self_erasure",
            None,
            None,
            0,
            &format!(
                "Self-service erasure completed ({subject_tag}, scope={}, deleted={}, anonymized={}, exempt={})",
                if guild_only { "guild" } else { "all" },
                summary.total_deleted,
                summary.total_anonymized,
                summary.total_exempt
            ),
        )
        .await;
    }

    if !session_cleared {
        return Ok((
            plain_jar,
            Json(MemberSelfDeleteResponse {
                deleted: true,
                preview_token: None,
                discord_cleanup_pending,
                session_cleared: false,
                summary,
            }),
        ));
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
            preview_token: None,
            discord_cleanup_pending,
            session_cleared: true,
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
    let gid = member.require_guild_id()?;
    let uid = require_real_member_id(&member.user_id)?;
    let (row, created) = privacy::add_restriction_for_guild(
        &state.pool,
        gid,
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
            persistence_notice: privacy::opt_out_persistence_notice(&payload.restriction_type),
        }),
    ))
}

pub async fn lift_my_restriction(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
    Path(restriction_type): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let gid = member.require_guild_id()?;
    let uid = require_real_member_id(&member.user_id)?;
    let lifted = privacy::lift_restriction_for_guild(&state.pool, gid, uid, &restriction_type, uid)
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
    let gid = member.require_guild_id()?;
    let uid = require_real_member_id(&member.user_id)?;
    let (row, created) = privacy::grant_consent_for_guild(
        &state.pool,
        gid,
        uid,
        &payload.consent_type,
        "web_dashboard",
    )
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
    let gid = member.require_guild_id()?;
    let uid = require_real_member_id(&member.user_id)?;
    let revoked = privacy::revoke_consent_for_guild(&state.pool, gid, uid, &consent_type)
        .await
        .map_err(map_privacy_error)?;
    Ok(Json(serde_json::json!({
        "revoked": revoked,
        "persistence_notice": privacy::opt_out_persistence_notice(&consent_type),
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
    /// By when it has to be answered. Nothing once it has been.
    pub due_at: Option<DateTime<Utc>>,
}

impl From<DsrRow> for AdminDsrListItemDto {
    fn from(r: DsrRow) -> Self {
        let label = dsr_type_label(&r.request_type).unwrap_or("Data request");
        let is_open = matches!(r.status.as_str(), "pending" | "in_progress");
        let sent_at = parse_stored_time(&r.created_at);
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
            due_at: sent_at.filter(|_| is_open).map(privacy::answer_by),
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
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    Query(query): Query<AdminDsrListQuery>,
) -> Result<Json<AdminDsrListResponse>, ApiError> {
    let guild_id = admin.require_guild_id()?;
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
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    Path(dsr_id): Path<i64>,
) -> Result<Json<AdminDsrDetailResponse>, ApiError> {
    let guild_id = admin.require_guild_id()?;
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
    let guild_id = admin.require_guild_id()?;
    let admin_id = admin.user_id.parse::<u64>().unwrap_or(0);
    // Atomically lock row (`FOR UPDATE`), update identity verification, and write audit log in one tx.
    let updated = privacy::verify_dsr_identity_with_audit_named(
        &state.pool,
        guild_id,
        dsr_id,
        admin_id,
        staff_audit_actor_name(&admin),
    )
    .await
    .map_err(map_privacy_error)?;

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
    let guild_id = admin.require_guild_id()?;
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

    // Validate & canonicalize format BEFORE writing the audit log so invalid format requests
    // never leave misleading `privacy_dsr_export` entries or unvalidated format strings.
    let fmt = canonicalize_export_format(query.format.as_deref())?;

    let gcfg = state.guild_config(guild_id).await;
    let is_primary_or_owner = gcfg.is_primary || admin.is_bot_owner;
    let subject_is_live_guild_member = if is_primary_or_owner {
        true
    } else if let Some(handle) = state.discord_handle().await {
        let gid = serenity::model::id::GuildId::new(guild_id);
        let target_uid = serenity::model::id::UserId::new(uid);
        let in_cache = handle
            .cache
            .guild(gid)
            .is_some_and(|g| g.members.contains_key(&target_uid));
        if in_cache {
            true
        } else {
            gid.member(&handle.http, target_uid).await.is_ok()
        }
    } else {
        false
    };

    let scope = PrivacyScope::for_guild(&state.pool, guild_id)
        .await
        .map_err(map_privacy_error)?;
    let export = privacy::export::export_member_data_scoped_with_options(
        &state.pool,
        uid,
        &scope,
        privacy::export::ExportOptions {
            include_shared_givebutter_ledger: is_primary_or_owner,
            restrict_shared_network_to_local_presence: !is_primary_or_owner,
            subject_is_live_guild_member,
        },
    )
    .await
    .map_err(map_privacy_error)?;
    let response = build_export_download(&export, fmt, &format!("wlm-dsr-{dsr_id}-export"))?;

    // Fail-closed audit write BEFORE flushing personal data to client
    db::moderation::record_action(
        &state.pool,
        guild_id,
        "privacy_dsr_export",
        Some(uid),
        None,
        admin_id,
        &format!("Prepared data for verified DSR #{dsr_id} (format={fmt})"),
    )
    .await
    .map_err(|err| {
        error!(error = %err, dsr_id, "Fail-closed: failed to write DSR export audit log");
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Audit log write failed; export aborted.",
        )
    })?;
    db::admin_audit::record_strict(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &admin,
            guild_id,
            db::admin_audit::AuditCategory::Privacy,
            "privacy.dsr_data_exported",
            format!("Prepared personal data for verified DSR #{dsr_id} ({fmt})"),
        )
        .target(
            db::admin_audit::AuditTargetType::Dsr,
            dsr_id,
            format!("DSR #{dsr_id}"),
        )
        .target_user_ref(uid)
        .details(serde_json::json!({ "dsr_id": dsr_id, "format": fmt, "failed_sections": export.failed_sections })),
    )
    .await
    .map_err(|err| {
        error!(error = %err, dsr_id, "Fail-closed: failed to write unified admin audit log for DSR export");
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Audit log write failed; export aborted.",
        )
    })?;

    Ok(response)
}

#[derive(Debug, Deserialize, Default)]
pub struct ExecuteErasureQuery {
    pub confirm: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct ExecuteDsrErasureResponse {
    pub discord_cleanup_pending: bool,
    pub executed: bool,
    pub dsr_id: i64,
    pub summary: ErasureSummary,
}

pub async fn execute_admin_dsr_erasure(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    Path(dsr_id): Path<i64>,
    Query(query): Query<ExecuteErasureQuery>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<ExecuteDsrErasureResponse>, ApiError> {
    let guild_id = admin.require_guild_id()?;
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
        let scope = PrivacyScope::for_guild(&state.pool, guild_id)
            .await
            .map_err(map_privacy_error)?;
        let preview = privacy::preview_member_erasure_scoped(&state.pool, uid, &scope)
            .await
            .map_err(map_privacy_error)?;
        return Ok(Json(ExecuteDsrErasureResponse {
            discord_cleanup_pending: false,
            executed: false,
            dsr_id,
            summary: preview,
        }));
    }

    let step_up_token = extract_step_up_token_from_headers_or_body(&headers, &body);
    let target_id = dsr_id.to_string();
    require_and_consume_step_up_token(
        &state,
        &admin,
        guild_id,
        db::step_up::StepUpAction::PrivacyErasure,
        &target_id,
        step_up_token.as_deref(),
    )
    .await?;

    let (_updated, outcome) = privacy::execute_dsr_erasure_with_audit_outcome_named(
        &state.pool,
        guild_id,
        dsr_id,
        admin_id,
        staff_audit_actor_name(&admin),
    )
    .await
    .map_err(map_privacy_error)?;
    let summary = outcome.summary;
    let verified_donor_guilds = outcome.verified_donor_guilds;
    let splatted_guilds = outcome.splatted_guilds;

    // Evict active voice XP sessions AND pending departed voice settlements under
    // `voice_xp_lock_for` (`CHAOS-11`), plus cached guild settings for the erased member.
    crate::bot::levels::voice::evict_user_voice_state(&state, Some(guild_id), uid).await;
    state.invalidate_guild_config(guild_id);

    // Best-effort remove active Discord `🍅 Splatted` roles without recreating DB state (`CHAOS-05`).
    crate::bot::tomato_game::clear_splatted_for_erased_guilds(&state, &splatted_guilds, uid).await;

    // Revoke Discord Supporter role if the member held any active verified donor links so
    // erasing donor_member_links cannot be used to bypass future refund revocation.
    revoke_erased_supporter_roles(
        &state,
        uid,
        &verified_donor_guilds,
        &format!("Admin DSR #{dsr_id} GDPR data erasure"),
    )
    .await;

    Ok(Json(ExecuteDsrErasureResponse {
        discord_cleanup_pending: outcome.discord_cleanup_pending,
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
    let guild_id = admin.require_guild_id()?;
    let admin_id = admin.user_id.parse::<u64>().unwrap_or(0);
    let updated = privacy::update_dsr_with_audit_named(
        &state.pool,
        guild_id,
        dsr_id,
        admin_id,
        staff_audit_actor_name(&admin),
        payload.status.as_deref(),
        payload.admin_notes.as_deref(),
    )
    .await
    .map_err(map_privacy_error)?;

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
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    Query(query): Query<AdminDsrListQuery>,
) -> Result<Json<AdminDsrArchiveResponse>, ApiError> {
    let guild_id = admin.require_guild_id()?;
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).max(0);
    let (entries, total) =
        privacy::list_dsr_archive_for_guild(&state.pool, guild_id, limit, offset)
            .await
            .map_err(map_privacy_error)?;
    Ok(Json(AdminDsrArchiveResponse {
        entries,
        total,
        limit,
        offset,
    }))
}

#[derive(Debug, Serialize)]
pub struct AdminPrivacySettingsResponse {
    #[serde(flatten)]
    pub settings: PrivacySettingsRow,
    pub archive_hash_secret_configured: bool,
    pub discord_cleanup_pending: i64,
    pub discord_cleanup_retrying: i64,
}

async fn discord_cleanup_counts(state: &AppState, guild_id: u64) -> Result<(i64, i64), ApiError> {
    sqlx::query_as(
        "SELECT COUNT(*) + (SELECT COUNT(*) FROM onboarding_census_role_grants
           WHERE guild_id = $1 AND state = 'remove'),
         COUNT(*) FILTER (WHERE attempts > 0) FROM privacy_discord_cleanup WHERE guild_id = $1",
    )
    .bind(guild_id as i64)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| super::internal_db_error("discord_cleanup_counts", e))
}

pub async fn get_admin_privacy_settings(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<AdminPrivacySettingsResponse>, ApiError> {
    let guild_id = admin.require_guild_id()?;
    let mut row = privacy::get_privacy_settings(&state.pool, guild_id)
        .await
        .map_err(map_privacy_error)?;
    if row.public_dsr_url.is_none() {
        row.public_dsr_url = state.config.public_dsr_form_url.clone();
    }
    let (discord_cleanup_pending, discord_cleanup_retrying) =
        discord_cleanup_counts(&state, guild_id).await?;
    Ok(Json(AdminPrivacySettingsResponse {
        discord_cleanup_pending,
        discord_cleanup_retrying,
        settings: row,
        archive_hash_secret_configured: state.config.valid_privacy_archive_hash_secret().is_some(),
    }))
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
) -> Result<Json<AdminPrivacySettingsResponse>, ApiError> {
    let guild_id = admin.require_guild_id()?;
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
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &admin,
            guild_id,
            db::admin_audit::AuditCategory::Privacy,
            "privacy.settings_updated",
            format!(
                "Updated privacy settings (retention={}d, archive={}d)",
                updated.retention_days, updated.dsr_archive_days
            ),
        )
        .target(
            db::admin_audit::AuditTargetType::Settings,
            guild_id,
            "Privacy Settings",
        )
        .details(serde_json::json!({
            "retention_days": updated.retention_days,
            "dsr_archive_days": updated.dsr_archive_days,
            "has_public_dsr_url": updated.public_dsr_url.is_some(),
        })),
    )
    .await;

    let (discord_cleanup_pending, discord_cleanup_retrying) =
        discord_cleanup_counts(&state, guild_id).await?;
    Ok(Json(AdminPrivacySettingsResponse {
        discord_cleanup_pending,
        discord_cleanup_retrying,
        settings: updated,
        archive_hash_secret_configured: state.config.valid_privacy_archive_hash_secret().is_some(),
    }))
}

pub async fn run_admin_privacy_retention(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<RetentionRunReport>, ApiError> {
    let guild_id = admin.require_guild_id()?;
    let admin_id = admin.user_id.parse::<u64>().unwrap_or(0);
    // Decision 4A (`PRIV-02`): if `PRIVACY_ARCHIVE_HASH_SECRET` is unset or <32 chars, Step 1b
    // (DSR compliance archiving) is skipped with `dsr_archive_skipped_missing_secret = true`,
    // while Steps 1a and 2-12 still execute normally.
    let secret = state.config.valid_privacy_archive_hash_secret();

    let report = privacy::run_retention_cleanup(&state.pool, guild_id, secret)
        .await
        .map_err(map_privacy_error)?;

    let _ = db::jobs::record_run(
        &state.pool,
        guild_id,
        crate::bot::privacy::JOB_PRIVACY_RETENTION,
    )
    .await;
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id,
        "privacy_retention_run",
        None,
        None,
        admin_id,
        &format!(
            "Manual retention sweep (archived={}, archive_skipped_missing_secret={}, abandoned_scrubbed={}, skipped={}, sessions={})",
            report.dsrs_archived,
            report.dsr_archive_skipped_missing_secret,
            report.abandoned_dsrs_scrubbed,
            report.dsrs_skipped_integrity,
            report.stale_sessions_pruned
        ),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &admin,
            guild_id,
            db::admin_audit::AuditCategory::Privacy,
            "privacy.retention_run",
            format!(
                "Ran manual privacy retention sweep (archived={}, archive_skipped={}, audit_pruned={})",
                report.dsrs_archived,
                report.dsr_archive_skipped_missing_secret,
                report.admin_audit_logs_pruned
            ),
        )
        .target(
            db::admin_audit::AuditTargetType::Guild,
            guild_id,
            "Retention Cleanup",
        )
        .details(serde_json::json!({
            "dsrs_archived": report.dsrs_archived,
            "dsr_archive_skipped_missing_secret": report.dsr_archive_skipped_missing_secret,
            "abandoned_dsrs_scrubbed": report.abandoned_dsrs_scrubbed,
            "dsrs_skipped_integrity": report.dsrs_skipped_integrity,
            "stale_sessions_pruned": report.stale_sessions_pruned,
            "revoked_donor_links_pruned": report.revoked_donor_links_pruned,
            "self_erasure_logs_pseudonymized": report.self_erasure_logs_pseudonymized,
            "admin_audit_logs_pruned": report.admin_audit_logs_pruned,
        })),
    )
    .await;

    Ok(Json(report))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erasure_preview_is_bound_to_actor_server_and_resolved_scope() {
        let token = db::step_up::generate_step_up_token();
        let scope = PrivacyScope::PlatformAll;
        let digest = preview_digest(&token, 42, Some(1), &scope).unwrap();
        assert_ne!(digest, preview_digest(&token, 43, Some(1), &scope).unwrap());
        assert_ne!(digest, preview_digest(&token, 42, Some(2), &scope).unwrap());
        assert_ne!(
            digest,
            preview_digest("another", 42, Some(1), &scope).unwrap()
        );
        let mut guild = PrivacyScope::Guild {
            guild_id: 1,
            is_primary_guild: true,
            tomato_scope_key: "guild:1".into(),
            privacy_scope_key: "net:5".into(),
            erase_tomato_scope: true,
            erase_privacy_scope: false,
            donation_ledger_guild_id: None,
            has_shared_givebutter_peers: false,
        };
        let local = preview_digest(&token, 42, Some(1), &guild).unwrap();
        assert_ne!(digest, local);
        if let PrivacyScope::Guild {
            erase_privacy_scope,
            ..
        } = &mut guild
        {
            *erase_privacy_scope = true;
        }
        assert_ne!(local, preview_digest(&token, 42, Some(1), &guild).unwrap());
    }

    #[test]
    fn incomplete_csv_is_an_error_but_intentional_scope_notices_are_exported() {
        let mut export = privacy::MemberDataExport {
            exported_at: String::new(),
            discord_user_id: "42".into(),
            scope: "guild".into(),
            sections: Default::default(),
            warnings: vec!["A shared category was excluded".into()],
            failed_sections: Vec::new(),
        };
        assert!(
            privacy::render_member_export_csv(&export).contains("A shared category was excluded")
        );
        assert!(build_export_download(&export, "csv", "sample").is_ok());
        export.failed_sections.push("member_profiles".into());
        let err = build_export_download(&export, "csv", "sample").unwrap_err();
        assert_eq!(err.code, Some("export_incomplete"));
        assert_eq!(err.status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(build_export_download(&export, "json", "sample").is_ok());
    }
}

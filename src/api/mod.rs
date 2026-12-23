pub mod auth;
pub mod routes;

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use axum::extract::{ConnectInfo, FromRef, FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use axum_extra::extract::cookie::Key;
use serde::Serialize;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

use crate::api::auth::{ApiError, OptionalMemberAuth, RequestedGuildId};
use crate::config::AppConfig;
use crate::serde_snowflake::parse_snowflake;
use crate::state::AppState;

/// Infallible extractor for peer `SocketAddr` populated by
/// `into_make_service_with_connect_info::<SocketAddr>()` (returns `None` in `oneshot()` tests).
#[derive(Debug, Clone, Copy)]
pub struct OptionalConnectInfo(pub Option<SocketAddr>);

impl<S: Send + Sync> FromRequestParts<S> for OptionalConnectInfo {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let addr = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ci| ci.0);
        Ok(Self(addr))
    }
}

/// Resolve the client IP rate-limit bucket key safely:
/// - `X-Forwarded-For` / `X-Real-IP` are ONLY trusted when the direct peer socket IP matches
///   `TRUSTED_PROXY_IPS` (walking `X-Forwarded-For` right-to-left past trusted proxy hops).
/// - Untrusted peers always key on their direct socket IP.
/// - Never falls back to spoofable headers like `User-Agent`.
pub(crate) fn extract_client_rate_limit_key(
    headers: &HeaderMap,
    peer_addr: Option<SocketAddr>,
    config: &AppConfig,
) -> String {
    let Some(peer_ip) = peer_addr.map(|addr| addr.ip()) else {
        return "ip:unknown".to_string();
    };

    if !config.is_trusted_proxy(peer_ip) {
        return format!("ip:{peer_ip}");
    }

    if let Some(xff_raw) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        for hop in xff_raw.split(',').rev() {
            let trimmed = hop.trim();
            if let Ok(ip) = trimmed.parse::<IpAddr>()
                && !config.is_trusted_proxy(ip)
            {
                return format!("ip:{ip}");
            }
        }
    }

    if let Some(real_ip) = headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<IpAddr>().ok())
    {
        return format!("ip:{real_ip}");
    }

    format!("ip:{peer_ip}")
}

impl FromRef<AppState> for Key {
    fn from_ref(state: &AppState) -> Self {
        state.cookie_key.clone()
    }
}

#[derive(Debug, Serialize)]
pub struct StatusResponse {
    pub logged_in: bool,
    pub bot_tag: Option<String>,
    pub bot_id: Option<String>,
    pub started_at: String,
    pub missing_config: Vec<String>,
    pub oauth_configured: bool,
    pub auth_required: bool,
}

#[derive(Debug, Serialize)]
pub struct HealthResponse {
    pub ok: bool,
    pub db: &'static str,
    pub bot_logged_in: bool,
}

fn build_cors_layer(origins: Vec<String>) -> CorsLayer {
    let mut allowed_origins: Vec<HeaderValue> = origins
        .into_iter()
        .filter_map(|origin| HeaderValue::from_str(&origin).ok())
        .collect();

    if allowed_origins.is_empty() {
        allowed_origins.push(HeaderValue::from_static("http://localhost:5173"));
    }

    CorsLayer::new()
        .allow_origin(allowed_origins)
        .allow_credentials(true)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            header::CONTENT_TYPE,
            header::ACCEPT,
            header::AUTHORIZATION,
            HeaderName::from_static("x-requested-with"),
            HeaderName::from_static("x-wlm-user-id"),
            HeaderName::from_static("x-wlm-guild-id"),
            HeaderName::from_static(routes::STEP_UP_TOKEN_HEADER),
        ])
        .expose_headers([
            header::CONTENT_DISPOSITION,
            HeaderName::from_static("x-wlm-truncated"),
        ])
}

pub fn build_router(state: AppState) -> Router {
    let public_member_cors = build_cors_layer(state.config.all_allowed_origins());
    let staff_cors = build_cors_layer(state.config.dashboard_origins());

    // Tier 1: Public, OAuth2, and Member self-service endpoints.
    // Allows `DASHBOARD_ORIGIN` + `PUBLIC_API_ORIGINS` (plus exact same-origin `Host`).
    let public_member_router = Router::new()
        .route("/health", get(get_health))
        .route("/status", get(get_status))
        .route("/auth/login", get(auth::login))
        .route("/auth/callback", get(auth::callback))
        .route("/member/me", get(auth::member_me))
        .route("/member/guilds", get(auth::list_member_guilds))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/logout-all", post(auth::logout_all))
        .route("/auth/sessions", get(auth::list_my_sessions))
        .route(
            "/auth/sessions/{public_id}",
            delete(auth::revoke_my_session),
        )
        // Reusable Public Member Q&A REST API (unauthenticated reads; Member OAuth or Bearer API key writes)
        .route("/public/qa/meta", get(routes::get_public_qa_meta))
        .route(
            "/public/qa/categories",
            get(routes::list_public_qa_categories),
        )
        .route("/public/qa/tags", get(routes::list_public_qa_tags))
        .route(
            "/public/qa/questions",
            get(routes::list_public_qa_questions).post(routes::create_public_qa_question),
        )
        .route(
            "/public/qa/questions/{id}",
            get(routes::get_public_qa_question_detail).put(routes::edit_public_qa_question),
        )
        .route(
            "/public/qa/questions/{id}/answers",
            post(routes::create_public_qa_answer),
        )
        .route(
            "/public/qa/questions/{id}/accept/{answer_id}",
            post(routes::accept_public_qa_answer),
        )
        .route("/public/qa/votes", post(routes::vote_public_qa))
        .route("/public/qa/my-questions", get(routes::list_my_qa_questions))
        // Public Privacy Policy & No-Login Data Rights Request Form
        .route(
            "/public/privacy/policy",
            get(routes::get_public_privacy_policy),
        )
        .route(
            "/public/privacy/request",
            get(routes::get_public_dsr_schema).post(routes::submit_public_dsr),
        )
        // Authenticated Member Self-Service Privacy Controls
        .route(
            "/member/privacy/state",
            get(routes::get_member_privacy_state),
        )
        .route("/member/privacy/export", get(routes::export_my_data))
        .route("/member/privacy/delete", post(routes::delete_my_data))
        .route(
            "/member/privacy/restrictions",
            post(routes::add_my_restriction),
        )
        .route(
            "/member/privacy/restrictions/{restriction_type}",
            delete(routes::lift_my_restriction),
        )
        .route("/member/privacy/consents", post(routes::grant_my_consent))
        .route(
            "/member/privacy/consents/{consent_type}",
            delete(routes::revoke_my_consent),
        )
        // Authenticated Member Self-Service Moderation Appeals
        .route(
            "/member/appeals",
            get(routes::list_my_appeals).post(routes::submit_my_appeal),
        )
        // Authenticated Member Self-Service Givebutter Supporter Claim
        .route(
            "/member/donations/status",
            get(routes::get_member_donation_status),
        )
        .route(
            "/member/donations/claim/request",
            post(routes::request_member_donation_claim),
        )
        .route(
            "/member/donations/claim/verify",
            post(routes::verify_member_donation_claim),
        )
        .route(
            "/member/donations/links/{id}",
            delete(routes::unlink_my_donor_link),
        )
        // Authenticated Member Self-Service Community Profile & Birthday
        .route(
            "/member/profile",
            get(routes::get_my_profile)
                .put(routes::upsert_my_profile)
                .delete(routes::delete_my_profile),
        )
        // Unified Member Self-Service Portal & Privacy-Safe Public Web Leaderboards
        .route("/member/portal", get(routes::get_member_portal))
        .route(
            "/public/leaderboard/guilds",
            get(routes::list_public_leaderboard_guilds),
        )
        .route(
            "/public/leaderboard/meta",
            get(routes::get_public_leaderboard_meta),
        )
        .route(
            "/public/leaderboard/xp",
            get(routes::get_public_xp_leaderboard),
        )
        .route(
            "/public/leaderboard/tomato",
            get(routes::get_public_tomato_leaderboard),
        )
        .layer(middleware::from_fn(reject_nul_bytes_middleware))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            csrf_public_member_middleware,
        ))
        .layer(public_member_cors);

    // Tier 2: Privileged Staff & Admin endpoints.
    // Strictly restricted to `DASHBOARD_ORIGIN` (and exact same-origin `Host`) — NEVER `PUBLIC_API_ORIGINS`.
    let staff_router = Router::new()
        .route("/auth/me", get(auth::me))
        .route("/auth/guilds", get(auth::list_my_guilds))
        .route("/overview", get(routes::get_overview))
        .route("/waiting", get(routes::get_waiting))
        .route("/guild/metadata", get(routes::get_guild_metadata))
        // Roles, Priority Hierarchy & Channel Permissions Matrix
        .route("/roles", post(routes::create_role))
        .route(
            "/roles/{role_id}",
            patch(routes::update_role).delete(routes::delete_role),
        )
        .route("/roles/{role_id}/clone", post(routes::clone_role))
        .route("/roles/matrix", get(routes::get_roles_matrix))
        .route("/roles/members", get(routes::search_roles_members))
        .route(
            "/roles/members/{user_id}/permissions",
            get(routes::get_member_permissions),
        )
        .route("/roles/positions", put(routes::update_role_positions))
        .route(
            "/roles/channels/{channel_id}/overwrites/{role_id}",
            put(routes::update_channel_role_overwrite)
                .delete(routes::delete_channel_role_overwrite),
        )
        // Welcome Wagon workflows
        .route("/welcome-wagon/new-members", get(routes::get_new_members))
        .route(
            "/welcome-wagon/graduate/{user_id}",
            post(routes::graduate_member),
        )
        .route(
            "/welcome-wagon/graduate/batch",
            post(routes::graduate_members_batch),
        )
        .route(
            "/welcome-wagon/ungraduate/{user_id}",
            post(routes::ungraduate_member),
        )
        .route(
            "/welcome-wagon/queue/{user_id}",
            delete(routes::cancel_queued_graduation),
        )
        .route(
            "/welcome-wagon/history",
            get(routes::get_graduation_history),
        )
        .route(
            "/welcome-wagon/waiting-room",
            get(routes::get_waiting_room_members),
        )
        .route(
            "/welcome-wagon/send-report",
            post(routes::send_graduation_report),
        )
        // Onboarding Self-Roles, Census, Welcome Queue & Check-In DMs / Falling-Off
        .route("/onboarding/self-roles", get(routes::list_self_roles_api))
        .route(
            "/onboarding/self-roles/groups",
            post(routes::create_self_role_group_api),
        )
        .route(
            "/onboarding/self-roles/groups/{id}",
            put(routes::update_self_role_group_api).delete(routes::delete_self_role_group_api),
        )
        .route(
            "/onboarding/self-roles/groups/{id}/options",
            post(routes::add_self_role_option_api),
        )
        .route(
            "/onboarding/self-roles/options/{id}",
            put(routes::update_self_role_option_api).delete(routes::delete_self_role_option_api),
        )
        .route("/onboarding/census", get(routes::get_census_overview_api))
        .route(
            "/onboarding/census/settings",
            put(routes::update_census_settings_api),
        )
        .route(
            "/onboarding/census/categories",
            post(routes::create_census_category_api),
        )
        .route(
            "/onboarding/census/categories/{id}",
            put(routes::update_census_category_api).delete(routes::delete_census_category_api),
        )
        .route(
            "/onboarding/census/categories/{id}/options",
            post(routes::add_census_option_api),
        )
        .route(
            "/onboarding/census/options/{id}",
            put(routes::update_census_option_api).delete(routes::delete_census_option_api),
        )
        .route("/welcome-wagon/queue", get(routes::get_welcome_queue_api))
        .route(
            "/welcome-wagon/queue/{user_id}/claim",
            post(routes::claim_welcome_queue_item_api),
        )
        .route(
            "/welcome-wagon/queue/{user_id}/unclaim",
            post(routes::unclaim_welcome_queue_item_api),
        )
        .route(
            "/welcome-wagon/queue/{user_id}/engage",
            post(routes::engage_welcome_queue_item_api),
        )
        .route(
            "/welcome-wagon/queue/{user_id}/revert",
            post(routes::revert_welcome_queue_item_api),
        )
        .route(
            "/welcome-wagon/queue/{user_id}/escalate",
            post(routes::escalate_welcome_queue_item_api),
        )
        .route(
            "/welcome-wagon/queue/{user_id}/resolve-escalation",
            post(routes::resolve_welcome_escalation_api),
        )
        .route(
            "/welcome-wagon/queue/{user_id}/note",
            put(routes::update_welcome_queue_note_api),
        )
        .route(
            "/welcome-wagon/checkins/overview",
            get(routes::get_checkin_overview_api),
        )
        .route(
            "/welcome-wagon/checkins/settings",
            put(routes::update_checkin_settings_api),
        )
        .route(
            "/welcome-wagon/falling-off/run",
            post(routes::run_falling_off_sweep_api),
        )
        // Flags, Warnings, Member Dossier & Moderation Logs
        .route("/flags", get(routes::get_flags))
        .route(
            "/flags/abuse/settings",
            get(routes::get_flag_abuse_settings).put(routes::update_flag_abuse_settings),
        )
        .route(
            "/flags/abuse/restrictions",
            get(routes::list_flag_restrictions).post(routes::create_flag_restriction),
        )
        .route(
            "/flags/abuse/restrictions/{user_id}",
            delete(routes::lift_flag_restriction),
        )
        .route("/flags/abuse/events", get(routes::list_flag_abuse_events))
        .route("/flags/{id}", delete(routes::delete_flag))
        .route("/flags/{id}/resolve", post(routes::resolve_flag))
        .route("/flags/{id}/reopen", post(routes::reopen_flag))
        .route("/warnings", post(routes::create_warning))
        .route("/moderation/logs", get(routes::get_moderation_logs))
        .route(
            "/moderation/cases/{id}",
            get(routes::get_moderation_case_detail),
        )
        .route(
            "/moderation/cases/{id}/comments",
            post(routes::add_moderation_case_comment),
        )
        .route(
            "/moderation/cases/{id}/void",
            post(routes::void_moderation_case),
        )
        .route("/moderation/appeals", get(routes::list_staff_appeals))
        .route(
            "/moderation/appeals/{id}/resolve",
            post(routes::resolve_staff_appeal),
        )
        .route(
            "/moderation/temp-bans",
            get(routes::list_active_temp_bans_api),
        )
        .route(
            "/moderation/temp-bans/{user_id}",
            delete(routes::lift_temp_ban_early),
        )
        .route(
            "/moderation/templates",
            get(routes::list_moderation_templates).post(routes::create_moderation_template),
        )
        .route(
            "/moderation/templates/{id}",
            put(routes::update_moderation_template).delete(routes::delete_moderation_template),
        )
        // Custom Automod Engine, Advisory Escalation Ladder & Raid Mode
        .route(
            "/automod/rules",
            get(routes::list_automod_rules).post(routes::create_automod_rule),
        )
        .route(
            "/automod/rules/{id}",
            put(routes::update_automod_rule).delete(routes::delete_automod_rule),
        )
        .route(
            "/automod/rules/{id}/promote",
            post(routes::promote_automod_rule),
        )
        .route(
            "/automod/proposals",
            get(routes::list_automod_proposals).post(routes::create_automod_proposal),
        )
        .route(
            "/automod/proposals/{id}",
            delete(routes::withdraw_automod_proposal),
        )
        .route(
            "/automod/proposals/{id}/approve",
            post(routes::approve_automod_proposal),
        )
        .route(
            "/automod/proposals/{id}/reject",
            post(routes::reject_automod_proposal),
        )
        .route("/automod/test", post(routes::test_automod_rules))
        .route(
            "/moderation/escalation",
            get(routes::list_escalation_tiers_api).post(routes::create_escalation_tier_api),
        )
        .route(
            "/moderation/escalation/{id}",
            put(routes::update_escalation_tier_api).delete(routes::delete_escalation_tier_api),
        )
        .route(
            "/moderation/users/{user_id}/escalation",
            get(routes::get_user_escalation_preview),
        )
        .route("/moderation/raid-mode", get(routes::get_raid_mode_api))
        .route(
            "/moderation/raid-mode/activate",
            post(routes::activate_raid_mode_api),
        )
        .route(
            "/moderation/raid-mode/deactivate",
            post(routes::deactivate_raid_mode_api),
        )
        .route("/moderation/bans", get(routes::list_guild_bans))
        .route("/moderation/locks", get(routes::get_channel_locks))
        .route(
            "/moderation/locks/{channel_id}/unlock",
            post(routes::unlock_channel),
        )
        .route("/members", get(routes::search_members))
        .route("/members/directory", get(routes::get_member_directory))
        .route(
            "/members/directory.csv",
            get(routes::export_member_directory_csv),
        )
        .route("/members/stats", get(routes::get_member_stats))
        .route(
            "/members/bulk/roles",
            post(routes::bulk_update_member_roles),
        )
        .route("/members/{user_id}", get(routes::get_member_dossier))
        .route(
            "/members/{user_id}/timeout",
            post(routes::timeout_member).delete(routes::untimeout_member),
        )
        .route("/members/{user_id}/kick", post(routes::kick_member))
        .route(
            "/members/{user_id}/ban",
            post(routes::ban_member).delete(routes::unban_member),
        )
        .route(
            "/members/{user_id}/roles",
            post(routes::update_member_roles),
        )
        .route("/members/{user_id}/promote", post(routes::promote_member))
        .route(
            "/members/{user_id}/tomato",
            post(routes::manage_member_tomato),
        )
        .route(
            "/members/{user_id}/approve",
            post(routes::approve_member_api),
        )
        .route("/members/{user_id}/notes", post(routes::add_member_note))
        .route(
            "/members/{user_id}/notes/{note_id}",
            delete(routes::delete_member_note),
        )
        // Community, XP Engine, Q&A & SAM
        .route("/community/stats", get(routes::get_community_stats))
        .route(
            "/community/public-leaderboard/settings",
            get(routes::get_public_leaderboard_settings_api)
                .put(routes::update_public_leaderboard_settings_api),
        )
        .route("/community/xp/{user_id}", post(routes::adjust_member_xp))
        .route(
            "/xp/settings",
            get(routes::get_xp_settings_api).put(routes::update_xp_settings_api),
        )
        .route(
            "/xp/multipliers/{role_id}",
            put(routes::upsert_xp_multiplier_api).delete(routes::delete_xp_multiplier_api),
        )
        .route(
            "/xp/level-rewards",
            get(routes::list_xp_level_rewards_api).put(routes::upsert_xp_level_reward_api),
        )
        .route(
            "/xp/level-rewards/{level}",
            delete(routes::delete_xp_level_reward_api),
        )
        .route("/xp/ledger", get(routes::list_xp_ledger_api))
        .route(
            "/xp/members/{user_id}",
            get(routes::get_member_xp_detail_api),
        )
        .route(
            "/xp/reset/guild/preview",
            post(routes::preview_guild_xp_reset_api),
        )
        .route("/xp/reset/guild", post(routes::execute_guild_xp_reset_api))
        .route("/xp/export.csv", get(routes::export_xp_leaderboard_csv_api))
        // Goose Chaos Events
        .route("/goose/active", get(routes::get_goose_active))
        .route(
            "/goose/settings",
            get(routes::get_goose_settings_api).put(routes::update_goose_settings_api),
        )
        .route("/goose/force-spawn", post(routes::force_spawn_goose_api))
        .route("/goose/force-end", post(routes::force_end_goose_api))
        .route("/goose/history", get(routes::list_goose_history_api))
        .route(
            "/goose/history/{rampage_id}",
            get(routes::get_goose_rampage_detail_api),
        )
        .route(
            "/goose/arsenal/{user_id}",
            get(routes::get_goose_member_arsenal_api),
        )
        .route(
            "/qa/settings",
            get(routes::get_qa_settings).put(routes::update_qa_settings),
        )
        .route("/qa/pending", get(routes::get_qa_pending))
        .route("/qa/questions", get(routes::list_qa_questions))
        .route("/qa/questions/{id}", get(routes::get_qa_question_detail))
        .route(
            "/qa/questions/{id}/moderate",
            post(routes::moderate_qa_question),
        )
        .route("/qa/questions/{id}/close", post(routes::close_qa_question))
        .route(
            "/qa/questions/{id}/tags",
            put(routes::update_qa_question_tags),
        )
        .route(
            "/qa/questions/{id}/sync-forum",
            post(routes::sync_qa_question_forum),
        )
        .route(
            "/qa/sync-forum-replies",
            post(routes::sync_all_qa_forum_replies),
        )
        .route("/qa/answers/{id}", delete(routes::delete_qa_answer))
        .route(
            "/qa/answers/{id}/moderate",
            post(routes::moderate_qa_answer),
        )
        .route(
            "/qa/categories",
            get(routes::list_qa_categories).post(routes::create_qa_category),
        )
        .route(
            "/qa/categories/{id}",
            put(routes::update_qa_category).delete(routes::delete_qa_category),
        )
        .route(
            "/qa/tags",
            get(routes::list_qa_tags).post(routes::create_qa_tag),
        )
        .route("/qa/tags/{id}", delete(routes::delete_qa_tag))
        // Suggestion Box
        .route(
            "/suggestions/settings",
            get(routes::get_suggestion_settings).put(routes::update_suggestion_settings),
        )
        .route("/suggestions", get(routes::list_suggestions))
        .route(
            "/suggestions/{id}",
            get(routes::get_suggestion_detail).delete(routes::delete_suggestion),
        )
        .route(
            "/suggestions/{id}/moderate",
            post(routes::moderate_suggestion),
        )
        .route(
            "/suggestions/{id}/status",
            post(routes::update_suggestion_status),
        )
        .route(
            "/suggestions/{id}/note",
            put(routes::update_suggestion_note),
        )
        // Ask a Mod (Moderator+ private thread inquiries)
        .route(
            "/ask-mod/settings",
            get(routes::get_ask_mod_settings).put(routes::update_ask_mod_settings),
        )
        .route("/ask-mod/inquiries", get(routes::list_ask_mod_inquiries))
        .route(
            "/ask-mod/inquiries/{id}",
            get(routes::get_ask_mod_inquiry_detail),
        )
        .route(
            "/ask-mod/inquiries/{id}/claim",
            post(routes::claim_ask_mod_inquiry),
        )
        .route(
            "/ask-mod/inquiries/{id}/reply",
            post(routes::reply_ask_mod_inquiry),
        )
        .route(
            "/ask-mod/inquiries/{id}/close",
            post(routes::close_ask_mod_inquiry),
        )
        .route(
            "/ask-mod/inquiries/{id}/reopen",
            post(routes::reopen_ask_mod_inquiry),
        )
        .route(
            "/ask-mod/inquiries/{id}/note",
            put(routes::update_ask_mod_note),
        )
        .route("/sam/reports", get(routes::get_sam_reports))
        .route("/sam/reports.csv", get(routes::export_sam_reports_csv))
        .route("/sam/history", get(routes::get_sam_history))
        .route(
            "/sam/channels/{channel_id}/history",
            get(routes::get_sam_channel_history),
        )
        .route("/sam/refresh", post(routes::refresh_sam_reports))
        // Configuration, Pre-Save Testers, Onboarding Setup & Admin Operations
        .route(
            "/onboarding/discovery",
            get(routes::get_onboarding_discovery),
        )
        .route(
            "/onboarding/provision/channel",
            post(routes::provision_channel_api),
        )
        .route(
            "/onboarding/provision/role",
            post(routes::provision_role_api),
        )
        .route(
            "/onboarding/grandfather/preview",
            post(routes::preview_onboarding_grandfather_api),
        )
        .route(
            "/onboarding/grandfather",
            post(routes::execute_onboarding_grandfather_api),
        )
        .route(
            "/onboarding/grandfather/{job_id}",
            get(routes::get_onboarding_grandfather_job_api)
                .delete(routes::cancel_onboarding_grandfather_job_api),
        )
        .route(
            "/onboarding/complete",
            post(routes::complete_onboarding_setup_api),
        )
        // Rehearsal Mode (Staged Provisioning, Sweep & Member Simulators, Shadow Log & Go Live)
        .route("/rehearsal/status", get(routes::get_rehearsal_status))
        .route("/rehearsal/mode", put(routes::set_rehearsal_mode_api))
        .route(
            "/rehearsal/staged",
            get(routes::list_rehearsal_staged_api)
                .post(routes::create_rehearsal_staged_api)
                .delete(routes::clear_rehearsal_staged_api),
        )
        .route(
            "/rehearsal/staged/{id}",
            delete(routes::delete_rehearsal_staged_item_api),
        )
        .route(
            "/rehearsal/simulate/sweeps",
            post(routes::simulate_rehearsal_sweeps_api),
        )
        .route(
            "/rehearsal/simulate/member",
            post(routes::simulate_rehearsal_member_api),
        )
        .route(
            "/rehearsal/events",
            get(routes::list_rehearsal_events_api).delete(routes::clear_rehearsal_events_api),
        )
        .route(
            "/rehearsal/go-live",
            post(routes::execute_rehearsal_go_live_api),
        )
        .route(
            "/config",
            get(routes::get_config).put(routes::update_config),
        )
        .route("/config/export", get(routes::export_guild_config))
        .route(
            "/config/import/preview",
            post(routes::preview_guild_config_import),
        )
        .route("/config/import", post(routes::apply_guild_config_import))
        .route("/config/bot-nickname", put(routes::update_bot_nickname))
        .route(
            "/config/test-pronoun-regex",
            post(routes::test_pronoun_regex),
        )
        .route(
            "/actions/setup-waiting-room",
            post(routes::action_setup_waiting_room),
        )
        .route(
            "/actions/setup-qa-panel",
            post(routes::action_setup_qa_panel),
        )
        .route(
            "/actions/setup-suggestion-panel",
            post(routes::action_setup_suggestion_panel),
        )
        .route(
            "/actions/setup-ask-mod-panel",
            post(routes::action_setup_ask_mod_panel),
        )
        .route(
            "/actions/setup-roles-panel",
            post(routes::action_setup_roles_panel),
        )
        .route(
            "/actions/setup-census-panel",
            post(routes::action_setup_census_panel),
        )
        .route("/actions/sync-commands", post(routes::action_sync_commands))
        .route(
            "/admin/step-up/request",
            post(routes::request_step_up_challenge),
        )
        .route("/admin/sessions", get(auth::list_admin_sessions))
        .route(
            "/admin/sessions/user/{user_id}",
            delete(auth::revoke_admin_user_sessions),
        )
        .route("/admin/backup", post(routes::download_sqlite_backup))
        // Unified Admin Audit Log (AdminAuth)
        .route("/audit-log", get(routes::list_audit_log))
        .route("/audit-log/export.csv", get(routes::export_audit_log_csv))
        .route("/audit-log/{id}", get(routes::get_audit_log_entry))
        // Admin Privacy & GDPR Data Subject Request Queue
        .route(
            "/admin/privacy/settings",
            get(routes::get_admin_privacy_settings).put(routes::update_admin_privacy_settings),
        )
        .route("/admin/privacy/dsrs", get(routes::list_admin_dsrs))
        .route(
            "/admin/privacy/dsrs/{id}",
            get(routes::get_admin_dsr_detail).patch(routes::update_admin_dsr),
        )
        .route(
            "/admin/privacy/dsrs/{id}/verify-identity",
            post(routes::verify_admin_dsr_identity),
        )
        .route(
            "/admin/privacy/dsrs/{id}/export",
            get(routes::export_admin_dsr_data),
        )
        .route(
            "/admin/privacy/dsrs/{id}/execute",
            post(routes::execute_admin_dsr_erasure),
        )
        .route(
            "/admin/privacy/dsr-archive",
            get(routes::list_admin_dsr_archive),
        )
        .route(
            "/admin/privacy/retention/run",
            post(routes::run_admin_privacy_retention),
        )
        // Admin Givebutter Donor Management, Reconciliation & Webhooks
        .route(
            "/admin/donations/overview",
            get(routes::get_admin_donation_overview),
        )
        .route(
            "/admin/donations/settings",
            get(routes::get_admin_donation_settings).put(routes::update_admin_donation_settings),
        )
        .route(
            "/admin/donations/links",
            get(routes::list_admin_donor_links).post(routes::create_admin_donor_link),
        )
        .route(
            "/admin/donations/links/{id}/verify",
            post(routes::verify_admin_donor_link),
        )
        .route(
            "/admin/donations/links/{id}/revoke",
            post(routes::revoke_admin_donor_link),
        )
        .route(
            "/admin/donations/webhooks",
            get(routes::list_admin_donation_webhooks),
        )
        .route(
            "/admin/donations/reconciliation",
            get(routes::get_admin_donation_reconciliation),
        )
        .route(
            "/admin/donations/reconciliation/run",
            post(routes::run_admin_donation_reconciliation),
        )
        // Scheduled Announcements, Birthdays & Member Profiles (Admin / Moderator)
        .route(
            "/announcements/settings",
            get(routes::get_announcement_settings).put(routes::update_announcement_settings),
        )
        .route(
            "/announcements/scheduled",
            get(routes::list_scheduled_messages_api).post(routes::create_scheduled_message_api),
        )
        .route(
            "/announcements/scheduled/{id}",
            put(routes::update_scheduled_message_api).delete(routes::cancel_scheduled_message_api),
        )
        .route(
            "/announcements/birthdays/run",
            post(routes::run_birthdays_now_api),
        )
        .route(
            "/admin/member-profiles",
            get(routes::list_admin_member_profiles),
        )
        .route(
            "/admin/member-profiles/{user_id}",
            get(routes::get_admin_member_profile_detail),
        )
        // Channels & Categories Studio (AdminAuth)
        .route("/channels/studio", get(routes::get_channels_studio))
        .route("/channels", post(routes::create_channel_api))
        .route(
            "/channels/positions",
            put(routes::update_channel_positions_api),
        )
        .route("/channels/bulk", post(routes::bulk_update_channels_api))
        .route(
            "/channels/{channel_id}",
            patch(routes::update_channel_api).delete(routes::delete_channel_api),
        )
        .route(
            "/channels/{channel_id}/sync-permissions",
            post(routes::sync_channel_permissions_api),
        )
        .route(
            "/channels/{channel_id}/clone",
            post(routes::clone_channel_api),
        )
        .layer(middleware::from_fn(reject_nul_bytes_middleware))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            csrf_staff_middleware,
        ))
        .layer(staff_cors.clone());

    // Tier 2b: Bot Owner global platform administration (Community Networks, primary guild,
    // cross-server sessions, global command sync, and full PostgreSQL database backup).
    let owner_router = Router::new()
        .route("/owner/guilds", get(routes::list_owner_guilds))
        .route(
            "/owner/guilds/{guild_id}/primary",
            put(routes::set_owner_primary_guild),
        )
        .route(
            "/owner/guilds/{guild_id}/network",
            put(routes::set_owner_guild_network),
        )
        .route(
            "/owner/networks",
            get(routes::list_owner_networks).post(routes::create_owner_network),
        )
        .route(
            "/owner/networks/{id}",
            put(routes::update_owner_network).delete(routes::delete_owner_network),
        )
        .route(
            "/owner/networks/{network_id}/privacy/erase/{user_id}",
            post(routes::execute_owner_network_privacy_erasure),
        )
        .route("/owner/commands/diff", get(routes::get_owner_command_diff))
        .route(
            "/owner/sync-commands",
            post(routes::action_owner_sync_commands),
        )
        .route("/owner/sessions", get(auth::list_owner_sessions))
        .route(
            "/owner/sessions/user/{user_id}",
            delete(auth::revoke_owner_user_sessions),
        )
        .route("/owner/backup", post(routes::download_sqlite_backup))
        .route("/owner/audit-log", get(routes::list_owner_audit_log))
        .layer(middleware::from_fn(reject_nul_bytes_middleware))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            csrf_staff_middleware,
        ))
        .layer(staff_cors);

    // Tier 3: Givebutter webhook ingress authenticates strictly via signing secret header
    // (no browser cookies), so it is intentionally mounted outside CSRF and CORS middleware.
    let webhook_router = Router::new()
        .route(
            "/webhooks/givebutter",
            post(routes::receive_givebutter_webhook),
        )
        .layer(axum::extract::DefaultBodyLimit::max(256 * 1024));

    let api_inner: Router = public_member_router
        .merge(staff_router)
        .merge(owner_router)
        .merge(webhook_router)
        .with_state(state.clone());

    // Mount `/api/guilds/{guild_id}/{rest}` via a dedicated proxy router whose fallback is
    // `api_inner` (without `/guilds`) so `guild_scope_rewrite_middleware` runs BEFORE
    // `api_inner` performs route matching. This preserves single-parameter `Path(...)`
    // extractors across every guild-scoped route while avoiding double-registration.
    let guild_proxy_router: Router =
        Router::new()
            .fallback_service(api_inner.clone())
            .layer(middleware::from_fn_with_state(
                state.clone(),
                guild_scope_rewrite_middleware,
            ));

    let mut router: Router = Router::new().nest(
        "/api",
        api_inner.nest_service("/guilds", guild_proxy_router),
    );

    // Attach the static SPA fallback BEFORE outer middleware layers so security headers
    // (including Content-Security-Policy, HSTS, X-Frame-Options, nosniff) apply to `/` and `/assets/*` too.
    if let Some(dir) = &state.config.static_frontend_dir {
        let dir_path = PathBuf::from(dir);
        let index_path = dir_path.join("index.html");
        if dir_path.is_dir() && index_path.is_file() {
            let spa_service = ServeDir::new(dir_path).fallback(ServeFile::new(index_path));
            router = router.fallback_service(spa_service);
        }
    }

    router
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security_headers_middleware,
        ))
        .layer(TraceLayer::new_for_http())
}

/// Maximum request body inspected by [`reject_nul_bytes_middleware`], matching Axum's default
/// 2 MiB `DefaultBodyLimit`.
const MAX_NUL_CHECK_BODY_BYTES: usize = 2 * 1024 * 1024;

fn path_contains_nul(path: &str) -> bool {
    let bytes = path.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            0 => return true,
            b'%' if i + 2 < bytes.len()
                && bytes[i + 1].is_ascii_hexdigit()
                && bytes[i + 2].is_ascii_hexdigit() =>
            {
                if bytes[i + 1] == b'0' && bytes[i + 2] == b'0' {
                    return true;
                }
                i += 3;
            }
            _ => i += 1,
        }
    }
    false
}

fn query_contains_nul(query: &str) -> bool {
    if query.contains('\0') {
        return true;
    }
    url::form_urlencoded::parse(query.as_bytes()).any(|(k, v)| k.contains('\0') || v.contains('\0'))
}

fn json_value_contains_nul(val: &serde_json::Value) -> bool {
    match val {
        serde_json::Value::String(s) => s.contains('\0'),
        serde_json::Value::Array(items) => items.iter().any(json_value_contains_nul),
        serde_json::Value::Object(map) => map
            .iter()
            .any(|(k, v)| k.contains('\0') || json_value_contains_nul(v)),
        _ => false,
    }
}

fn has_unescaped_json_nul_escape(bytes: &[u8]) -> bool {
    if bytes.len() < 6 {
        return false;
    }
    for i in 0..=(bytes.len() - 6) {
        if bytes[i..i + 6].eq_ignore_ascii_case(b"\\u0000") {
            let mut preceding_backslashes = 0usize;
            let mut j = i;
            while j > 0 && bytes[j - 1] == b'\\' {
                preceding_backslashes += 1;
                j -= 1;
            }
            if preceding_backslashes.is_multiple_of(2) {
                return true;
            }
        }
    }
    false
}

fn body_contains_nul(bytes: &[u8], content_type: Option<&str>) -> bool {
    if bytes.contains(&0) {
        return true;
    }
    let ct_base = content_type
        .and_then(|ct| ct.split(';').next())
        .map(|s| s.trim().to_ascii_lowercase());

    if ct_base.as_deref() == Some("application/x-www-form-urlencoded") {
        return std::str::from_utf8(bytes).is_ok_and(query_contains_nul);
    }

    let is_json = match ct_base.as_deref() {
        Some(ct) => ct == "application/json" || ct.ends_with("+json"),
        None => bytes
            .iter()
            .find(|b| !b.is_ascii_whitespace())
            .is_some_and(|b| matches!(b, b'{' | b'[' | b'"')),
    };

    if is_json && bytes.windows(6).any(|w| w.eq_ignore_ascii_case(b"\\u0000")) {
        return match serde_json::from_slice::<serde_json::Value>(bytes) {
            Ok(val) => json_value_contains_nul(&val),
            Err(_) => has_unescaped_json_nul_escape(bytes),
        };
    }

    false
}

fn nul_byte_rejection_response() -> Response {
    ApiError::with_code(
        StatusCode::BAD_REQUEST,
        "invalid_input",
        "NUL bytes are not permitted.",
    )
    .into_response()
}

/// Reject embedded NUL bytes (`%00` / `\0` in decoded paths or query strings, and raw `\0` or JSON
/// `\u0000` in request bodies) with HTTP `400 Bad Request` (`invalid_input`) before handlers run,
/// preventing PostgreSQL UTF-8 `22021` `500 Internal Server Error` failures across all API routes.
///
/// Webhook ingress routes (`/webhooks/*`) are intentionally excluded (both by router tier and by
/// explicit path guard here) so raw signature-verified payloads remain byte-for-byte untouched.
async fn reject_nul_bytes_middleware(req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if path.starts_with("/webhooks/") || path.starts_with("/api/webhooks/") {
        return next.run(req).await;
    }
    if path_contains_nul(path) || req.uri().query().is_some_and(query_contains_nul) {
        return nul_byte_rejection_response();
    }

    if matches!(
        *req.method(),
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) {
        let (parts, body) = req.into_parts();
        let bytes = match axum::body::to_bytes(body, MAX_NUL_CHECK_BODY_BYTES).await {
            Ok(b) => b,
            Err(_) => {
                return ApiError::with_code(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "payload_too_large",
                    "Request body exceeds maximum allowed size.",
                )
                .into_response();
            }
        };
        if !bytes.is_empty() {
            let content_type = parts
                .headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok());
            if body_contains_nul(&bytes, content_type) {
                return nul_byte_rejection_response();
            }
        }
        let req = Request::from_parts(parts, axum::body::Body::from(bytes));
        return next.run(req).await;
    }

    next.run(req).await
}

/// Intercept `/api/guilds/{guild_id}/{rest}` (after `.nest("/api", ...).nest_service("/guilds", ...)`
/// has stripped `/api/guilds`) BEFORE inner route matching, validate `{guild_id}` and
/// `ALLOWED_GUILD_IDS`, attach [`RequestedGuildId`] to request extensions, and rewrite the URI to
/// `/{rest}` so all existing guild-scoped handlers and single-parameter `Path(...)` extractors
/// work uniformly across both `/api/guilds/{guild_id}/*` and backwards-compatible `/api/*` paths.
async fn guild_scope_rewrite_middleware(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();
    let after_prefix = path.trim_start_matches('/');
    let Some((gid_raw, rest)) = after_prefix.split_once('/') else {
        return ApiError::with_code(
            StatusCode::NOT_FOUND,
            "invalid_guild_route",
            "Expected /api/guilds/{guild_id}/{endpoint}.",
        )
        .into_response();
    };
    let rest_trimmed = rest.trim_start_matches('/');
    if rest_trimmed.is_empty()
        || rest_trimmed == "owner"
        || rest_trimmed.starts_with("owner/")
        || rest_trimmed == "webhooks"
        || rest_trimmed.starts_with("webhooks/")
        || rest_trimmed == "guilds"
        || rest_trimmed.starts_with("guilds/")
        || rest_trimmed == "auth/login"
        || rest_trimmed == "auth/callback"
    {
        return ApiError::with_code(
            StatusCode::NOT_FOUND,
            "invalid_guild_route",
            "That endpoint is not guild-scoped.",
        )
        .into_response();
    }
    let gid = match parse_snowflake(gid_raw.trim()) {
        Ok(nz) => nz.get(),
        Err(msg) => {
            return ApiError::with_code(
                StatusCode::BAD_REQUEST,
                "invalid_guild_id",
                format!("Invalid guild_id in path: {msg}"),
            )
            .into_response();
        }
    };
    if !state.is_guild_allowed(gid) {
        return ApiError::with_code(
            StatusCode::FORBIDDEN,
            "guild_not_allowed",
            "This Discord server is not enabled on this bot instance.",
        )
        .into_response();
    }
    let new_paq = match req.uri().query() {
        Some(q) => format!("/{rest_trimmed}?{q}"),
        None => format!("/{rest_trimmed}"),
    };
    let mut parts = req.uri().clone().into_parts();
    match new_paq.parse() {
        Ok(paq) => {
            parts.path_and_query = Some(paq);
            match axum::http::Uri::from_parts(parts) {
                Ok(new_uri) => {
                    *req.uri_mut() = new_uri;
                    req.extensions_mut().insert(RequestedGuildId(gid));
                }
                Err(_) => {
                    return ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "Malformed guild-scoped request URI.",
                    )
                    .into_response();
                }
            }
        }
        Err(_) => {
            return ApiError::new(
                StatusCode::BAD_REQUEST,
                "Malformed guild-scoped request URI.",
            )
            .into_response();
        }
    }

    next.run(req).await
}

async fn csrf_public_member_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let allowed_csv = state.config.all_allowed_origins().join(",");
    enforce_csrf(&state, req, next, &allowed_csv, true).await
}

async fn csrf_staff_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let allowed_csv = state.config.dashboard_origins().join(",");
    enforce_csrf(&state, req, next, &allowed_csv, false).await
}

/// CSRF guard on mutating `/api/*` requests (`POST`, `PUT`, `PATCH`, `DELETE`):
/// requires the non-safelisted `X-Requested-With: fetch` header (defeating simple `<form>` / `no-cors` CSRF)
/// and verifies any `Origin` header matches the tier's allowed origins (or exact same-origin `Host`).
async fn enforce_csrf(
    state: &AppState,
    req: Request,
    next: Next,
    allowed_origins_csv: &str,
    allow_public_qa_bearer: bool,
) -> Response {
    if matches!(
        *req.method(),
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) {
        // Server-to-server Bearer API key callers on `/api/public/qa/*` authenticate via
        // a non-ambient `Authorization: Bearer` header (immune to browser cookie CSRF),
        // so they do not require the browser `X-Requested-With` header.
        let is_verified_public_qa_bearer = allow_public_qa_bearer
            && req.uri().path().starts_with("/public/qa/")
            && req
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|raw| {
                    let t = raw.trim();
                    t.strip_prefix("Bearer ")
                        .or_else(|| t.strip_prefix("bearer "))
                        .map(str::trim)
                })
                .is_some_and(|provided| {
                    state
                        .config
                        .public_qa_api_key
                        .as_deref()
                        .filter(|k| !k.is_empty())
                        .is_some_and(|expected| auth::constant_time_token_eq(provided, expected))
                });

        let has_xrw = req
            .headers()
            .get("x-requested-with")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| !v.trim().is_empty());

        if !has_xrw && !is_verified_public_qa_bearer {
            return ApiError::new(
                StatusCode::FORBIDDEN,
                "Missing required X-Requested-With header.",
            )
            .into_response();
        }

        if let Some(origin_hdr) = req.headers().get(header::ORIGIN) {
            let Ok(origin) = origin_hdr.to_str() else {
                return ApiError::new(
                    StatusCode::FORBIDDEN,
                    "Malformed Origin header blocked by CSRF policy.",
                )
                .into_response();
            };
            let require_https = state
                .config
                .discord_redirect_uri
                .as_deref()
                .is_some_and(|u| u.starts_with("https://"));
            let request_host = req
                .headers()
                .get(header::HOST)
                .and_then(|v| v.to_str().ok());
            let allowed =
                is_allowed_origin(origin, allowed_origins_csv, request_host, require_https);
            if !allowed {
                return ApiError::new(
                    StatusCode::FORBIDDEN,
                    "Cross-origin request blocked by CSRF policy.",
                )
                .into_response();
            }
        }
    }

    next.run(req).await
}

fn is_allowed_origin(
    origin: &str,
    configured_origins: &str,
    request_host: Option<&str>,
    require_https: bool,
) -> bool {
    let normalized = origin.trim().trim_end_matches('/');
    if configured_origins
        .split(',')
        .map(|s| s.trim().trim_end_matches('/'))
        .any(|allowed| !allowed.is_empty() && allowed.eq_ignore_ascii_case(normalized))
    {
        return true;
    }

    // Also allow exact same-origin requests when the React SPA is served directly by Axum,
    // enforcing valid HTTP(S) schemes (and HTTPS-only when OAuth2 redirect URI is HTTPS).
    if let Some(host) = request_host
        && let Ok(parsed) = url::Url::parse(normalized)
        && let Some(origin_host) = parsed.host_str()
    {
        let scheme_ok = if require_https {
            parsed.scheme() == "https"
        } else {
            matches!(parsed.scheme(), "http" | "https")
        };
        if !scheme_ok
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || (!parsed.path().is_empty() && parsed.path() != "/")
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return false;
        }
        let origin_authority = match parsed.port() {
            Some(p) => format!("{origin_host}:{p}"),
            None => origin_host.to_string(),
        };
        if origin_authority.eq_ignore_ascii_case(host.trim()) {
            return true;
        }
    }

    false
}

/// Apply standard HTTP security headers to all API and static SPA responses.
async fn security_headers_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let is_api = req.uri().path().starts_with("/api/");
    let https_mode = state
        .config
        .discord_redirect_uri
        .as_deref()
        .is_some_and(|u| u.starts_with("https://"));
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();

    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; img-src 'self' https://cdn.discordapp.com https://media.discordapp.net data:; style-src 'self' 'unsafe-inline'; script-src 'self'; connect-src 'self'; base-uri 'self'; form-action 'self'; object-src 'none'; frame-ancestors 'none'",
        ),
    );
    if https_mode {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        );
    }
    if is_api && !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }

    resp
}

async fn get_health(State(state): State<AppState>) -> (StatusCode, Json<HealthResponse>) {
    let db_ok = sqlx::query_scalar::<_, i64>("SELECT 1::bigint")
        .fetch_one(&state.pool)
        .await
        .is_ok();
    let bot_logged_in = state.runtime.read().await.logged_in;

    if db_ok {
        (
            StatusCode::OK,
            Json(HealthResponse {
                ok: true,
                db: "ok",
                bot_logged_in,
            }),
        )
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(HealthResponse {
                ok: false,
                db: "error",
                bot_logged_in,
            }),
        )
    }
}

async fn get_status(
    OptionalMemberAuth(member): OptionalMemberAuth,
    State(state): State<AppState>,
) -> Json<StatusResponse> {
    let runtime = state.runtime.read().await;
    let auth_required = !state.config.local_unauthenticated_bypass_enabled();
    let disclose_missing = state.config.local_unauthenticated_bypass_enabled()
        || member.as_ref().is_some_and(|m| m.is_staff);

    Json(StatusResponse {
        logged_in: runtime.logged_in,
        bot_tag: runtime.bot_tag.clone(),
        bot_id: runtime.bot_id.clone(),
        started_at: runtime.started_at.to_rfc3339(),
        missing_config: if disclose_missing {
            state.missing_config.clone()
        } else {
            Vec::new()
        },
        oauth_configured: state.config.oauth_configured(),
        auth_required,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_validation_enforces_scheme_authority_and_https_mode() {
        // Explicit configured origin match
        assert!(is_allowed_origin(
            "https://dash.example.com",
            "https://dash.example.com, http://localhost:5173",
            Some("api.example.com"),
            true
        ));
        // Same-origin SPA match over HTTP in local mode
        assert!(is_allowed_origin(
            "http://localhost:8080",
            "http://localhost:5173",
            Some("localhost:8080"),
            false
        ));
        // HTTPS-required mode rejects plain HTTP same-host origin
        assert!(!is_allowed_origin(
            "http://bot.example.com",
            "https://dash.example.com",
            Some("bot.example.com"),
            true
        ));
        assert!(is_allowed_origin(
            "https://bot.example.com",
            "https://dash.example.com",
            Some("bot.example.com"),
            true
        ));
        // Reject non-HTTP(S) schemes, userinfo, and paths/queries
        for bad in [
            "ftp://bot.example.com",
            "javascript://bot.example.com",
            "https://evil@bot.example.com",
            "https://bot.example.com/path",
            "https://bot.example.com?x=1",
            "null",
        ] {
            assert!(
                !is_allowed_origin(
                    bad,
                    "https://dash.example.com",
                    Some("bot.example.com"),
                    false
                ),
                "expected origin to be rejected: {bad}"
            );
        }
    }

    #[test]
    fn nul_byte_detectors_catch_smuggled_nuls_without_false_positives() {
        // Paths
        assert!(path_contains_nul("/public/qa/questions/bad%00id"));
        assert!(path_contains_nul("/public/qa/questions/bad%%00id"));
        assert!(!path_contains_nul("/public/qa/questions/literal%2500id"));
        assert!(!path_contains_nul("/public/qa/questions/normal-123"));

        // Queries
        assert!(query_contains_nul("q=%00"));
        assert!(query_contains_nul("q=hello%00world"));
        assert!(query_contains_nul("q=%%00"));
        assert!(query_contains_nul("%00=value"));
        assert!(!query_contains_nul("q=%2500"));
        assert!(!query_contains_nul("q=hello+world&page=2"));

        // JSON bodies
        assert!(body_contains_nul(
            br#"{"reason":"Spam\u0000paste","duration_minutes":60}"#,
            Some("application/json"),
        ));
        assert!(body_contains_nul(
            br#"{"bad\u0000key":"value"}"#,
            Some("application/json; charset=utf-8"),
        ));
        assert!(body_contains_nul(
            b"{\"reason\":\"raw\0nul\"}",
            Some("application/json"),
        ));
        // Escaped literal backslash + `u0000` (`\\u0000`) decodes to literal `\u0000`, NOT NUL!
        assert!(!body_contains_nul(
            br#"{"body":"Avoid \\u0000 in Postgres"}"#,
            Some("application/json"),
        ));
        // Normal JSON body with UTF-8 emoji
        assert!(!body_contains_nul(
            r#"{"reason":"Clean moderation note 🍅"}"#.as_bytes(),
            Some("application/json"),
        ));
        // Form-urlencoded body
        assert!(body_contains_nul(
            b"reason=hello%00world",
            Some("application/x-www-form-urlencoded"),
        ));
        assert!(!body_contains_nul(
            b"reason=hello%2500world",
            Some("application/x-www-form-urlencoded"),
        ));
    }
}

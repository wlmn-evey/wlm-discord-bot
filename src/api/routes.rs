use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use futures_util::stream;
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serenity::all::{Color, CreateEmbed, CreateMessage};
use serenity::model::channel::ChannelType;
use serenity::model::id::{ChannelId, GuildId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use serenity::model::user::OnlineStatus;
use tokio::io::AsyncReadExt;
use tracing::{error, info, warn};

use crate::api::auth::{AdminAuth, ApiError, ModeratorAuth, StaffAuth, WelcomeWagonAuth};
use crate::bot::approval::{build_pronoun_nickname, post_waiting_room_panel};
use crate::bot::moderation::{check_member_hierarchy_in_guild, send_mod_log};
use crate::bot::sam::{SamError, run_sam_appraisal, test_google_sheets_connection};
use crate::bot::welcome_wagon::run_suggest_graduates_once;
use crate::config::is_valid_spreadsheet_id;
use crate::db;
use crate::db::moderation::{ModerationLogFilter, ModerationLogRow};
use crate::db::notes::MemberNoteRow;
use crate::db::sam::SamChannelReport;
use crate::db::settings::UpdateGuildSettings;
use crate::db::tomato::{TomatoEconomySummary, TomatoStatField};
use crate::db::warnings::{FlagType, WarningFilter, WarningRow};
use crate::serde_snowflake::{from_db_id, normalize_reason, parse_snowflake, truncate_chars};
use crate::state::AppState;

// ---------------------------------------------------------------------------
// Shared Live Guild Entity Resolver
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ResolvedEntities {
    users: HashMap<u64, (String, Option<String>)>, // uid -> (display_name, avatar_url)
    channels: HashMap<u64, String>,                // cid -> channel_name
}

impl ResolvedEntities {
    fn user_name(&self, raw_id: i64) -> String {
        if raw_id == 0 {
            return "System / Local Dev".to_string();
        }
        let Some(uid) = from_db_id(raw_id) else {
            return format!("User {raw_id}");
        };
        self.users
            .get(&uid.get())
            .map(|(name, _)| name.clone())
            .unwrap_or_else(|| format!("User {}", uid.get()))
    }

    fn user_avatar(&self, raw_id: i64) -> Option<String> {
        let uid = from_db_id(raw_id)?;
        self.users.get(&uid.get()).and_then(|(_, av)| av.clone())
    }

    fn channel_name(&self, raw_id: i64) -> String {
        let Some(cid) = from_db_id(raw_id) else {
            return format!("#{raw_id}");
        };
        self.channels
            .get(&cid.get())
            .map(|name| format!("#{name}"))
            .unwrap_or_else(|| format!("#{}", cid.get()))
    }
}

async fn resolve_guild_entities(
    state: &AppState,
    user_ids: &HashSet<u64>,
    channel_ids: &HashSet<u64>,
) -> ResolvedEntities {
    let (Some(gid), Some(handle)) = (state.config.guild_id, state.discord_handle().await) else {
        return ResolvedEntities::default();
    };

    handle
        .cache
        .guild(GuildId::new(gid))
        .map(|g| {
            let mut users = HashMap::new();
            for &uid in user_ids {
                if let Some(nz) = std::num::NonZeroU64::new(uid)
                    && let Some(m) = g.members.get(&UserId::from(nz))
                {
                    users.insert(uid, (m.display_name().to_string(), Some(m.face())));
                }
            }
            let mut channels = HashMap::new();
            for &cid in channel_ids {
                if let Some(nz) = std::num::NonZeroU64::new(cid) {
                    let ch_id = ChannelId::from(nz);
                    if let Some(c) = g.channels.get(&ch_id) {
                        channels.insert(cid, c.name.clone());
                    } else if let Some(t) = g.threads.iter().find(|t| t.id == ch_id) {
                        channels.insert(cid, t.name.clone());
                    }
                }
            }
            ResolvedEntities { users, channels }
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Response & Request DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct WarningDto {
    pub id: i64,
    pub guild_id: String,
    pub channel_id: Option<String>,
    pub channel_name: Option<String>,
    pub user_id: Option<String>,
    pub user_name: Option<String>,
    pub user_avatar_url: Option<String>,
    pub moderator_id: String,
    pub moderator_name: String,
    pub reason: String,
    pub warning_type: String,
    pub is_active: bool,
    pub created_at: String,
    pub resolved_by: Option<String>,
    pub resolved_by_name: Option<String>,
    pub resolved_at: Option<String>,
    pub resolution_note: Option<String>,
}

fn enrich_warnings(rows: Vec<WarningRow>, entities: &ResolvedEntities) -> Vec<WarningDto> {
    rows.into_iter()
        .map(|w| WarningDto {
            id: w.id,
            guild_id: w.guild_id.to_string(),
            channel_name: w.channel_id.map(|cid| entities.channel_name(cid)),
            channel_id: w.channel_id.map(|cid| cid.to_string()),
            user_name: w.user_id.map(|uid| entities.user_name(uid)),
            user_avatar_url: w.user_id.and_then(|uid| entities.user_avatar(uid)),
            user_id: w.user_id.map(|uid| uid.to_string()),
            moderator_name: entities.user_name(w.moderator_id),
            moderator_id: w.moderator_id.to_string(),
            reason: w.reason,
            warning_type: w.warning_type,
            is_active: w.is_active,
            created_at: w.created_at,
            resolved_by_name: w.resolved_by.map(|rid| entities.user_name(rid)),
            resolved_by: w.resolved_by.map(|rid| rid.to_string()),
            resolved_at: w.resolved_at,
            resolution_note: w.resolution_note,
        })
        .collect()
}

#[derive(Debug, Serialize)]
pub struct ModerationLogDto {
    pub id: i64,
    pub guild_id: String,
    pub action: String,
    pub target_user_id: Option<String>,
    pub target_user_name: Option<String>,
    pub channel_id: Option<String>,
    pub channel_name: Option<String>,
    pub moderator_id: String,
    pub moderator_name: String,
    pub reason: String,
    pub created_at: String,
}

fn enrich_mod_logs(
    rows: Vec<ModerationLogRow>,
    entities: &ResolvedEntities,
) -> Vec<ModerationLogDto> {
    rows.into_iter()
        .map(|r| ModerationLogDto {
            id: r.id,
            guild_id: r.guild_id.to_string(),
            action: r.action,
            target_user_name: r.target_user_id.map(|uid| entities.user_name(uid)),
            target_user_id: r.target_user_id.map(|uid| uid.to_string()),
            channel_name: r.channel_id.map(|cid| entities.channel_name(cid)),
            channel_id: r.channel_id.map(|cid| cid.to_string()),
            moderator_name: entities.user_name(r.moderator_id),
            moderator_id: r.moderator_id.to_string(),
            reason: r.reason,
            created_at: r.created_at,
        })
        .collect()
}

#[derive(Debug, Serialize)]
pub struct OverviewResponse {
    pub bot_logged_in: bool,
    pub bot_error: Option<String>,
    pub uptime_seconds: i64,
    pub guild_name: Option<String>,
    pub total_members: u64,
    pub cached_members: usize,
    pub online_members: usize,
    pub new_in_town_count: usize,
    pub ready_for_graduation_count: usize,
    pub open_flags_count: i64,
    pub sam_channels_count: usize,
    pub avg_sam_health_score: Option<f64>,
    pub recent_flags: Vec<WarningDto>,
}

#[derive(Debug, Serialize)]
pub struct GuildChannelMeta {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub parent_id: Option<String>,
    pub parent_name: Option<String>,
    pub bot_can_view: bool,
    pub bot_can_send: bool,
}

#[derive(Debug, Serialize)]
pub struct GuildRoleMeta {
    pub id: String,
    pub name: String,
    pub color: u32,
    pub position: u16,
    pub managed: bool,
}

#[derive(Debug, Serialize)]
pub struct GuildMetadataResponse {
    pub guild_id: Option<String>,
    pub guild_name: Option<String>,
    pub bot_connected: bool,
    pub cached_members: usize,
    pub total_members: u64,
    pub channels: Vec<GuildChannelMeta>,
    pub roles: Vec<GuildRoleMeta>,
}

#[derive(Debug, Serialize)]
pub struct WelcomeWagonMemberDto {
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub avatar_url: String,
    pub joined_at: Option<String>,
    pub message_count: i64,
    pub ready_for_graduation: bool,
    pub graduation_queued: bool,
    pub queued_at: Option<String>,
    pub queued_by_name: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct QueuedGraduationDto {
    pub user_id: String,
    pub user_name: String,
    pub requested_by: Option<String>,
    pub requested_by_name: Option<String>,
    pub added_at: String,
}

#[derive(Debug, Serialize)]
pub struct WelcomeWagonResponse {
    pub bot_connected: bool,
    pub graduation_threshold: i64,
    pub ready_count: usize,
    pub queued_count: usize,
    pub pending_queue: Vec<QueuedGraduationDto>,
    pub members: Vec<WelcomeWagonMemberDto>,
}

#[derive(Debug, Serialize)]
pub struct GraduateResponse {
    pub status: String,
    pub user_id: String,
}

#[derive(Debug, Deserialize)]
pub struct BatchGraduateRequest {
    pub user_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct BatchGraduateResponse {
    pub graduated: Vec<String>,
    pub queued: Vec<String>,
    pub skipped: Vec<String>,
    pub failed: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct WaitingRoomMemberDto {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_url: String,
    pub joined_at: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WaitingRoomResponse {
    pub bot_connected: bool,
    pub count: usize,
    pub members: Vec<WaitingRoomMemberDto>,
}

#[derive(Debug, Serialize)]
pub struct SendReportResponse {
    pub suggested_count: usize,
}

#[derive(Debug, Deserialize, Default)]
pub struct FlagsQuery {
    #[serde(default)]
    pub active_only: Option<bool>,
    pub status: Option<String>,
    pub severity: Option<String>,
    pub scope: Option<String>,
    pub user_id: Option<String>,
    pub channel_id: Option<String>,
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct FlagsResponse {
    pub active_count: i64,
    pub total_count: i64,
    pub warnings: Vec<WarningDto>,
}

#[derive(Debug, Deserialize, Default)]
pub struct ResolveFlagRequest {
    pub resolution_note: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct FlagMutationResponse {
    pub updated: bool,
    pub active_count: i64,
}

#[derive(Debug, Deserialize)]
pub struct CreateWarningRequest {
    pub user_id: String,
    pub severity: String,
    pub reason: String,
    #[serde(default = "default_true")]
    pub dm_user: bool,
}

#[derive(Debug, Serialize)]
pub struct CreateWarningResponse {
    pub id: i64,
    pub dm_sent: bool,
    pub active_user_warnings: i64,
    pub total_user_warnings: i64,
}

#[derive(Debug, Deserialize, Default)]
pub struct ModLogsQuery {
    pub action: Option<String>,
    pub target_user_id: Option<String>,
    pub moderator_id: Option<String>,
    pub channel_id: Option<String>,
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct ModerationLogsResponse {
    pub total_count: i64,
    pub available_actions: Vec<String>,
    pub logs: Vec<ModerationLogDto>,
}

#[derive(Debug, Deserialize, Default)]
pub struct MemberSearchQuery {
    pub q: Option<String>,
    pub role_id: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct MemberSummaryDto {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_url: String,
    pub joined_at: Option<String>,
    pub role_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct MemberSearchResponse {
    pub members: Vec<MemberSummaryDto>,
}

#[derive(Debug, Serialize)]
pub struct MemberDossierResponse {
    pub user_id: String,
    pub in_guild: bool,
    pub member: Option<MemberSummaryDto>,
    pub xp: i64,
    pub level: i64,
    pub rank: Option<i64>,
    pub is_approved: bool,
    pub message_count: i64,
    pub warnings: Vec<WarningDto>,
    pub notes: Vec<MemberNoteRow>,
    pub legacy_notes: Option<String>,
    pub recent_mod_logs: Vec<ModerationLogDto>,
}

#[derive(Debug, Deserialize)]
pub struct CreateNoteRequest {
    pub content: String,
}

#[derive(Debug, Deserialize, Default)]
pub struct CommunityQuery {
    pub xp_limit: Option<i64>,
    pub xp_offset: Option<i64>,
    pub tomato_limit: Option<i64>,
    pub tomato_offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct LevelLeaderDto {
    pub rank: usize,
    pub user_id: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub level: i64,
    pub xp: i64,
    pub xp_into_level: i64,
    pub xp_for_next_level: i64,
}

#[derive(Debug, Serialize)]
pub struct TomatoLeaderDto {
    pub rank: usize,
    pub user_id: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub thrown: i64,
    pub landed: i64,
    pub dodged: i64,
    pub times_hit: i64,
    pub coins: i64,
}

#[derive(Debug, Serialize)]
pub struct CommunityStatsResponse {
    pub total_ranked_users: i64,
    pub xp_leaderboard: Vec<LevelLeaderDto>,
    pub tomato_economy: TomatoEconomySummary,
    pub top_throwers: Vec<TomatoLeaderDto>,
    pub top_dodgers: Vec<TomatoLeaderDto>,
    pub top_coins: Vec<TomatoLeaderDto>,
}

#[derive(Debug, Serialize)]
pub struct SamReportsResponse {
    pub reports: Vec<SamChannelReport>,
    pub avg_score: Option<f64>,
    pub underutilized_count: usize,
    pub sheets_configured: bool,
    pub appraisal_in_progress: bool,
    pub last_appraised_at: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SamRefreshResponse {
    pub reports: Vec<SamChannelReport>,
    pub sheets_synced: bool,
    pub sheets_error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ConfigResponse {
    pub guild_id: Option<String>,
    pub welcome_graduation_threshold: i64,
    pub welcome_wagon_report_channel_id: Option<String>,
    pub pronoun_regex: String,
    pub pronoun_format_hint: Option<String>,
    pub gsheet_spreadsheet_id: Option<String>,
    pub gsheet_worksheet_name: String,
    pub mod_log_channel_id: Option<String>,
    pub flag_alert_channel_id: Option<String>,
    pub level_up_channel_id: Option<String>,
    pub level_up_announcements: bool,
    pub sam_excluded_channel_ids: Vec<String>,
    pub sam_excluded_category_ids: Vec<String>,
    pub sheets_key_present: bool,
    pub oauth_configured: bool,
    pub session_secret_ephemeral: bool,
    pub updated_at: Option<String>,
    pub approval_waiting_room_channel_id: Option<String>,
    pub approval_unapproved_role_id: Option<String>,
    pub approval_member_role_id: Option<String>,
    pub welcome_wagon_role_id: Option<String>,
    pub welcome_new_in_town_role_id: Option<String>,
    pub flag_moderator_role_ids: Vec<String>,
    pub flag_notify_user_ids: Vec<String>,
}

/// 3-state JSON patch field that distinguishes an omitted key (`Missing`),
/// an explicit `null` (`Null`), and a provided value (`Value`).
#[derive(Debug, Default)]
pub enum PatchField<T> {
    #[default]
    Missing,
    Null,
    Value(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for PatchField<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Option::<T>::deserialize(deserializer).map(|opt| match opt {
            Some(v) => PatchField::Value(v),
            None => PatchField::Null,
        })
    }
}

#[derive(Debug, Deserialize)]
pub struct ConfigUpdateRequest {
    pub welcome_graduation_threshold: i64,
    #[serde(default)]
    pub welcome_wagon_report_channel_id: PatchField<String>,
    pub pronoun_regex: String,
    #[serde(default)]
    pub pronoun_format_hint: PatchField<String>,
    #[serde(default)]
    pub gsheet_spreadsheet_id: PatchField<String>,
    pub gsheet_worksheet_name: String,
    #[serde(default)]
    pub mod_log_channel_id: PatchField<String>,
    #[serde(default)]
    pub flag_alert_channel_id: PatchField<String>,
    #[serde(default)]
    pub level_up_channel_id: PatchField<String>,
    #[serde(default = "default_true")]
    pub level_up_announcements: bool,
    #[serde(default)]
    pub sam_excluded_channel_ids: Option<Vec<String>>,
    #[serde(default)]
    pub sam_excluded_category_ids: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct TestPronounRegexRequest {
    pub pattern: String,
    #[serde(default)]
    pub sample_nicknames: Vec<String>,
    #[serde(default)]
    pub dry_run_guild: bool,
}

#[derive(Debug, Serialize)]
pub struct SampleRegexCheck {
    pub input: String,
    pub matches: bool,
}

#[derive(Debug, Serialize)]
pub struct TestPronounRegexResponse {
    pub valid: bool,
    pub error: Option<String>,
    pub sample_results: Vec<SampleRegexCheck>,
    pub guild_checked: usize,
    pub guild_would_fail_count: usize,
    pub sample_failing_members: Vec<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct TestSheetsRequest {
    pub spreadsheet_id: Option<String>,
    pub worksheet_name: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct TestSheetsResponse {
    pub ok: bool,
    pub service_account_email: Option<String>,
    pub spreadsheet_title: Option<String>,
    pub worksheet_exists: Option<bool>,
    pub available_worksheets: Vec<String>,
    pub error: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct SetupWaitingRoomRequest {
    pub channel_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ActionResultResponse {
    pub ok: bool,
    pub message: String,
}

fn default_true() -> bool {
    true
}

struct CachedNewMember {
    user_id: u64,
    username: String,
    display_name: String,
    avatar_url: String,
    joined_at: Option<String>,
}

fn internal_db_error(context: &str, err: impl std::fmt::Display) -> ApiError {
    error!(context, error = %err, "Internal database error");
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "An internal database error occurred.",
    )
}

// ---------------------------------------------------------------------------
// Overview & Guild Metadata
// ---------------------------------------------------------------------------

pub async fn get_overview(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<OverviewResponse>, ApiError> {
    let (bot_logged_in, bot_error, uptime_seconds) = {
        let rt = state.runtime.read().await;
        (
            rt.logged_in,
            rt.last_error.clone(),
            Utc::now()
                .signed_duration_since(rt.started_at)
                .num_seconds()
                .max(0),
        )
    };
    let guild_id_raw = state.config.guild_id;
    let threshold = match guild_id_raw {
        Some(gid) => resolve_graduation_threshold(&state, gid).await,
        None => state.config.welcome_graduation_threshold,
    };

    let (guild_name, total_members, cached_members, online_members, new_member_ids) =
        if let (Some(gid), Some(handle)) = (guild_id_raw, state.discord_handle().await) {
            let new_role = state.config.welcome_new_in_town_role_id.map(RoleId::new);
            handle
                .cache
                .guild(GuildId::new(gid))
                .map(|g| {
                    let online = g
                        .presences
                        .values()
                        .filter(|p| {
                            matches!(
                                p.status,
                                OnlineStatus::Online
                                    | OnlineStatus::Idle
                                    | OnlineStatus::DoNotDisturb
                            )
                        })
                        .count();
                    let new_ids: Vec<u64> = new_role
                        .map(|rid| {
                            g.members
                                .values()
                                .filter(|m| !m.user.bot && m.roles.contains(&rid))
                                .map(|m| m.user.id.get())
                                .collect()
                        })
                        .unwrap_or_default();
                    (
                        Some(g.name.clone()),
                        g.member_count,
                        g.members.len(),
                        online,
                        new_ids,
                    )
                })
                .unwrap_or((None, 0, 0, 0, vec![]))
        } else {
            (None, 0, 0, 0, vec![])
        };

    let new_in_town_count = new_member_ids.len();
    let ready_for_graduation_count = if new_member_ids.is_empty() {
        0
    } else {
        let counts = db::activity::get_all_message_counts(&state.pool)
            .await
            .unwrap_or_default();
        new_member_ids
            .iter()
            .filter(|uid| counts.get(uid).copied().unwrap_or(0) >= threshold)
            .count()
    };

    let (open_flags_count, recent_rows, sam_reports) = if let Some(gid) = guild_id_raw {
        let open = db::warnings::count_active_flags(&state.pool, gid)
            .await
            .map_err(|err| internal_db_error("count_active_flags", err))?;
        let recent = if staff.capabilities.can_moderate() {
            db::warnings::list_recent_warnings(&state.pool, gid, 10)
                .await
                .map_err(|err| internal_db_error("list_recent_warnings", err))?
        } else {
            vec![]
        };
        let reports = db::sam::list_reports(&state.pool, gid)
            .await
            .map_err(|err| internal_db_error("list_reports", err))?;
        (open, recent, reports)
    } else {
        (0, vec![], vec![])
    };

    let recent_flags = enrich_warning_rows(&state, recent_rows).await;
    let sam_channels_count = sam_reports.len();
    let avg_sam_health_score = if sam_reports.is_empty() {
        None
    } else {
        let sum: i64 = sam_reports.iter().map(|r| r.health_score).sum();
        Some((sum as f64 / sam_reports.len() as f64 * 10.0).round() / 10.0)
    };

    Ok(Json(OverviewResponse {
        bot_logged_in,
        bot_error,
        uptime_seconds,
        guild_name,
        total_members,
        cached_members,
        online_members,
        new_in_town_count,
        ready_for_graduation_count,
        open_flags_count,
        sam_channels_count,
        avg_sam_health_score,
        recent_flags,
    }))
}

pub async fn get_guild_metadata(
    _auth: StaffAuth,
    State(state): State<AppState>,
) -> Json<GuildMetadataResponse> {
    let Some(gid) = state.config.guild_id else {
        return Json(GuildMetadataResponse {
            guild_id: None,
            guild_name: None,
            bot_connected: false,
            cached_members: 0,
            total_members: 0,
            channels: vec![],
            roles: vec![],
        });
    };

    let Some(handle) = state.discord_handle().await else {
        return Json(GuildMetadataResponse {
            guild_id: Some(gid.to_string()),
            guild_name: None,
            bot_connected: false,
            cached_members: 0,
            total_members: 0,
            channels: vec![],
            roles: vec![],
        });
    };

    let bot_uid = handle.cache.current_user().id;
    let meta = handle.cache.guild(GuildId::new(gid)).map(|g| {
        let bot_member = g.members.get(&bot_uid);
        let mut channels: Vec<GuildChannelMeta> = g
            .channels
            .values()
            .map(|c| {
                let kind = match c.kind {
                    ChannelType::Text => "text",
                    ChannelType::News => "news",
                    ChannelType::Voice => "voice",
                    ChannelType::Stage => "stage",
                    ChannelType::Category => "category",
                    ChannelType::Forum => "forum",
                    _ => "other",
                }
                .to_string();
                let parent_name = c
                    .parent_id
                    .and_then(|pid| g.channels.get(&pid).map(|p| p.name.clone()));
                let (bot_can_view, bot_can_send) = match bot_member {
                    Some(bm) => {
                        let perms = g.user_permissions_in(c, bm);
                        (
                            perms.contains(Permissions::VIEW_CHANNEL),
                            perms.contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES),
                        )
                    }
                    None => (false, false),
                };
                GuildChannelMeta {
                    id: c.id.get().to_string(),
                    name: c.name.clone(),
                    kind,
                    parent_id: c.parent_id.map(|p| p.get().to_string()),
                    parent_name,
                    bot_can_view,
                    bot_can_send,
                }
            })
            .collect();
        channels.sort_by(|a, b| {
            a.kind
                .cmp(&b.kind)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });

        let mut roles: Vec<GuildRoleMeta> = g
            .roles
            .values()
            .filter(|r| r.id.get() != gid) // omit @everyone
            .map(|r| GuildRoleMeta {
                id: r.id.get().to_string(),
                name: r.name.clone(),
                color: r.colour.0,
                position: r.position,
                managed: r.managed,
            })
            .collect();
        roles.sort_by_key(|a| std::cmp::Reverse(a.position));

        GuildMetadataResponse {
            guild_id: Some(gid.to_string()),
            guild_name: Some(g.name.clone()),
            bot_connected: true,
            cached_members: g.members.len(),
            total_members: g.member_count,
            channels,
            roles,
        }
    });

    Json(meta.unwrap_or(GuildMetadataResponse {
        guild_id: Some(gid.to_string()),
        guild_name: None,
        bot_connected: false,
        cached_members: 0,
        total_members: 0,
        channels: vec![],
        roles: vec![],
    }))
}

// ---------------------------------------------------------------------------
// Welcome Wagon Workflows
// ---------------------------------------------------------------------------

pub async fn get_new_members(
    _auth: WelcomeWagonAuth,
    State(state): State<AppState>,
) -> Result<Json<WelcomeWagonResponse>, ApiError> {
    let Some(guild_id_raw) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };
    let Some(role_id_raw) = state.config.welcome_new_in_town_role_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "WELCOME_NEW_IN_TOWN_ROLE_ID is not configured.",
        ));
    };

    let threshold = resolve_graduation_threshold(&state, guild_id_raw).await;
    let queued_rows = db::graduations::list_pending_graduations(&state.pool)
        .await
        .map_err(|err| internal_db_error("list_pending_graduations", err))?;

    let mut queue_user_ids: HashSet<u64> = HashSet::new();
    for q in &queued_rows {
        if let Some(uid) = from_db_id(q.user_id) {
            queue_user_ids.insert(uid.get());
        }
        if let Some(req) = q.requested_by.and_then(from_db_id) {
            queue_user_ids.insert(req.get());
        }
    }
    let queue_entities = resolve_guild_entities(&state, &queue_user_ids, &HashSet::new()).await;
    let queued_map: HashMap<u64, (&str, Option<String>)> = queued_rows
        .iter()
        .filter_map(|q| {
            let uid = from_db_id(q.user_id)?.get();
            let by_name = q.requested_by.map(|rid| queue_entities.user_name(rid));
            Some((uid, (q.added_at.as_str(), by_name)))
        })
        .collect();

    let pending_queue: Vec<QueuedGraduationDto> = queued_rows
        .iter()
        .map(|q| QueuedGraduationDto {
            user_id: q.user_id.to_string(),
            user_name: queue_entities.user_name(q.user_id),
            requested_by: q.requested_by.map(|r| r.to_string()),
            requested_by_name: q.requested_by.map(|r| queue_entities.user_name(r)),
            added_at: q.added_at.clone(),
        })
        .collect();

    let Some(handle) = state.discord_handle().await else {
        // Gracefully return pending queue even when bot is offline instead of hard 503.
        return Ok(Json(WelcomeWagonResponse {
            bot_connected: false,
            graduation_threshold: threshold,
            ready_count: 0,
            queued_count: pending_queue.len(),
            pending_queue,
            members: vec![],
        }));
    };

    let role_id = RoleId::new(role_id_raw);
    let raw_members: Vec<CachedNewMember> = handle
        .cache
        .guild(GuildId::new(guild_id_raw))
        .map(|guild| {
            guild
                .members
                .values()
                .filter(|m| !m.user.bot && m.roles.contains(&role_id))
                .map(|m| CachedNewMember {
                    user_id: m.user.id.get(),
                    username: m.user.name.clone(),
                    display_name: m.display_name().to_string(),
                    avatar_url: m.face(),
                    joined_at: m.joined_at.and_then(|ts| ts.to_rfc3339()),
                })
                .collect()
        })
        .unwrap_or_default();

    let counts = db::activity::get_all_message_counts(&state.pool)
        .await
        .map_err(|err| internal_db_error("get_all_message_counts", err))?;

    let mut members: Vec<WelcomeWagonMemberDto> = raw_members
        .into_iter()
        .map(|m| {
            let message_count = counts.get(&m.user_id).copied().unwrap_or(0);
            let queue_info = queued_map.get(&m.user_id);
            WelcomeWagonMemberDto {
                id: m.user_id.to_string(),
                name: m.username,
                display_name: m.display_name,
                avatar_url: m.avatar_url,
                joined_at: m.joined_at,
                message_count,
                ready_for_graduation: message_count >= threshold,
                graduation_queued: queue_info.is_some(),
                queued_at: queue_info.map(|(at, _)| (*at).to_string()),
                queued_by_name: queue_info.and_then(|(_, by)| by.clone()),
            }
        })
        .collect();

    members.sort_by(|a, b| {
        b.message_count.cmp(&a.message_count).then_with(|| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
        })
    });

    let ready_count = members.iter().filter(|m| m.ready_for_graduation).count();

    Ok(Json(WelcomeWagonResponse {
        bot_connected: true,
        graduation_threshold: threshold,
        ready_count,
        queued_count: pending_queue.len(),
        pending_queue,
        members,
    }))
}

pub async fn graduate_member(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
) -> Result<Json<GraduateResponse>, ApiError> {
    let user_id_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let user_id = user_id_nz.get();

    let Some(guild_id_raw) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };
    let Some(role_id_raw) = state.config.welcome_new_in_town_role_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "WELCOME_NEW_IN_TOWN_ROLE_ID is not configured.",
        ));
    };

    let staff_uid = staff.user_id.parse::<u64>().ok().filter(|&id| id > 0);
    let role_id = RoleId::new(role_id_raw);

    let handle = state.discord_handle().await;
    if let Some(handle) = handle {
        let guild_id = GuildId::new(guild_id_raw);
        // Verify member still carries New In Town (prevents duplicate audit entries).
        let cached_has_role = handle.cache.guild(guild_id).and_then(|g| {
            g.members
                .get(&UserId::from(user_id_nz))
                .map(|m| m.roles.contains(&role_id))
        });
        if cached_has_role == Some(false) {
            let _ = db::graduations::remove_from_queue(&state.pool, user_id as i64).await;
            return Err(ApiError::with_code(
                StatusCode::CONFLICT,
                "not_in_program",
                "This member is no longer in the New In Town program.",
            ));
        }

        let reason = format!("Graduated via Web Dashboard by {}", staff.display_name);
        handle
            .http
            .remove_member_role(guild_id, UserId::from(user_id_nz), role_id, Some(&reason))
            .await
            .map_err(|err| {
                if let serenity::Error::Http(ref http_err) = err
                    && http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND)
                {
                    return ApiError::new(
                        StatusCode::NOT_FOUND,
                        "Member was not found in the server.",
                    );
                }
                error!(user_id, error = %err, "Failed to remove New In Town role via API");
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Discord rejected role removal—verify bot permissions and role hierarchy.",
                )
            })?;

        let _ = db::graduations::remove_from_queue(&state.pool, user_id as i64).await;
        let _ = db::moderation::record_action(
            &state.pool,
            guild_id_raw,
            "graduate",
            Some(user_id),
            None,
            staff_uid.unwrap_or(0),
            &reason,
        )
        .await;

        info!(user_id, by = %staff.username, "Graduated member immediately via dashboard API");
        return Ok(Json(GraduateResponse {
            status: "graduated".to_string(),
            user_id: user_id.to_string(),
        }));
    }

    let inserted = db::graduations::enqueue_graduation(&state.pool, user_id, staff_uid)
        .await
        .map_err(|err| internal_db_error("enqueue_graduation", err))?;

    Ok(Json(GraduateResponse {
        status: if inserted { "queued" } else { "already_queued" }.to_string(),
        user_id: user_id.to_string(),
    }))
}

pub async fn graduate_members_batch(
    WelcomeWagonAuth(staff): WelcomeWagonAuth,
    State(state): State<AppState>,
    Json(payload): Json<BatchGraduateRequest>,
) -> Result<Json<BatchGraduateResponse>, ApiError> {
    if payload.user_ids.is_empty() || payload.user_ids.len() > 50 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Provide between 1 and 50 user IDs to graduate.",
        ));
    }

    let mut seen = HashSet::with_capacity(payload.user_ids.len());
    let mut graduated = Vec::new();
    let mut queued = Vec::new();
    let mut skipped = Vec::new();
    let mut failed = Vec::new();

    for uid_str in payload.user_ids {
        let trimmed = uid_str.trim().to_string();
        if !seen.insert(trimmed.clone()) {
            skipped.push(trimmed);
            continue;
        }
        match graduate_member(
            WelcomeWagonAuth(staff.clone()),
            State(state.clone()),
            AxumPath(trimmed.clone()),
        )
        .await
        {
            Ok(Json(res)) => match res.status.as_str() {
                "graduated" => graduated.push(res.user_id),
                "queued" | "already_queued" => queued.push(res.user_id),
                _ => skipped.push(res.user_id),
            },
            Err(err) if err.status == StatusCode::CONFLICT => skipped.push(trimmed),
            Err(_) => failed.push(trimmed),
        }
    }

    Ok(Json(BatchGraduateResponse {
        graduated,
        queued,
        skipped,
        failed,
    }))
}

pub async fn cancel_queued_graduation(
    _auth: WelcomeWagonAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let removed = db::graduations::remove_from_queue(&state.pool, uid_nz.get() as i64)
        .await
        .map_err(|err| internal_db_error("remove_from_queue", err))?;
    if !removed {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "No queued graduation found for that user.",
        ));
    }
    Ok(Json(
        serde_json::json!({ "cancelled": true, "user_id": uid_nz.get().to_string() }),
    ))
}

pub async fn get_graduation_history(
    _auth: WelcomeWagonAuth,
    State(state): State<AppState>,
    Query(query): Query<ModLogsQuery>,
) -> Result<Json<ModerationLogsResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Ok(Json(ModerationLogsResponse {
            total_count: 0,
            available_actions: vec!["graduate".into()],
            logs: vec![],
        }));
    };

    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = query.offset.unwrap_or(0).max(0);
    let (rows, total_count) = db::moderation::list_actions_filtered(
        &state.pool,
        gid,
        &ModerationLogFilter {
            action: Some("graduate"),
            limit,
            offset,
            ..Default::default()
        },
    )
    .await
    .map_err(|err| internal_db_error("list_graduation_history", err))?;

    let logs = enrich_mod_log_rows(&state, rows).await;
    Ok(Json(ModerationLogsResponse {
        total_count,
        available_actions: vec!["graduate".into()],
        logs,
    }))
}

pub async fn get_waiting_room_members(
    _auth: WelcomeWagonAuth,
    State(state): State<AppState>,
) -> Json<WaitingRoomResponse> {
    let (Some(gid), Some(unapproved_id), Some(handle)) = (
        state.config.guild_id,
        state.config.approval_unapproved_role_id,
        state.discord_handle().await,
    ) else {
        return Json(WaitingRoomResponse {
            bot_connected: false,
            count: 0,
            members: vec![],
        });
    };

    let unapproved_role = RoleId::new(unapproved_id);
    let mut members: Vec<WaitingRoomMemberDto> = handle
        .cache
        .guild(GuildId::new(gid))
        .map(|g| {
            g.members
                .values()
                .filter(|m| !m.user.bot && m.roles.contains(&unapproved_role))
                .map(|m| WaitingRoomMemberDto {
                    id: m.user.id.get().to_string(),
                    username: m.user.name.clone(),
                    display_name: m.display_name().to_string(),
                    avatar_url: m.face(),
                    joined_at: m.joined_at.and_then(|ts| ts.to_rfc3339()),
                })
                .collect()
        })
        .unwrap_or_default();
    members.sort_by(|a, b| a.joined_at.cmp(&b.joined_at));

    Json(WaitingRoomResponse {
        bot_connected: true,
        count: members.len(),
        members,
    })
}

pub async fn send_graduation_report(
    _auth: WelcomeWagonAuth,
    State(state): State<AppState>,
) -> Result<Json<SendReportResponse>, ApiError> {
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };
    let suggested_count = run_suggest_graduates_once(&handle.http, &handle.cache, &state)
        .await
        .map_err(|err| match err {
            crate::bot::welcome_wagon::SuggestReportError::Misconfigured(msg) => {
                ApiError::new(StatusCode::BAD_REQUEST, msg)
            }
            crate::bot::welcome_wagon::SuggestReportError::DiscordFailed(detail) => {
                warn!(error = %detail, "Discord rejected graduation report post");
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Discord rejected posting the graduation report—check report channel permissions.",
                )
            }
            crate::bot::welcome_wagon::SuggestReportError::DatabaseFailed(detail) => {
                error!(error = %detail, "Database error preparing graduation report");
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to query member activity counts for the graduation report.",
                )
            }
        })?;
    Ok(Json(SendReportResponse { suggested_count }))
}

// ---------------------------------------------------------------------------
// Flags, Warnings, Member Dossier & Moderation Logs
// ---------------------------------------------------------------------------

pub async fn get_flags(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<FlagsQuery>,
) -> Result<Json<FlagsResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Ok(Json(FlagsResponse {
            active_count: 0,
            total_count: 0,
            warnings: vec![],
        }));
    };

    let user_id = parse_optional_snowflake(query.user_id.as_deref(), "user_id")?;
    let channel_id = parse_optional_snowflake(query.channel_id.as_deref(), "channel_id")?;
    let severity = match query
        .severity
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some("yellow") => Some("yellow"),
        Some("red") => Some("red"),
        Some(_) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "severity must be 'yellow' or 'red'.",
            ));
        }
        None => None,
    };
    let scope = match query
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some("user") => Some("user"),
        Some("channel") => Some("channel"),
        Some(_) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "scope must be 'user' or 'channel'.",
            ));
        }
        None => None,
    };

    let active_only = match query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some("active") => Some(true),
        Some("resolved") => Some(false),
        Some("all") => None,
        Some(_) => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "status must be 'active', 'resolved', or 'all'.",
            ));
        }
        None => query.active_only.filter(|&b| b),
    };

    let active_count = db::warnings::count_active_flags(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("count_active_flags", err))?;

    let (rows, total_count) = db::warnings::list_warnings_filtered(
        &state.pool,
        gid,
        &WarningFilter {
            active_only,
            severity,
            scope,
            user_id,
            channel_id,
            search: query.q.as_deref(),
            limit: query.limit.unwrap_or(100),
            offset: query.offset.unwrap_or(0),
        },
    )
    .await
    .map_err(|err| internal_db_error("list_warnings_filtered", err))?;

    let warnings = enrich_warning_rows(&state, rows).await;
    Ok(Json(FlagsResponse {
        active_count,
        total_count,
        warnings,
    }))
}

pub async fn resolve_flag(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(flag_id): AxumPath<i64>,
    body: Bytes,
) -> Result<Json<FlagMutationResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };

    let payload: ResolveFlagRequest = if body.is_empty() {
        ResolveFlagRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid JSON body."))?
    };

    let existing = db::warnings::get_warning_by_id(&state.pool, gid, flag_id)
        .await
        .map_err(|err| internal_db_error("get_warning_by_id", err))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Flag or warning not found."))?;

    if !existing.is_active {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "already_resolved",
            "Flag or warning is already resolved.",
        ));
    }

    let cleaned_note = payload
        .resolution_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 300));

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let updated = db::warnings::resolve_warning(
        &state.pool,
        gid,
        flag_id,
        staff_uid,
        cleaned_note.as_deref(),
    )
    .await
    .map_err(|err| internal_db_error("resolve_warning", err))?;

    if !updated {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "already_resolved",
            "Flag or warning was already resolved.",
        ));
    }

    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = existing.channel_id.and_then(from_db_id).map(|n| n.get());
    let audit_msg = match &cleaned_note {
        Some(n) => format!("Resolved flag/warning #{flag_id} via dashboard: {n}"),
        None => format!("Resolved flag/warning #{flag_id} via dashboard"),
    };
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "flag_resolved",
        target_uid,
        target_cid,
        staff_uid,
        &audit_msg,
    )
    .await;

    let handle = state.discord_handle().await;
    if let Some(handle) = handle {
        let mut log_embed = CreateEmbed::new()
            .title(format!("✅ Flag/Warning #{flag_id} Resolved (Dashboard)"))
            .color(Color::DARK_GREEN)
            .field("Resolved By", staff.display_name.clone(), true);
        if let Some(uid) = target_uid {
            log_embed = log_embed.field("Member", format!("<@{uid}>"), true);
        }
        if let Some(cid) = target_cid {
            log_embed = log_embed.field("Channel", format!("<#{cid}>"), true);
        }
        log_embed = log_embed.field(
            "Original Reason",
            normalize_reason(&existing.reason, 400),
            false,
        );
        if let Some(n) = &cleaned_note {
            log_embed = log_embed.field("Resolution Note", n, false);
        }
        send_mod_log(&handle.http, &state, GuildId::new(gid), log_embed).await;
    }

    let active_count = db::warnings::count_active_flags(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("count_active_flags", err))?;

    Ok(Json(FlagMutationResponse {
        updated: true,
        active_count,
    }))
}

pub async fn reopen_flag(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(flag_id): AxumPath<i64>,
) -> Result<Json<FlagMutationResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };

    let existing = db::warnings::get_warning_by_id(&state.pool, gid, flag_id)
        .await
        .map_err(|err| internal_db_error("get_warning_by_id", err))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Flag or warning not found."))?;

    if existing.is_active {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "already_active",
            "Flag or warning is already active.",
        ));
    }

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let updated = db::warnings::reopen_warning(&state.pool, gid, flag_id)
        .await
        .map_err(|err| internal_db_error("reopen_warning", err))?;

    if !updated {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "already_active",
            "Flag or warning was already reopened.",
        ));
    }

    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = existing.channel_id.and_then(from_db_id).map(|n| n.get());
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "flag_reopened",
        target_uid,
        target_cid,
        staff_uid,
        &format!("Reopened flag/warning #{flag_id} via dashboard"),
    )
    .await;

    let active_count = db::warnings::count_active_flags(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("count_active_flags", err))?;

    Ok(Json(FlagMutationResponse {
        updated: true,
        active_count,
    }))
}

pub async fn delete_flag(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(flag_id): AxumPath<i64>,
) -> Result<Json<FlagMutationResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };

    let deleted = db::warnings::soft_delete_warning(&state.pool, gid, flag_id)
        .await
        .map_err(|err| internal_db_error("soft_delete_warning", err))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Flag or warning not found."))?;

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "warn_deleted",
        deleted.user_id.and_then(from_db_id).map(|n| n.get()),
        deleted.channel_id.and_then(from_db_id).map(|n| n.get()),
        staff_uid,
        &format!("Deleted flag/warning #{flag_id} via dashboard"),
    )
    .await;

    let active_count = db::warnings::count_active_flags(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("count_active_flags", err))?;

    Ok(Json(FlagMutationResponse {
        updated: true,
        active_count,
    }))
}

pub async fn create_warning(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Json(payload): Json<CreateWarningRequest>,
) -> Result<Json<CreateWarningResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };
    let uid_nz = parse_snowflake(&payload.user_id)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user_id: {msg}")))?;
    let flag_type = match payload.severity.trim().to_ascii_lowercase().as_str() {
        "yellow" => FlagType::Yellow,
        "red" => FlagType::Red,
        _ => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "severity must be 'yellow' or 'red'.",
            ));
        }
    };
    let trimmed_reason = payload.reason.trim();
    if trimmed_reason.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Warning reason cannot be blank.",
        ));
    }
    let safe_reason = normalize_reason(trimmed_reason, 450);
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    if staff_uid > 0 && staff_uid == uid_nz.get() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "You cannot issue a warning against yourself.",
        ));
    }

    let handle = state.discord_handle().await;
    if let Some(ref handle) = handle
        && staff_uid > 0
    {
        let hierarchy_err = handle.cache.guild(GuildId::new(gid)).and_then(|guild| {
            let target = guild.members.get(&UserId::from(uid_nz))?;
            check_member_hierarchy_in_guild(
                &guild,
                UserId::new(staff_uid),
                target,
                &state.config.bot_owner_ids,
            )
            .err()
        });
        if let Some(msg) = hierarchy_err {
            return Err(ApiError::new(StatusCode::FORBIDDEN, msg));
        }
    }

    let warn_id = db::warnings::add_user_warning(
        &state.pool,
        gid,
        uid_nz.get(),
        None,
        staff_uid,
        &safe_reason,
        flag_type,
    )
    .await
    .map_err(|err| internal_db_error("add_user_warning", err))?;

    let (total_user_warnings, active_user_warnings) =
        db::warnings::count_user_warnings(&state.pool, gid, uid_nz.get())
            .await
            .unwrap_or((1, 1));

    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        &format!("warn_{}", flag_type.as_str()),
        Some(uid_nz.get()),
        None,
        staff_uid,
        &safe_reason,
    )
    .await;

    let mut dm_sent = false;
    if let Some(handle) = handle {
        let guild_name = handle
            .cache
            .guild(GuildId::new(gid))
            .map(|g| g.name.clone())
            .unwrap_or_else(|| "the server".to_string());
        let color = match flag_type {
            FlagType::Yellow => Color::from_rgb(250, 204, 21),
            FlagType::Red => Color::RED,
        };
        if payload.dm_user
            && let Ok(dm) = UserId::from(uid_nz).create_dm_channel(&handle.http).await
        {
            let dm_embed = CreateEmbed::new()
                .title(format!(
                    "Notice from {guild_name} ({} Warning)",
                    flag_type.as_str().to_uppercase()
                ))
                .description(format!("**Reason:** {safe_reason}"))
                .color(color);
            dm_sent = dm
                .send_message(&handle.http, CreateMessage::new().embed(dm_embed))
                .await
                .is_ok();
        }
        let log_embed = CreateEmbed::new()
            .title(format!("⚠️ Member Warned (#{warn_id} · Dashboard)"))
            .color(color)
            .field("Member", format!("<@{}>", uid_nz.get()), true)
            .field("Severity", flag_type.as_str().to_uppercase(), true)
            .field("Moderator", staff.display_name.clone(), true)
            .field(
                "Warning History",
                format!("{active_user_warnings} active · {total_user_warnings} total"),
                true,
            )
            .field("Reason", &safe_reason, false);
        send_mod_log(&handle.http, &state, GuildId::new(gid), log_embed).await;
    }

    Ok(Json(CreateWarningResponse {
        id: warn_id,
        dm_sent,
        active_user_warnings,
        total_user_warnings,
    }))
}

pub async fn get_moderation_logs(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<ModLogsQuery>,
) -> Result<Json<ModerationLogsResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Ok(Json(ModerationLogsResponse {
            total_count: 0,
            available_actions: vec![],
            logs: vec![],
        }));
    };

    let target_user_id =
        parse_optional_snowflake(query.target_user_id.as_deref(), "target_user_id")?;
    let moderator_id = parse_optional_snowflake(query.moderator_id.as_deref(), "moderator_id")?;
    let channel_id = parse_optional_snowflake(query.channel_id.as_deref(), "channel_id")?;

    let (rows, total_count) = db::moderation::list_actions_filtered(
        &state.pool,
        gid,
        &ModerationLogFilter {
            action: query.action.as_deref(),
            target_user_id,
            moderator_id,
            channel_id,
            search: query.q.as_deref(),
            limit: query.limit.unwrap_or(50),
            offset: query.offset.unwrap_or(0),
        },
    )
    .await
    .map_err(|err| internal_db_error("list_actions_filtered", err))?;

    let available_actions = db::moderation::list_distinct_actions(&state.pool, gid)
        .await
        .unwrap_or_default();
    let logs = enrich_mod_log_rows(&state, rows).await;

    Ok(Json(ModerationLogsResponse {
        total_count,
        available_actions,
        logs,
    }))
}

pub async fn search_members(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<MemberSearchQuery>,
) -> Result<Json<MemberSearchResponse>, ApiError> {
    let (Some(gid), Some(handle)) = (state.config.guild_id, state.discord_handle().await) else {
        return Ok(Json(MemberSearchResponse { members: vec![] }));
    };

    let needle = query
        .q
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let role_filter =
        parse_optional_snowflake(query.role_id.as_deref(), "role_id")?.map(RoleId::new);
    let limit = query.limit.unwrap_or(25).clamp(1, 100);

    let members: Vec<MemberSummaryDto> = handle
        .cache
        .guild(GuildId::new(gid))
        .map(|g| {
            let mut list: Vec<MemberSummaryDto> = g
                .members
                .values()
                .filter(|m| !m.user.bot)
                .filter(|m| role_filter.is_none_or(|rf| m.roles.contains(&rf)))
                .filter(|m| match &needle {
                    None => true,
                    Some(q) => {
                        m.display_name().to_lowercase().contains(q)
                            || m.user.name.to_lowercase().contains(q)
                            || m.user.id.get().to_string().contains(q)
                    }
                })
                .map(|m| MemberSummaryDto {
                    id: m.user.id.get().to_string(),
                    username: m.user.name.clone(),
                    display_name: m.display_name().to_string(),
                    avatar_url: m.face(),
                    joined_at: m.joined_at.and_then(|ts| ts.to_rfc3339()),
                    role_ids: m.roles.iter().map(|r| r.get().to_string()).collect(),
                })
                .collect();
            list.sort_by(|a, b| {
                a.display_name
                    .to_lowercase()
                    .cmp(&b.display_name.to_lowercase())
            });
            list.truncate(limit);
            list
        })
        .unwrap_or_default();

    Ok(Json(MemberSearchResponse { members }))
}

pub async fn get_member_dossier(
    _auth: ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
) -> Result<Json<MemberDossierResponse>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let uid = uid_nz.get();
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };

    let member: Option<MemberSummaryDto> = if let Some(handle) = state.discord_handle().await {
        handle.cache.guild(GuildId::new(gid)).and_then(|g| {
            let m = g.members.get(&UserId::from(uid_nz))?;
            Some(MemberSummaryDto {
                id: uid.to_string(),
                username: m.user.name.clone(),
                display_name: m.display_name().to_string(),
                avatar_url: m.face(),
                joined_at: m.joined_at.and_then(|ts| ts.to_rfc3339()),
                role_ids: m.roles.iter().map(|r| r.get().to_string()).collect(),
            })
        })
    } else {
        None
    };

    let profile = db::levels::get_user(&state.pool, uid, gid)
        .await
        .map_err(|err| internal_db_error("get_user", err))?;
    let rank = db::levels::get_user_rank(&state.pool, uid, gid)
        .await
        .map_err(|err| internal_db_error("get_user_rank", err))?;
    let message_count = db::activity::get_message_count(&state.pool, uid)
        .await
        .map_err(|err| internal_db_error("get_message_count", err))?;

    let warning_rows = db::warnings::list_user_warnings(&state.pool, gid, uid, 50)
        .await
        .map_err(|err| internal_db_error("list_user_warnings", err))?;
    let warnings = enrich_warning_rows(&state, warning_rows).await;

    let notes = db::notes::list_notes(&state.pool, gid, uid, 50, 0)
        .await
        .map_err(|err| internal_db_error("list_notes", err))?;
    let (log_rows, _) = db::moderation::list_actions_filtered(
        &state.pool,
        gid,
        &ModerationLogFilter {
            target_user_id: Some(uid),
            limit: 30,
            offset: 0,
            ..Default::default()
        },
    )
    .await
    .map_err(|err| internal_db_error("list_user_mod_logs", err))?;
    let recent_mod_logs = enrich_mod_log_rows(&state, log_rows).await;

    let (xp, level, is_approved, legacy_notes) = match profile {
        Some(p) => (
            p.xp,
            p.level,
            p.is_approved,
            (!p.notes.trim().is_empty()).then_some(p.notes),
        ),
        None => (0, 1, false, None),
    };

    Ok(Json(MemberDossierResponse {
        user_id: uid.to_string(),
        in_guild: member.is_some(),
        member,
        xp,
        level,
        rank,
        is_approved,
        message_count,
        warnings,
        notes,
        legacy_notes,
        recent_mod_logs,
    }))
}

pub async fn add_member_note(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
    Json(payload): Json<CreateNoteRequest>,
) -> Result<(StatusCode, Json<MemberNoteRow>), ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };

    let trimmed = payload.content.trim();
    if trimmed.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Note content cannot be blank.",
        ));
    }
    let safe_text = truncate_chars(trimmed, 450);
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);

    let row = db::notes::add_note(
        &state.pool,
        gid,
        uid_nz.get(),
        staff_uid,
        &staff.display_name,
        &safe_text,
    )
    .await
    .map_err(|err| internal_db_error("add_note", err))?;

    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "note",
        Some(uid_nz.get()),
        None,
        staff_uid,
        &safe_text,
    )
    .await;

    Ok((StatusCode::CREATED, Json(row)))
}

pub async fn delete_member_note(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath((user_id_str, note_id)): AxumPath<(String, i64)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID is not configured.",
        ));
    };

    let _deleted = db::notes::delete_note_for_user(&state.pool, gid, uid_nz.get(), note_id)
        .await
        .map_err(|err| internal_db_error("delete_note_for_user", err))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Member note not found."))?;

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "note_deleted",
        Some(uid_nz.get()),
        None,
        staff_uid,
        &format!("Deleted staff note #{note_id} via dashboard"),
    )
    .await;

    Ok(Json(serde_json::json!({ "deleted": true, "id": note_id })))
}

// ---------------------------------------------------------------------------
// Community Stats & SAM Reports
// ---------------------------------------------------------------------------

pub async fn get_community_stats(
    _auth: StaffAuth,
    State(state): State<AppState>,
    Query(query): Query<CommunityQuery>,
) -> Result<Json<CommunityStatsResponse>, ApiError> {
    let xp_limit = query.xp_limit.unwrap_or(20).clamp(1, 100);
    let xp_offset = query.xp_offset.unwrap_or(0).clamp(0, 100_000);
    let tomato_limit = query.tomato_limit.unwrap_or(10).clamp(1, 100);
    let tomato_offset = query.tomato_offset.unwrap_or(0).clamp(0, 100_000);

    let (xp_rows, total_ranked_users) = if let Some(gid) = state.config.guild_id {
        let rows = db::levels::get_xp_leaderboard(&state.pool, gid, xp_limit, xp_offset)
            .await
            .map_err(|err| internal_db_error("get_xp_leaderboard", err))?;
        let total = db::levels::count_ranked_users(&state.pool, gid)
            .await
            .unwrap_or(rows.len() as i64);
        (rows, total)
    } else {
        (vec![], 0)
    };

    let tomato_economy = db::tomato::get_economy_summary(&state.pool)
        .await
        .map_err(|err| internal_db_error("get_economy_summary", err))?;

    let throwers = db::tomato::get_leaderboard_page(
        &state.pool,
        TomatoStatField::TomatoesThrown,
        tomato_limit,
        tomato_offset,
    )
    .await
    .map_err(|err| internal_db_error("get_leaderboard_thrown", err))?;
    let dodgers = db::tomato::get_leaderboard_page(
        &state.pool,
        TomatoStatField::TomatoesDodged,
        tomato_limit,
        tomato_offset,
    )
    .await
    .map_err(|err| internal_db_error("get_leaderboard_dodged", err))?;
    let coins_board = db::tomato::get_leaderboard_page(
        &state.pool,
        TomatoStatField::Coins,
        tomato_limit,
        tomato_offset,
    )
    .await
    .map_err(|err| internal_db_error("get_leaderboard_coins", err))?;

    let needed_ids: HashSet<u64> = xp_rows
        .iter()
        .map(|r| r.user_id as u64)
        .chain(throwers.iter().map(|r| r.user_id as u64))
        .chain(dodgers.iter().map(|r| r.user_id as u64))
        .chain(coins_board.iter().map(|r| r.user_id as u64))
        .filter(|&id| id > 0)
        .collect();

    let entities = resolve_guild_entities(&state, &needed_ids, &HashSet::new()).await;

    let xp_leaderboard: Vec<LevelLeaderDto> = xp_rows
        .into_iter()
        .enumerate()
        .map(|(i, row)| {
            let (level, into_level, needed) = db::levels::level_progress(row.xp);
            LevelLeaderDto {
                rank: (xp_offset as usize).saturating_add(i).saturating_add(1),
                user_id: row.user_id.to_string(),
                display_name: entities.user_name(row.user_id),
                avatar_url: entities.user_avatar(row.user_id),
                level,
                xp: row.xp,
                xp_into_level: into_level,
                xp_for_next_level: needed,
            }
        })
        .collect();

    let map_tomato = |rows: Vec<db::tomato::TomatoStats>| -> Vec<TomatoLeaderDto> {
        rows.into_iter()
            .enumerate()
            .map(|(i, row)| TomatoLeaderDto {
                rank: (tomato_offset as usize).saturating_add(i).saturating_add(1),
                user_id: row.user_id.to_string(),
                display_name: entities.user_name(row.user_id),
                avatar_url: entities.user_avatar(row.user_id),
                thrown: row.tomatoes_thrown,
                landed: row.tomatoes_landed,
                dodged: row.tomatoes_dodged,
                times_hit: row.times_hit,
                coins: row.coins,
            })
            .collect()
    };

    Ok(Json(CommunityStatsResponse {
        total_ranked_users,
        xp_leaderboard,
        tomato_economy,
        top_throwers: map_tomato(throwers),
        top_dodgers: map_tomato(dodgers),
        top_coins: map_tomato(coins_board),
    }))
}

pub async fn get_sam_reports(
    _auth: StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<SamReportsResponse>, ApiError> {
    let reports = if let Some(gid) = state.config.guild_id {
        db::sam::list_reports(&state.pool, gid)
            .await
            .map_err(|err| internal_db_error("list_reports", err))?
    } else {
        vec![]
    };

    let avg_score = if reports.is_empty() {
        None
    } else {
        let sum: i64 = reports.iter().map(|r| r.health_score).sum();
        Some((sum as f64 / reports.len() as f64 * 10.0).round() / 10.0)
    };
    let underutilized_count = reports.iter().filter(|r| r.is_underutilized).count();
    let last_appraised_at = reports.iter().map(|r| r.updated_at.clone()).max();
    let appraisal_in_progress = state.sam_lock.try_lock().is_err();

    let sheets_key_present = state
        .config
        .gcp_service_account_path
        .as_deref()
        .is_some_and(|p| Path::new(p).is_file());

    let sheet_id = if let Some(gid) = state.config.guild_id {
        let settings = db::settings::get_guild_settings(&state.pool, gid)
            .await
            .ok()
            .flatten();
        match &settings {
            Some(s) => s.resolve_opt_string(
                s.gsheet_spreadsheet_id.as_deref(),
                "gsheet_spreadsheet_id",
                state.config.gsheet_spreadsheet_id.as_deref(),
            ),
            None => state.config.gsheet_spreadsheet_id.clone(),
        }
    } else {
        state.config.gsheet_spreadsheet_id.clone()
    };

    Ok(Json(SamReportsResponse {
        reports,
        avg_score,
        underutilized_count,
        sheets_configured: sheets_key_present && sheet_id.is_some(),
        appraisal_in_progress,
        last_appraised_at,
    }))
}

pub async fn export_sam_reports_csv(
    _auth: StaffAuth,
    State(state): State<AppState>,
) -> Result<Response, ApiError> {
    let reports = if let Some(gid) = state.config.guild_id {
        db::sam::list_reports(&state.pool, gid)
            .await
            .map_err(|err| internal_db_error("list_reports_csv", err))?
    } else {
        vec![]
    };

    // UTF-8 BOM ensures Excel preserves Unicode/emoji channel names cleanly.
    let mut csv = String::from("\u{FEFF}");
    csv.push_str(
        "Channel ID,Channel Name,Category,Has Topic,Has Pinned Messages,Naming Convention OK,Permissions OK,Last Message Timestamp,Messages (14d),Underutilized,Moderation Actions (14d),Health Score,Updated At\r\n",
    );

    for r in reports {
        let msg_str = if r.message_count_14d >= 100 {
            "100+".to_string()
        } else {
            r.message_count_14d.to_string()
        };
        let row = [
            // Tab-prefix or string-format protects 19-digit Discord snowflakes from Excel float rounding.
            escape_csv_cell(&format!("'{}", r.channel_id)),
            escape_csv_cell(&r.channel_name),
            escape_csv_cell(&r.category_name),
            escape_csv_cell(if r.has_topic { "Yes" } else { "No" }),
            escape_csv_cell(if r.has_pinned_messages { "Yes" } else { "No" }),
            escape_csv_cell(if r.naming_convention_ok { "Yes" } else { "No" }),
            escape_csv_cell(if r.permissions_ok { "Yes" } else { "No" }),
            escape_csv_cell(r.last_message_at.as_deref().unwrap_or("")),
            escape_csv_cell(&msg_str),
            escape_csv_cell(if r.is_underutilized { "Yes" } else { "No" }),
            escape_csv_cell(&r.moderation_actions_14d.to_string()),
            escape_csv_cell(&r.health_score.to_string()),
            escape_csv_cell(&r.updated_at),
        ];
        csv.push_str(&row.join(","));
        csv.push_str("\r\n");
    }

    let mut resp = (StatusCode::OK, csv).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"sam-channel-health.csv\""),
    );
    Ok(resp)
}

pub async fn refresh_sam_reports(
    _auth: AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<SamRefreshResponse>, ApiError> {
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };

    let outcome = run_sam_appraisal(&handle.http, &handle.cache, &state)
        .await
        .map_err(|err| match err {
            SamError::AlreadyRunning => {
                ApiError::with_code(StatusCode::CONFLICT, "sam_already_running", err.to_string())
            }
            SamError::Other(inner) => {
                error!(error = %inner, "SAM appraisal failed");
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "SAM appraisal failed—check server logs for details.",
                )
            }
        })?;

    Ok(Json(SamRefreshResponse {
        reports: outcome.reports,
        sheets_synced: outcome.sheets_synced,
        sheets_error: outcome.sheets_error,
    }))
}

// ---------------------------------------------------------------------------
// Configuration, Pre-Save Safety Testers, Admin Actions & Online Backup
// ---------------------------------------------------------------------------

pub async fn get_config(
    _auth: AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<ConfigResponse>, ApiError> {
    let db_settings = if let Some(gid) = state.config.guild_id {
        db::settings::get_guild_settings(&state.pool, gid)
            .await
            .map_err(|err| internal_db_error("get_guild_settings", err))?
    } else {
        None
    };

    let welcome_graduation_threshold = db_settings
        .as_ref()
        .and_then(|s| s.welcome_graduation_threshold)
        .unwrap_or(state.config.welcome_graduation_threshold);

    let welcome_wagon_report_channel_id = match &db_settings {
        Some(s) => s.resolve_opt_u64(
            s.welcome_wagon_report_channel_id,
            "welcome_wagon_report_channel_id",
            state.config.welcome_wagon_report_channel_id,
        ),
        None => state.config.welcome_wagon_report_channel_id,
    }
    .map(|id| id.to_string());

    let pronoun_regex = db_settings
        .as_ref()
        .and_then(|s| s.pronoun_regex.clone())
        .unwrap_or_else(|| state.config.pronoun_regex.clone());
    let pronoun_format_hint = db_settings
        .as_ref()
        .and_then(|s| s.pronoun_format_hint.clone());

    let gsheet_spreadsheet_id = match &db_settings {
        Some(s) => s.resolve_opt_string(
            s.gsheet_spreadsheet_id.as_deref(),
            "gsheet_spreadsheet_id",
            state.config.gsheet_spreadsheet_id.as_deref(),
        ),
        None => state.config.gsheet_spreadsheet_id.clone(),
    };

    let gsheet_worksheet_name = db_settings
        .as_ref()
        .and_then(|s| s.gsheet_worksheet_name.clone())
        .unwrap_or_else(|| state.config.gsheet_worksheet_name.clone());

    let mod_log_channel_id = match &db_settings {
        Some(s) => s.resolve_opt_u64(
            s.mod_log_channel_id,
            "mod_log_channel_id",
            state.config.mod_log_channel_id,
        ),
        None => state.config.mod_log_channel_id,
    }
    .map(|id| id.to_string());

    let flag_alert_channel_id = match &db_settings {
        Some(s) => s.resolve_opt_u64(
            s.flag_alert_channel_id,
            "flag_alert_channel_id",
            state.config.flag_alert_channel_id,
        ),
        None => state.config.flag_alert_channel_id,
    }
    .map(|id| id.to_string());

    let level_up_channel_id = db_settings
        .as_ref()
        .and_then(|s| s.resolve_opt_u64(s.level_up_channel_id, "level_up_channel_id", None))
        .map(|id| id.to_string());
    let level_up_announcements = db_settings
        .as_ref()
        .map(|s| s.level_up_announcements)
        .unwrap_or(true);

    let sam_excluded_channel_ids: Vec<String> = db_settings
        .as_ref()
        .map(|s| {
            let mut v: Vec<String> = s
                .excluded_sam_channels()
                .into_iter()
                .map(|id| id.to_string())
                .collect();
            v.sort();
            v
        })
        .unwrap_or_default();
    let sam_excluded_category_ids: Vec<String> = db_settings
        .as_ref()
        .map(|s| {
            let mut v: Vec<String> = s
                .excluded_sam_categories()
                .into_iter()
                .map(|id| id.to_string())
                .collect();
            v.sort();
            v
        })
        .unwrap_or_default();

    let sheets_key_present = state
        .config
        .gcp_service_account_path
        .as_deref()
        .is_some_and(|p| Path::new(p).is_file());

    let mut flag_mod_roles: Vec<String> = state
        .config
        .flag_moderator_role_ids
        .iter()
        .map(|id| id.to_string())
        .collect();
    flag_mod_roles.sort();

    Ok(Json(ConfigResponse {
        guild_id: state.config.guild_id.map(|id| id.to_string()),
        welcome_graduation_threshold,
        welcome_wagon_report_channel_id,
        pronoun_regex,
        pronoun_format_hint,
        gsheet_spreadsheet_id,
        gsheet_worksheet_name,
        mod_log_channel_id,
        flag_alert_channel_id,
        level_up_channel_id,
        level_up_announcements,
        sam_excluded_channel_ids,
        sam_excluded_category_ids,
        sheets_key_present,
        oauth_configured: state.config.oauth_configured(),
        session_secret_ephemeral: state
            .config
            .session_secret
            .as_deref()
            .is_none_or(|s| s.trim().is_empty()),
        updated_at: db_settings.and_then(|s| s.updated_at),
        approval_waiting_room_channel_id: state
            .config
            .approval_waiting_room_channel_id
            .map(|id| id.to_string()),
        approval_unapproved_role_id: state
            .config
            .approval_unapproved_role_id
            .map(|id| id.to_string()),
        approval_member_role_id: state
            .config
            .approval_member_role_id
            .map(|id| id.to_string()),
        welcome_wagon_role_id: state.config.welcome_wagon_role_id.map(|id| id.to_string()),
        welcome_new_in_town_role_id: state
            .config
            .welcome_new_in_town_role_id
            .map(|id| id.to_string()),
        flag_moderator_role_ids: flag_mod_roles,
        flag_notify_user_ids: state
            .config
            .flag_notify_user_ids
            .iter()
            .map(|id| id.to_string())
            .collect(),
    }))
}

pub async fn update_config(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<ConfigUpdateRequest>,
) -> Result<Json<ConfigResponse>, ApiError> {
    let Some(gid) = state.config.guild_id else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "GUILD_ID must be configured in .env before editing guild settings.",
        ));
    };

    if payload.welcome_graduation_threshold <= 0 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Graduation threshold must be a positive integer.",
        ));
    }

    let trimmed_regex = payload.pronoun_regex.trim();
    if trimmed_regex.is_empty()
        || trimmed_regex.len() > 256
        || RegexBuilder::new(trimmed_regex)
            .size_limit(1 << 20)
            .dfa_size_limit(1 << 20)
            .build()
            .is_err()
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Pronoun regex is invalid or exceeds the 256-character / complexity limit.",
        ));
    }

    // Load existing DB row + cleared_fields so omitted keys (`PatchField::Missing`)
    // preserve their prior DB values and `.env` fallback behavior!
    let existing = db::settings::get_guild_settings(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("get_guild_settings", err))?;
    let mut cleared_set = existing
        .as_ref()
        .map(|s| s.cleared_field_set())
        .unwrap_or_default();

    let mut resolve_snowflake_patch = |field: &PatchField<String>,
                                       key: &str,
                                       label: &str,
                                       existing_val: Option<i64>|
     -> Result<Option<u64>, ApiError> {
        match field {
            PatchField::Missing => Ok(existing_val.and_then(from_db_id).map(|n| n.get())),
            PatchField::Null => {
                cleared_set.insert(key.to_string());
                Ok(None)
            }
            PatchField::Value(raw) => {
                let parsed = parse_optional_snowflake(Some(raw.as_str()), label)?;
                if parsed.is_none() {
                    cleared_set.insert(key.to_string());
                } else {
                    cleared_set.remove(key);
                }
                Ok(parsed)
            }
        }
    };

    let report_channel_id = resolve_snowflake_patch(
        &payload.welcome_wagon_report_channel_id,
        "welcome_wagon_report_channel_id",
        "Welcome Wagon report channel ID",
        existing
            .as_ref()
            .and_then(|s| s.welcome_wagon_report_channel_id),
    )?;
    let mod_log_channel_id = resolve_snowflake_patch(
        &payload.mod_log_channel_id,
        "mod_log_channel_id",
        "Moderation log channel ID",
        existing.as_ref().and_then(|s| s.mod_log_channel_id),
    )?;
    let flag_alert_channel_id = resolve_snowflake_patch(
        &payload.flag_alert_channel_id,
        "flag_alert_channel_id",
        "Flag alert channel ID",
        existing.as_ref().and_then(|s| s.flag_alert_channel_id),
    )?;
    let level_up_channel_id = resolve_snowflake_patch(
        &payload.level_up_channel_id,
        "level_up_channel_id",
        "Level-up channel ID",
        existing.as_ref().and_then(|s| s.level_up_channel_id),
    )?;

    // Validate submitted text channels against live Serenity guild cache when connected.
    let handle = state.discord_handle().await;
    if let Some(handle) = handle
        && let Some(guild) = handle.cache.guild(GuildId::new(gid))
    {
        for (label, opt_id) in [
            ("Welcome Wagon report channel", report_channel_id),
            ("Moderation log channel", mod_log_channel_id),
            ("Flag alert channel", flag_alert_channel_id),
            ("Level-up channel", level_up_channel_id),
        ] {
            if let Some(cid) = opt_id {
                let Some(ch) = guild.channels.get(&ChannelId::new(cid)) else {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!("{label} (`{cid}`) was not found in this Discord server."),
                    ));
                };
                if !matches!(ch.kind, ChannelType::Text | ChannelType::News) {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        format!(
                            "{label} (`#{}`) must be a Text or Announcement channel.",
                            ch.name
                        ),
                    ));
                }
            }
        }
    }

    let spreadsheet_id = match &payload.gsheet_spreadsheet_id {
        PatchField::Missing => existing
            .as_ref()
            .and_then(|s| s.gsheet_spreadsheet_id.clone()),
        PatchField::Null => {
            cleared_set.insert("gsheet_spreadsheet_id".to_string());
            None
        }
        PatchField::Value(raw) => match raw.trim() {
            "" => {
                cleared_set.insert("gsheet_spreadsheet_id".to_string());
                None
            }
            trimmed => {
                if !is_valid_spreadsheet_id(trimmed) {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "Google Sheets Spreadsheet ID must contain 10–128 alphanumeric, underscore, or hyphen characters.",
                    ));
                }
                cleared_set.remove("gsheet_spreadsheet_id");
                Some(trimmed.to_string())
            }
        },
    };

    let worksheet_name = payload.gsheet_worksheet_name.trim();
    if worksheet_name.is_empty() || worksheet_name.chars().count() > 100 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Google Sheets worksheet name must be between 1 and 100 characters.",
        ));
    }

    let sam_excluded_channel_ids = match &payload.sam_excluded_channel_ids {
        Some(list) => Some(validate_snowflake_vec(list, "sam_excluded_channel_ids")?),
        None => None,
    };
    let sam_excluded_category_ids = match &payload.sam_excluded_category_ids {
        Some(list) => Some(validate_snowflake_vec(list, "sam_excluded_category_ids")?),
        None => None,
    };

    let format_hint = match &payload.pronoun_format_hint {
        PatchField::Missing => existing
            .as_ref()
            .and_then(|s| s.pronoun_format_hint.clone()),
        PatchField::Null => None,
        PatchField::Value(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(truncate_chars(trimmed, 150))
            }
        }
    };

    let mut cleared_fields: Vec<String> = cleared_set.into_iter().collect();
    cleared_fields.sort();

    db::settings::upsert_guild_settings(
        &state.pool,
        gid,
        &UpdateGuildSettings {
            welcome_graduation_threshold: Some(payload.welcome_graduation_threshold),
            welcome_wagon_report_channel_id: report_channel_id,
            pronoun_regex: Some(trimmed_regex.to_string()),
            pronoun_format_hint: format_hint,
            gsheet_spreadsheet_id: spreadsheet_id,
            gsheet_worksheet_name: Some(worksheet_name.to_string()),
            mod_log_channel_id,
            flag_alert_channel_id,
            level_up_channel_id,
            level_up_announcements: payload.level_up_announcements,
            sam_excluded_channel_ids,
            sam_excluded_category_ids,
            cleared_fields,
        },
    )
    .await
    .map_err(|err| internal_db_error("upsert_guild_settings", err))?;

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "config_updated",
        None,
        None,
        staff_uid,
        &format!(
            "Updated guild settings (threshold={}, announcements={})",
            payload.welcome_graduation_threshold, payload.level_up_announcements
        ),
    )
    .await;

    info!(by = %staff.username, guild_id = gid, "Updated guild configuration from dashboard");
    get_config(AdminAuth(staff), State(state)).await
}

/// Pre-save safety tester for `pronoun_regex`, including live guild dry-run check!
pub async fn test_pronoun_regex(
    _auth: AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<TestPronounRegexRequest>,
) -> Json<TestPronounRegexResponse> {
    let pattern = payload.pattern.trim();
    if pattern.is_empty() || pattern.len() > 256 {
        return Json(TestPronounRegexResponse {
            valid: false,
            error: Some("Pronoun regex pattern must be 1–256 characters.".into()),
            sample_results: vec![],
            guild_checked: 0,
            guild_would_fail_count: 0,
            sample_failing_members: vec![],
        });
    }
    let re = match RegexBuilder::new(pattern)
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 20)
        .build()
    {
        Ok(r) => r,
        Err(err) => {
            return Json(TestPronounRegexResponse {
                valid: false,
                error: Some(format!("Invalid regex: {err}")),
                sample_results: vec![],
                guild_checked: 0,
                guild_would_fail_count: 0,
                sample_failing_members: vec![],
            });
        }
    };

    let samples = if payload.sample_nicknames.is_empty() {
        vec![
            "Alex (they/them)".to_string(),
            "Evey (she/her)".to_string(),
            "Sam (he/they)".to_string(),
            "NoPronouns".to_string(),
        ]
    } else {
        payload.sample_nicknames.into_iter().take(20).collect()
    };

    let sample_results: Vec<SampleRegexCheck> = samples
        .into_iter()
        .map(|s| {
            let matches = re.is_match(&s)
                || build_pronoun_nickname("Member", None, None, &s, &re, None).is_ok();
            SampleRegexCheck { input: s, matches }
        })
        .collect();

    let mut guild_checked = 0usize;
    let mut guild_would_fail_count = 0usize;
    let mut sample_failing_members = Vec::new();

    if payload.dry_run_guild
        && let (Some(gid), Some(member_role_id), Some(handle)) = (
            state.config.guild_id,
            state.config.approval_member_role_id,
            state.discord_handle().await,
        )
    {
        let member_role = RoleId::new(member_role_id);
        if let Some(guild) = handle.cache.guild(GuildId::new(gid)) {
            for m in guild.members.values() {
                if m.user.bot || m.user.id == guild.owner_id || !m.roles.contains(&member_role) {
                    continue;
                }
                guild_checked += 1;
                let effective = m.nick.as_deref().or(m.user.global_name.as_deref());
                if !effective.is_some_and(|n| re.is_match(n)) {
                    guild_would_fail_count += 1;
                    if sample_failing_members.len() < 10 {
                        sample_failing_members.push(m.display_name().to_string());
                    }
                }
            }
        }
    }

    Json(TestPronounRegexResponse {
        valid: true,
        error: None,
        sample_results,
        guild_checked,
        guild_would_fail_count,
        sample_failing_members,
    })
}

/// Pre-save Google Sheets connectivity & permission tester.
pub async fn test_sheets_connection(
    _auth: AdminAuth,
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<TestSheetsResponse>, ApiError> {
    let payload: TestSheetsRequest = if body.is_empty() {
        TestSheetsRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid JSON body."))?
    };

    let db_settings = if let Some(gid) = state.config.guild_id {
        db::settings::get_guild_settings(&state.pool, gid)
            .await
            .ok()
            .flatten()
    } else {
        None
    };

    let sheet_id = payload
        .spreadsheet_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| match &db_settings {
            Some(s) => s.resolve_opt_string(
                s.gsheet_spreadsheet_id.as_deref(),
                "gsheet_spreadsheet_id",
                state.config.gsheet_spreadsheet_id.as_deref(),
            ),
            None => state.config.gsheet_spreadsheet_id.clone(),
        });

    let worksheet_name = payload
        .worksheet_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| db_settings.and_then(|s| s.gsheet_worksheet_name))
        .unwrap_or_else(|| state.config.gsheet_worksheet_name.clone());

    let Some(sheet_id) = sheet_id else {
        return Ok(Json(TestSheetsResponse {
            ok: false,
            service_account_email: None,
            spreadsheet_title: None,
            worksheet_exists: None,
            available_worksheets: vec![],
            error: Some("No Spreadsheet ID provided or configured.".into()),
        }));
    };

    match test_google_sheets_connection(&state, &sheet_id, &worksheet_name).await {
        Ok(res) => Ok(Json(TestSheetsResponse {
            ok: true,
            service_account_email: Some(res.service_account_email),
            spreadsheet_title: Some(res.spreadsheet_title),
            worksheet_exists: Some(res.worksheet_exists),
            available_worksheets: res.available_worksheets,
            error: None,
        })),
        Err(err) => Ok(Json(TestSheetsResponse {
            ok: false,
            service_account_email: None,
            spreadsheet_title: None,
            worksheet_exists: None,
            available_worksheets: vec![],
            error: Some(err.to_string()),
        })),
    }
}

pub async fn action_setup_waiting_room(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<ActionResultResponse>, ApiError> {
    let payload: SetupWaitingRoomRequest = if body.is_empty() {
        SetupWaitingRoomRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid JSON body."))?
    };

    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };

    let target_cid = parse_optional_snowflake(payload.channel_id.as_deref(), "channel_id")?
        .or(state.config.approval_waiting_room_channel_id)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "No waiting room channel configured or provided.",
            )
        })?;

    let guild_name = if let Some(gid) = state.config.guild_id {
        if let Some(guild) = handle.cache.guild(GuildId::new(gid)) {
            let Some(ch) = guild.channels.get(&ChannelId::new(target_cid)) else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("Channel `{target_cid}` was not found in this Discord server."),
                ));
            };
            if !matches!(ch.kind, ChannelType::Text | ChannelType::News) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "Channel `#{}` must be a Text or Announcement channel.",
                        ch.name
                    ),
                ));
            }
            guild.name.clone()
        } else {
            "the server".to_string()
        }
    } else {
        "the server".to_string()
    };

    post_waiting_room_panel(&handle.http, ChannelId::new(target_cid), &guild_name)
        .await
        .map_err(|err| {
            warn!(channel_id = target_cid, error = %err, "Failed to post waiting room panel via API");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected posting to that channel—check bot Send Messages & Embed Links permissions.",
            )
        })?;

    info!(by = %staff.username, channel_id = target_cid, "Posted waiting room pronoun panel via dashboard");
    Ok(Json(ActionResultResponse {
        ok: true,
        message: format!("Posted pronoun selection panel in channel {target_cid}."),
    }))
}

pub async fn action_sync_commands(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<ActionResultResponse>, ApiError> {
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };

    let commands = crate::bot::all_commands();
    let count = commands.len();
    if let Some(gid) = state.config.guild_id {
        poise::builtins::register_in_guild(&handle.http, &commands, GuildId::new(gid))
            .await
            .map_err(|err| {
                error!(error = %err, "Failed to sync guild slash commands via API");
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Discord rejected slash command registration.",
                )
            })?;
        info!(by = %staff.username, guild_id = gid, count, "Synced guild slash commands via dashboard");
        Ok(Json(ActionResultResponse {
            ok: true,
            message: format!("Synced {count} slash commands to guild {gid}."),
        }))
    } else {
        poise::builtins::register_globally(&handle.http, &commands)
            .await
            .map_err(|err| {
                error!(error = %err, "Failed to sync global slash commands via API");
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Discord rejected global slash command registration.",
                )
            })?;
        Ok(Json(ActionResultResponse {
            ok: true,
            message: format!("Synced {count} global slash commands."),
        }))
    }
}

struct TempBackupFile(PathBuf);

impl Drop for TempBackupFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn create_private_backup_dir(database_url: &str) -> std::io::Result<PathBuf> {
    let base = database_url
        .strip_prefix("sqlite://")
        .or_else(|| database_url.strip_prefix("sqlite:"))
        .and_then(|s| s.split('?').next())
        .filter(|p| !p.is_empty() && *p != ":memory:")
        .and_then(|p| Path::new(p).parent())
        .filter(|p| !p.as_os_str().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);

    let staging = base.join(".wlm-backups-tmp");
    tokio::fs::create_dir_all(&staging).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o700)).await;
    }
    Ok(staging)
}

/// Stream a consistent, session-scrubbed standalone SQLite backup created online via `VACUUM INTO` (Admin only, POST + CSRF).
pub async fn download_sqlite_backup(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
) -> Result<Response, ApiError> {
    let Ok(_backup_guard) = state.backup_lock.try_lock() else {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "backup_in_progress",
            "A database backup is already in progress. Please wait a moment and try again.",
        ));
    };

    let staging_dir = create_private_backup_dir(&state.config.database_url)
        .await
        .map_err(|err| {
            error!(error = %err, "Failed to create private SQLite backup staging directory");
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to prepare SQLite backup staging directory.",
            )
        })?;

    let nonce: u64 = rand::random();
    let temp_guard = TempBackupFile(staging_dir.join(format!(
        "wlm-backup-{}-{nonce:x}.db",
        Utc::now().format("%Y%m%dT%H%M%SZ")
    )));

    if let Err(err) = db::create_online_backup(&state.pool, &temp_guard.0).await {
        error!(error = %err, "SQLite online backup failed");
        return Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to generate SQLite database snapshot.",
        ));
    }

    let file = tokio::fs::File::open(&temp_guard.0).await.map_err(|err| {
        error!(error = %err, "Failed to open generated backup snapshot");
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to read database snapshot.",
        )
    })?;
    let file_len = file.metadata().await.map(|m| m.len()).unwrap_or(0);

    if let Some(gid) = state.config.guild_id {
        let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
        let _ = db::moderation::record_action(
            &state.pool,
            gid,
            "admin_backup",
            None,
            None,
            staff_uid,
            &format!("Downloaded sanitized SQLite backup ({file_len} bytes)"),
        )
        .await;
    }

    info!(by = %staff.username, bytes = file_len, "Admin streaming sanitized online SQLite backup");

    // Move `temp_guard` into the streaming state so the staging file is deleted synchronously on Drop
    // whether the download completes normally, errors, or is cancelled mid-stream.
    let chunk_stream = stream::unfold(
        (file, temp_guard, vec![0u8; 64 * 1024]),
        |(mut file, guard, mut buf)| async move {
            match file.read(&mut buf).await {
                Ok(0) => None,
                Ok(n) => {
                    let chunk = Bytes::copy_from_slice(&buf[..n]);
                    Some((Ok::<Bytes, std::io::Error>(chunk), (file, guard, buf)))
                }
                Err(err) => Some((Err(err), (file, guard, buf))),
            }
        },
    );

    let filename = format!(
        "attachment; filename=\"wlm-bot-backup-{}.db\"",
        Utc::now().format("%Y%m%d-%H%M%S")
    );
    let mut resp = Response::new(Body::from_stream(chunk_stream));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/vnd.sqlite3"),
    );
    if let Ok(cd) = HeaderValue::from_str(&filename) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
    }
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

// ---------------------------------------------------------------------------
// Internal Helpers
// ---------------------------------------------------------------------------

async fn enrich_warning_rows(state: &AppState, rows: Vec<WarningRow>) -> Vec<WarningDto> {
    let mut user_ids = HashSet::new();
    let mut channel_ids = HashSet::new();
    for w in &rows {
        if let Some(uid) = w.user_id.and_then(from_db_id) {
            user_ids.insert(uid.get());
        }
        if let Some(mid) = from_db_id(w.moderator_id) {
            user_ids.insert(mid.get());
        }
        if let Some(rid) = w.resolved_by.and_then(from_db_id) {
            user_ids.insert(rid.get());
        }
        if let Some(cid) = w.channel_id.and_then(from_db_id) {
            channel_ids.insert(cid.get());
        }
    }
    let entities = resolve_guild_entities(state, &user_ids, &channel_ids).await;
    enrich_warnings(rows, &entities)
}

async fn enrich_mod_log_rows(
    state: &AppState,
    rows: Vec<ModerationLogRow>,
) -> Vec<ModerationLogDto> {
    let mut user_ids = HashSet::new();
    let mut channel_ids = HashSet::new();
    for r in &rows {
        if let Some(uid) = r.target_user_id.and_then(from_db_id) {
            user_ids.insert(uid.get());
        }
        if let Some(mid) = from_db_id(r.moderator_id) {
            user_ids.insert(mid.get());
        }
        if let Some(cid) = r.channel_id.and_then(from_db_id) {
            channel_ids.insert(cid.get());
        }
    }
    let entities = resolve_guild_entities(state, &user_ids, &channel_ids).await;
    enrich_mod_logs(rows, &entities)
}

fn escape_csv_cell(raw: &str) -> String {
    let starts_ctrl = raw
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '\t' | '\r' | '\n'));
    let starts_formula = raw
        .trim_start()
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@' | '|'));
    let guarded = if starts_ctrl || starts_formula {
        format!("'{raw}")
    } else {
        raw.to_string()
    };
    let escaped = guarded.replace('"', "\"\"");
    format!("\"{escaped}\"")
}

fn validate_snowflake_vec(list: &[String], label: &str) -> Result<Vec<String>, ApiError> {
    let mut out = Vec::with_capacity(list.len().min(200));
    for raw in list.iter().take(200) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let nz = parse_snowflake(trimmed)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("{label}: {msg}")))?;
        out.push(nz.get().to_string());
    }
    Ok(out)
}

fn parse_optional_snowflake(raw: Option<&str>, label: &str) -> Result<Option<u64>, ApiError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(val) => parse_snowflake(val)
            .map(|nz| Some(nz.get()))
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("{label}: {msg}"))),
        None => Ok(None),
    }
}

async fn resolve_graduation_threshold(state: &AppState, guild_id: u64) -> i64 {
    db::settings::get_guild_settings(&state.pool, guild_id)
        .await
        .ok()
        .flatten()
        .and_then(|s| s.welcome_graduation_threshold)
        .unwrap_or(state.config.welcome_graduation_threshold)
}

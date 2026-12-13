use std::collections::HashSet;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tracing::info;

use crate::api::auth::{AdminAuth, ApiError, MemberAuth, ModeratorAuth};
use crate::bot::announcements::{
    BirthdaySweepSummary, JOB_BIRTHDAY_ANNOUNCEMENTS, JOB_SCHEDULED_MESSAGES,
    run_birthday_announcements_sweep,
};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::announcements::{
    AnnouncementError, ProfileBirthdaySettingsRow, ScheduledCounts, ScheduledMessageInput,
    ScheduledMessageRow, ScheduledStatusFilter, UpdateProfileBirthdaySettings,
};
use crate::db::profiles::{
    MemberProfileListItem, MemberProfileRow, ProfileError, UpsertMemberProfileInput,
};
use crate::serde_snowflake::{from_db_id, parse_snowflake};
use crate::state::AppState;

use super::audit_log::staff_audit_entry;
use super::entities::resolve_guild_entities;
use super::{
    AllowedChannelKinds, internal_db_error, parse_optional_snowflake, validate_guild_channel_strict,
};

fn map_announcement_err(context: &str, err: AnnouncementError) -> ApiError {
    match err {
        AnnouncementError::Validation(msg) => ApiError::new(StatusCode::BAD_REQUEST, msg),
        AnnouncementError::NotFound(msg) => ApiError::new(StatusCode::NOT_FOUND, msg),
        AnnouncementError::Conflict(msg) => ApiError::new(StatusCode::CONFLICT, msg),
        AnnouncementError::Database(msg) => internal_db_error(context, msg),
    }
}

fn map_profile_err(context: &str, err: ProfileError) -> ApiError {
    match err {
        ProfileError::Validation(msg) => ApiError::new(StatusCode::BAD_REQUEST, msg),
        ProfileError::NotFound(msg) => ApiError::new(StatusCode::NOT_FOUND, msg),
        ProfileError::Conflict(msg) => {
            ApiError::with_code(StatusCode::CONFLICT, "profile_changed", msg)
        }
        ProfileError::Database(msg) => internal_db_error(context, msg),
    }
}

async fn validate_guild_text_channel(
    state: &AppState,
    guild_id: u64,
    channel_id: u64,
    label: &str,
) -> Result<(), ApiError> {
    validate_guild_channel_strict(
        state,
        guild_id,
        channel_id,
        label,
        AllowedChannelKinds::TextOrNews,
        true,
        false,
    )
    .await?;
    Ok(())
}

// ── Scheduled Announcements & Birthday Settings (Admin) ──────────────────────

#[derive(Debug, Serialize)]
pub struct AnnouncementSettingsResponse {
    pub settings: ProfileBirthdaySettingsRow,
    pub scheduled_counts: ScheduledCounts,
    pub total_profiles: i64,
    pub profiles_with_birthday: i64,
    pub last_scheduled_sweep: Option<String>,
    pub last_birthday_sweep: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateAnnouncementSettingsRequest {
    pub scheduled_announcements_enabled: bool,
    pub birthday_announcements_enabled: bool,
    pub birthday_channel_id: Option<String>,
    pub guild_timezone: String,
    pub birthday_announce_hour: i64,
    pub birthday_message_template: String,
}

#[derive(Debug, Deserialize, Default)]
pub struct ScheduledListQuery {
    pub status: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct ScheduledMessageDto {
    pub id: i64,
    pub guild_id: String,
    pub channel_id: String,
    pub channel_name: String,
    pub content: String,
    pub mention_mode: String,
    pub status: &'static str,
    pub scheduled_at: String,
    pub created_by: String,
    pub created_by_name: String,
    pub posted_at: Option<String>,
    pub posted_message_id: Option<String>,
    pub failed_at: Option<String>,
    pub failure_reason: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize)]
pub struct PaginationDto {
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
    pub has_more: bool,
}

#[derive(Debug, Serialize)]
pub struct ScheduledMessagesListResponse {
    pub data: Vec<ScheduledMessageDto>,
    pub counts: ScheduledCounts,
    pub pagination: PaginationDto,
}

#[derive(Debug, Deserialize)]
pub struct CreateScheduledMessageRequest {
    pub channel_id: String,
    pub content: String,
    pub scheduled_at: String,
    pub mention_mode: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ScheduledMessageMutationResponse {
    pub message: ScheduledMessageDto,
}

async fn enrich_scheduled_rows(
    state: &AppState,
    guild_id: u64,
    rows: Vec<ScheduledMessageRow>,
) -> Vec<ScheduledMessageDto> {
    let user_ids: HashSet<u64> = rows
        .iter()
        .filter_map(|r| from_db_id(r.created_by).map(|nz| nz.get()))
        .collect();
    let channel_ids: HashSet<u64> = rows
        .iter()
        .filter_map(|r| from_db_id(r.channel_id).map(|nz| nz.get()))
        .collect();
    let entities = resolve_guild_entities(state, guild_id, &user_ids, &channel_ids).await;

    rows.into_iter()
        .map(|row| {
            let status = row.status();
            let channel_name = entities.channel_name(row.channel_id);
            let created_by_name = if row.created_by == 0 {
                "Staff Admin".to_string()
            } else {
                entities.user_name(row.created_by)
            };
            ScheduledMessageDto {
                id: row.id,
                guild_id: row.guild_id.to_string(),
                channel_id: row.channel_id.to_string(),
                channel_name,
                content: row.content,
                mention_mode: row.mention_mode,
                status,
                scheduled_at: row.scheduled_at,
                created_by: row.created_by.to_string(),
                created_by_name,
                posted_at: row.posted_at,
                posted_message_id: row.posted_message_id.map(|id| id.to_string()),
                failed_at: row.failed_at,
                failure_reason: row.failure_reason,
                created_at: row.created_at,
                updated_at: row.updated_at,
            }
        })
        .collect()
}

pub async fn get_announcement_settings(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<AnnouncementSettingsResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let settings = db::announcements::get_settings(&state.pool, gid)
        .await
        .map_err(|e| map_announcement_err("get_announcement_settings", e))?;
    let scheduled_counts = db::announcements::count_by_status(&state.pool, gid)
        .await
        .unwrap_or_default();
    let (total_profiles, profiles_with_birthday) =
        db::profiles::count_profiles_summary(&state.pool, gid)
            .await
            .unwrap_or((0, 0));
    let last_scheduled_sweep = db::jobs::get_last_run(&state.pool, gid, JOB_SCHEDULED_MESSAGES)
        .await
        .ok()
        .flatten()
        .map(|dt| dt.to_rfc3339());
    let last_birthday_sweep = db::jobs::get_last_run(&state.pool, gid, JOB_BIRTHDAY_ANNOUNCEMENTS)
        .await
        .ok()
        .flatten()
        .map(|dt| dt.to_rfc3339());

    Ok(Json(AnnouncementSettingsResponse {
        settings,
        scheduled_counts,
        total_profiles,
        profiles_with_birthday,
        last_scheduled_sweep,
        last_birthday_sweep,
    }))
}

pub async fn update_announcement_settings(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpdateAnnouncementSettingsRequest>,
) -> Result<Json<AnnouncementSettingsResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let birthday_channel_id = parse_optional_snowflake(
        payload.birthday_channel_id.as_deref(),
        "Birthday announcement channel ID",
    )?;
    let prev = db::announcements::get_settings(&state.pool, gid)
        .await
        .map_err(|e| map_announcement_err("get_announcement_settings", e))?;
    let prev_birthday_cid = prev
        .birthday_channel_id
        .and_then(from_db_id)
        .map(|n| n.get());
    if let Some(cid) = birthday_channel_id
        && birthday_channel_id != prev_birthday_cid
    {
        validate_guild_text_channel(&state, gid, cid, "Birthday announcement channel").await?;
    }

    let settings = db::announcements::upsert_settings(
        &state.pool,
        gid,
        &UpdateProfileBirthdaySettings {
            scheduled_announcements_enabled: payload.scheduled_announcements_enabled,
            birthday_announcements_enabled: payload.birthday_announcements_enabled,
            birthday_channel_id,
            guild_timezone: payload.guild_timezone,
            birthday_announce_hour: payload.birthday_announce_hour,
            birthday_message_template: payload.birthday_message_template,
        },
    )
    .await
    .map_err(|e| map_announcement_err("upsert_announcement_settings", e))?;

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "config_updated",
        None,
        birthday_channel_id,
        staff_uid,
        &format!(
            "Updated scheduled announcements & birthday settings (scheduled={}, birthdays={}, tz={}, hour={})",
            settings.scheduled_announcements_enabled,
            settings.birthday_announcements_enabled,
            settings.guild_timezone,
            settings.birthday_announce_hour
        ),
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Announcements,
            "announcements.settings_updated",
            format!(
                "Updated announcement & birthday settings (scheduled={}, birthdays={}, tz={})",
                settings.scheduled_announcements_enabled,
                settings.birthday_announcements_enabled,
                settings.guild_timezone
            ),
        )
        .target(
            AuditTargetType::Settings,
            "announcements",
            "Announcement Settings",
        )
        .details(serde_json::json!({
            "scheduled_announcements_enabled": settings.scheduled_announcements_enabled,
            "birthday_announcements_enabled": settings.birthday_announcements_enabled,
            "birthday_channel_id": birthday_channel_id.map(|c| c.to_string()),
            "guild_timezone": settings.guild_timezone,
            "birthday_announce_hour": settings.birthday_announce_hour,
        })),
    )
    .await;

    get_announcement_settings(AdminAuth(staff), State(state)).await
}

pub async fn list_scheduled_messages_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Query(query): Query<ScheduledListQuery>,
) -> Result<Json<ScheduledMessagesListResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).clamp(0, 100_000);
    let filter = ScheduledStatusFilter::from_raw(query.status.as_deref());

    let (rows, total) =
        db::announcements::list_scheduled_messages(&state.pool, gid, filter, limit, offset)
            .await
            .map_err(|e| map_announcement_err("list_scheduled_messages", e))?;
    let counts = db::announcements::count_by_status(&state.pool, gid)
        .await
        .unwrap_or_default();
    let data = enrich_scheduled_rows(&state, gid, rows).await;
    let has_more = offset.saturating_add(data.len() as i64) < total;

    Ok(Json(ScheduledMessagesListResponse {
        data,
        counts,
        pagination: PaginationDto {
            total,
            limit,
            offset,
            has_more,
        },
    }))
}

pub async fn create_scheduled_message_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<CreateScheduledMessageRequest>,
) -> Result<(StatusCode, Json<ScheduledMessageMutationResponse>), ApiError> {
    let gid = staff.require_guild_id()?;
    let channel_nz = parse_snowflake(&payload.channel_id).map_err(|msg| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("Invalid channel_id: {msg}"),
        )
    })?;
    validate_guild_text_channel(&state, gid, channel_nz.get(), "Target channel").await?;

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let row = db::announcements::create_scheduled_message(
        &state.pool,
        gid,
        staff_uid,
        &ScheduledMessageInput {
            channel_id: channel_nz.get(),
            content: &payload.content,
            mention_mode: payload.mention_mode.as_deref(),
            scheduled_at_iso: &payload.scheduled_at,
        },
        Utc::now(),
    )
    .await
    .map_err(|e| map_announcement_err("create_scheduled_message", e))?;

    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "scheduled_message_created",
        None,
        Some(channel_nz.get()),
        staff_uid,
        &format!(
            "Scheduled announcement #{} for {} in <#{}>",
            row.id,
            row.scheduled_at,
            channel_nz.get()
        ),
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Announcements,
            "announcements.scheduled_created",
            format!(
                "Scheduled announcement #{} for {}",
                row.id, row.scheduled_at
            ),
        )
        .target(
            AuditTargetType::ScheduledMessage,
            row.id.to_string(),
            format!("Scheduled #{}", row.id),
        )
        .details(serde_json::json!({
            "scheduled_id": row.id,
            "channel_id": channel_nz.get().to_string(),
            "scheduled_at": row.scheduled_at,
            "mention_mode": row.mention_mode,
        })),
    )
    .await;

    info!(
        scheduled_id = row.id,
        channel_id = channel_nz.get(),
        scheduled_at = %row.scheduled_at,
        by = %staff.username,
        "Scheduled new Discord announcement"
    );

    let enriched = enrich_scheduled_rows(&state, gid, vec![row])
        .await
        .into_iter()
        .next()
        .ok_or_else(|| internal_db_error("enrich_scheduled_message", "missing row"))?;

    Ok((
        StatusCode::CREATED,
        Json(ScheduledMessageMutationResponse { message: enriched }),
    ))
}

pub async fn update_scheduled_message_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
    Json(payload): Json<CreateScheduledMessageRequest>,
) -> Result<Json<ScheduledMessageMutationResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let channel_nz = parse_snowflake(&payload.channel_id).map_err(|msg| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("Invalid channel_id: {msg}"),
        )
    })?;
    validate_guild_text_channel(&state, gid, channel_nz.get(), "Target channel").await?;

    let row = db::announcements::update_pending_scheduled_message(
        &state.pool,
        gid,
        id,
        &ScheduledMessageInput {
            channel_id: channel_nz.get(),
            content: &payload.content,
            mention_mode: payload.mention_mode.as_deref(),
            scheduled_at_iso: &payload.scheduled_at,
        },
        Utc::now(),
    )
    .await
    .map_err(|e| map_announcement_err("update_scheduled_message", e))?;

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "scheduled_message_updated",
        None,
        Some(channel_nz.get()),
        staff_uid,
        &format!(
            "Updated scheduled announcement #{} (new time: {})",
            row.id, row.scheduled_at
        ),
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Announcements,
            "announcements.scheduled_updated",
            format!(
                "Updated scheduled announcement #{} (scheduled for {})",
                row.id, row.scheduled_at
            ),
        )
        .target(
            AuditTargetType::ScheduledMessage,
            row.id.to_string(),
            format!("Scheduled #{}", row.id),
        )
        .details(serde_json::json!({
            "scheduled_id": row.id,
            "channel_id": channel_nz.get().to_string(),
            "scheduled_at": row.scheduled_at,
            "mention_mode": row.mention_mode,
        })),
    )
    .await;

    let enriched = enrich_scheduled_rows(&state, gid, vec![row])
        .await
        .into_iter()
        .next()
        .ok_or_else(|| internal_db_error("enrich_scheduled_message", "missing row"))?;

    Ok(Json(ScheduledMessageMutationResponse { message: enriched }))
}

pub async fn cancel_scheduled_message_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    AxumPath(id): AxumPath<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let gid = staff.require_guild_id()?;
    let deleted = db::announcements::cancel_scheduled_message(&state.pool, gid, id)
        .await
        .map_err(|e| map_announcement_err("cancel_scheduled_message", e))?;

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "scheduled_message_cancelled",
        None,
        from_db_id(deleted.channel_id).map(|nz| nz.get()),
        staff_uid,
        &format!("Cancelled scheduled announcement #{}", deleted.id),
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Announcements,
            "announcements.scheduled_cancelled",
            format!("Cancelled scheduled announcement #{}", deleted.id),
        )
        .target(
            AuditTargetType::ScheduledMessage,
            deleted.id.to_string(),
            format!("Scheduled #{}", deleted.id),
        )
        .details(serde_json::json!({
            "scheduled_id": deleted.id,
            "channel_id": from_db_id(deleted.channel_id).map(|nz| nz.get().to_string()),
        })),
    )
    .await;

    Ok(Json(serde_json::json!({
        "cancelled": true,
        "id": deleted.id,
    })))
}

pub async fn run_birthdays_now_api(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<BirthdaySweepSummary>, ApiError> {
    let gid = staff.require_guild_id()?;
    let summary = run_birthday_announcements_sweep(&state, gid, true)
        .await
        .map_err(|msg| {
            let status = if msg.contains("offline") {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::BAD_REQUEST
            };
            ApiError::new(status, msg)
        })?;

    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "birthday_sweep_manual",
        None,
        None,
        staff_uid,
        &format!(
            "Triggered birthday check for {} ({}): announced {} of {} eligible",
            summary.local_date, summary.timezone, summary.announced_count, summary.eligible_count
        ),
    )
    .await;
    let _ = db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Announcements,
            "announcements.birthdays_triggered",
            format!(
                "Triggered birthday announcements ({}): announced {} of {} eligible",
                summary.local_date, summary.announced_count, summary.eligible_count
            ),
        )
        .target(AuditTargetType::Guild, gid.to_string(), "Birthday Sweep")
        .details(serde_json::json!({
            "local_date": summary.local_date,
            "timezone": summary.timezone,
            "announced_count": summary.announced_count,
            "eligible_count": summary.eligible_count,
        })),
    )
    .await;

    Ok(Json(summary))
}

// ── Member Self-Service Profile API (Tier 1 — MemberAuth) ────────────────────

#[derive(Debug, Serialize)]
pub struct MemberProfileSelfResponse {
    pub user_id: String,
    pub guild_id: String,
    pub is_guild_member: bool,
    pub privacy_scope_shared: bool,
    pub network_name: Option<String>,
    pub edit_version: String,
    pub paused: bool,
    pub has_saved_profile: bool,
    pub profile: Option<MemberProfileRow>,
    pub birthday_opted_out: bool,
    pub birthday_announcements_enabled: bool,
    pub guild_timezone: String,
}

#[derive(Debug, Deserialize)]
pub struct UpsertMemberProfileRequest {
    pub edit_version: Option<String>,
    pub display_name: String,
    pub pronouns: Option<String>,
    pub bio: Option<String>,
    pub location: Option<String>,
    pub timezone: Option<String>,
    pub birthday_month: Option<i16>,
    pub birthday_day: Option<i16>,
    pub avatar_url: Option<String>,
}

pub async fn get_my_profile(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
) -> Result<Json<MemberProfileSelfResponse>, ApiError> {
    let gid = member.require_guild_id()?;
    let uid = parse_snowflake(&member.user_id)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?
        .get();

    let settings = db::announcements::get_settings(&state.pool, gid)
        .await
        .map_err(|err| map_announcement_err("get_profile_settings", err))?;
    let owner = db::profiles::get_owner_profile(&state.pool, gid, uid)
        .await
        .map_err(|e| map_profile_err("get_my_profile", e))?;
    Ok(member_profile_response(
        gid,
        uid,
        member.is_guild_member,
        owner,
        settings,
    ))
}

fn member_profile_response(
    gid: u64,
    uid: u64,
    is_guild_member: bool,
    owner: db::profiles::OwnerProfile,
    settings: ProfileBirthdaySettingsRow,
) -> Json<MemberProfileSelfResponse> {
    Json(MemberProfileSelfResponse {
        user_id: uid.to_string(),
        guild_id: gid.to_string(),
        is_guild_member,
        privacy_scope_shared: is_guild_member && owner.shared_network_name.is_some(),
        network_name: if is_guild_member {
            owner.shared_network_name
        } else {
            None
        },
        edit_version: owner.edit_version,
        paused: owner.paused,
        has_saved_profile: owner.has_saved_profile,
        profile: owner.profile,
        birthday_opted_out: owner.birthday_opted_out,
        birthday_announcements_enabled: settings.birthday_announcements_enabled,
        guild_timezone: settings.guild_timezone,
    })
}

pub async fn upsert_my_profile(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpsertMemberProfileRequest>,
) -> Result<Json<MemberProfileSelfResponse>, ApiError> {
    let gid = member.require_guild_id()?;
    if !member.is_guild_member {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "guild_membership_required",
            "You must be a current member of this Discord server to create or update a community profile.",
        ));
    }
    let uid = parse_snowflake(&member.user_id)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?
        .get();

    // Don't report a successful save as a failure if the settings read fails.
    let settings = db::announcements::get_settings(&state.pool, gid)
        .await
        .map_err(|err| map_announcement_err("get_profile_settings", err))?;
    let owner = db::profiles::upsert_profile_checked(
        &state.pool,
        gid,
        uid,
        &UpsertMemberProfileInput {
            display_name: payload.display_name,
            pronouns: payload.pronouns,
            bio: payload.bio,
            location: payload.location,
            timezone: payload.timezone,
            birthday_month: payload.birthday_month,
            birthday_day: payload.birthday_day,
            avatar_url: payload.avatar_url,
        },
        payload.edit_version.as_deref(),
    )
    .await
    .map_err(|e| map_profile_err("upsert_my_profile", e))?;

    Ok(member_profile_response(
        gid,
        uid,
        member.is_guild_member,
        owner,
        settings,
    ))
}

#[derive(Debug, Deserialize)]
pub struct DeleteMemberProfileQuery {
    pub edit_version: Option<String>,
}

pub async fn delete_my_profile(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
    Query(query): Query<DeleteMemberProfileQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let gid = member.require_guild_id()?;
    let uid = parse_snowflake(&member.user_id)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?
        .get();

    let deleted =
        db::profiles::delete_profile_checked(&state.pool, gid, uid, query.edit_version.as_deref())
            .await
            .map_err(|e| map_profile_err("delete_my_profile", e))?;

    Ok(Json(serde_json::json!({
        "deleted": deleted, "edit_version": db::profiles::empty_profile_version(gid, uid)
    })))
}

// ── Admin Member Profiles Directory & Detail (PII-Hidden List / Full Detail) ─

#[derive(Debug, Deserialize, Default)]
pub struct AdminProfilesQuery {
    pub search: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct AdminProfilesListResponse {
    pub data: Vec<MemberProfileListItem>,
    pub pagination: PaginationDto,
}

#[derive(Debug, Serialize)]
pub struct AdminProfileDetailResponse {
    pub profile: MemberProfileRow,
    pub birthday_opted_out: bool,
}

/// Paginated list of community profiles with PII fields strictly excluded (`birthday`, `location`,
/// `timezone`, `bio`, `pronouns` are never returned here).
pub async fn list_admin_member_profiles(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    Query(query): Query<AdminProfilesQuery>,
) -> Result<Json<AdminProfilesListResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    let offset = query.offset.unwrap_or(0).clamp(0, 100_000);

    let (rows, total) =
        db::profiles::list_profiles_admin(&state.pool, gid, query.search.as_deref(), limit, offset)
            .await
            .map_err(|e| map_profile_err("list_admin_member_profiles", e))?;

    let has_more = offset.saturating_add(rows.len() as i64) < total;
    Ok(Json(AdminProfilesListResponse {
        data: rows,
        pagination: PaginationDto {
            total,
            limit,
            offset,
            has_more,
        },
    }))
}

/// Full profile detail for a specific member (PII visible to Moderators/Admins).
pub async fn get_admin_member_profile_detail(
    ModeratorAuth(staff): ModeratorAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
) -> Result<Json<AdminProfileDetailResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let uid = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?
        .get();

    let profile = db::profiles::get_profile(&state.pool, gid, uid)
        .await
        .map_err(|e| map_profile_err("get_admin_member_profile_detail", e))?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "No community profile found for that member.",
            )
        })?;
    let privacy_scope = db::networks::resolve_privacy_scope_key(&state.pool, gid)
        .await
        .map_err(|err| internal_db_error("resolve_profile_privacy_scope", err))?;
    let birthday_opted_out =
        db::privacy::is_restricted(&state.pool, &privacy_scope, uid, "birthday_announcements")
            .await
            .map_err(|e| internal_db_error("check_birthday_privacy_restriction", e))?;

    Ok(Json(AdminProfileDetailResponse {
        profile,
        birthday_opted_out,
    }))
}

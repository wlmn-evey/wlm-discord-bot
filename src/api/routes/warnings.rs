use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serenity::all::{Color, CreateEmbed, CreateMessage};
use serenity::model::id::{GuildId, UserId};

use super::flags::format_staff_actor;
use super::{default_true, internal_db_error};
use crate::api::auth::{ApiError, ModeratorAuth};
use crate::bot::moderation::{
    check_member_hierarchy_in_guild, resolve_warning_button_row, send_mod_log_with_components,
};
use crate::db;
use crate::db::warnings::FlagType;
use crate::serde_snowflake::{normalize_reason, parse_snowflake};
use crate::state::AppState;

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
    if handle.is_none() && state.config.discord_bot_token.is_some() && !staff.capabilities.is_admin
    {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Discord bot is temporarily disconnected; role hierarchy cannot be verified right now.",
        ));
    }

    if let Some(ref handle) = handle
        && staff_uid > 0
    {
        let target_user_id = UserId::new(uid_nz.get());
        let guild_id = GuildId::new(gid);
        let cached_member = handle
            .cache
            .guild(guild_id)
            .and_then(|guild| guild.members.get(&target_user_id).cloned());
        let resolved_member = match cached_member {
            Some(m) => Some(m),
            None => match guild_id.member(&handle.http, target_user_id).await {
                Ok(m) => Some(m),
                Err(serenity::Error::Http(ref e))
                    if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
                {
                    None
                }
                Err(_) => {
                    return Err(ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Could not verify target member role hierarchy with Discord; please try again.",
                    ));
                }
            },
        };
        if let Some(target_member) = resolved_member {
            if target_member.user.bot() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "You cannot issue moderation warnings against bots.",
                ));
            }
            let hierarchy_check = handle.cache.guild(guild_id).map(|guild| {
                check_member_hierarchy_in_guild(
                    &guild,
                    UserId::new(staff_uid),
                    &target_member,
                    &state.config.bot_owner_ids,
                )
            });
            match hierarchy_check {
                Some(Ok(())) => {}
                Some(Err(msg)) => return Err(ApiError::new(StatusCode::FORBIDDEN, msg)),
                None => {
                    return Err(ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Server role hierarchy cache is temporarily unavailable.",
                    ));
                }
            }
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
            .map(|g| g.name.to_string())
            .unwrap_or_else(|| "the server".to_string());
        let (color, dm_title, dm_intro) = match flag_type {
            FlagType::Yellow => (
                Color::from_rgb(250, 204, 21),
                format!("Yellow Warning from {guild_name}"),
                format!("The staff team in **{guild_name}** sent you a gentle warning."),
            ),
            FlagType::Red => (
                Color::RED,
                format!("Red Warning from {guild_name}"),
                format!("The staff team in **{guild_name}** sent you a serious warning."),
            ),
        };
        if payload.dm_user
            && let Ok(dm) = UserId::new(uid_nz.get())
                .create_dm_channel(&handle.http)
                .await
        {
            let dm_embed = CreateEmbed::new()
                .title(dm_title)
                .description(format!("{dm_intro}\n\n**Reason:** {safe_reason}"))
                .color(color);
            dm_sent = dm
                .id
                .widen()
                .send_message(&handle.http, CreateMessage::new().embed(dm_embed))
                .await
                .is_ok();
        }
        let dm_status = if !payload.dm_user {
            "Skipped"
        } else if dm_sent {
            "DM sent"
        } else {
            "Couldn't DM (DMs off)"
        };
        let log_embed = CreateEmbed::new()
            .title(format!("⚠️ Member Warned (#{warn_id} · Dashboard)"))
            .color(color)
            .field("Member", format!("<@{}>", uid_nz.get()), true)
            .field("Severity", flag_type.as_str().to_uppercase(), true)
            .field(
                "Moderator",
                format_staff_actor(&staff.display_name, staff_uid),
                true,
            )
            .field("DM Notice", dm_status, true)
            .field(
                "Warning History",
                format!("{active_user_warnings} active · {total_user_warnings} total"),
                true,
            )
            .field("Reason", &safe_reason, false);
        send_mod_log_with_components(
            &handle.http,
            &state,
            GuildId::new(gid),
            log_embed,
            vec![resolve_warning_button_row(warn_id)],
        )
        .await;
    }

    Ok(Json(CreateWarningResponse {
        id: warn_id,
        dm_sent,
        active_user_warnings,
        total_user_warnings,
    }))
}

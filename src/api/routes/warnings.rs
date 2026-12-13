use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serenity::all::Color;
use serenity::model::id::{GuildId, UserId};

use super::flags::format_staff_actor;
use super::{default_true, internal_db_error};
use crate::api::auth::{ApiError, ModeratorAuth};
use crate::bot::moderation::{
    ModLogCard, check_member_hierarchy_in_guild_with_bot, resolve_item_button, send_mod_log_v2,
    send_warning_dm_v2,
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
    let gid = staff.require_guild_id()?;
    super::require_live_member_actions(&state, gid).await?;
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
    if state.config.is_bot_owner(uid_nz.get()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "You cannot issue a warning against a bot owner.",
        ));
    }

    let handle = state.discord_handle().await;
    if handle.is_none() && state.config.discord_bot_token.is_some() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Discord bot is temporarily disconnected; member status and role hierarchy cannot be verified right now.",
        ));
    }

    if let Some(ref handle) = handle {
        let target_user_id = UserId::new(uid_nz.get());
        let guild_id = GuildId::new(gid);
        let bot_id = handle.cache.current_user().id;
        if target_user_id == bot_id {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "You cannot issue moderation warnings against bots.",
            ));
        }
        if handle
            .cache
            .guild(guild_id)
            .is_some_and(|guild| guild.owner_id == target_user_id)
        {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "You can't moderate the server owner.",
            ));
        }
        // Fetch live member state from Discord HTTP so warnings never rely on stale cached roles.
        let resolved_member = match guild_id.member(&handle.http, target_user_id).await {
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
        };
        if let Some(target_member) = resolved_member {
            if target_member.user.bot() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "You cannot issue moderation warnings against bots.",
                ));
            }
            if staff_uid > 0 {
                let hierarchy_check = handle.cache.guild(guild_id).map(|guild| {
                    check_member_hierarchy_in_guild_with_bot(
                        &guild,
                        bot_id,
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
        } else {
            // Target is not currently in the guild: still verify via Discord Users API that the
            // snowflake refers to a real non-bot user (`MOD-18`).
            match handle.http.get_user(target_user_id).await {
                Ok(user) if user.bot() => {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "You cannot issue moderation warnings against bots.",
                    ));
                }
                Ok(_) => {}
                Err(serenity::Error::Http(ref e))
                    if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
                {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "That Discord user ID does not exist.",
                    ));
                }
                Err(_) => {
                    return Err(ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Could not verify target Discord user with Discord; please try again.",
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

    let case_id = db::moderation::record_action(
        &state.pool,
        gid,
        &format!("warn_{}", flag_type.as_str()),
        Some(uid_nz.get()),
        None,
        staff_uid,
        &safe_reason,
    )
    .await
    .ok();
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.warning_created",
            format!("Issued {} warning #{warn_id}", flag_type.as_str()),
        )
        .target_member(uid_nz.get(), format!("User {}", uid_nz.get()))
        .details(serde_json::json!({
            "warning_id": warn_id,
            "case_id": case_id,
            "severity": flag_type.as_str(),
            "reason": safe_reason,
        })),
    )
    .await;

    let mut dm_sent = false;
    if let Some(handle) = handle {
        let guild_name = handle
            .cache
            .guild(GuildId::new(gid))
            .map(|g| g.name.to_string())
            .unwrap_or_else(|| "the server".to_string());
        let color = match flag_type {
            FlagType::Yellow => Color::from_rgb(250, 204, 21),
            FlagType::Red => Color::RED,
        };
        if payload.dm_user {
            dm_sent = send_warning_dm_v2(
                &handle.http,
                UserId::new(uid_nz.get()),
                &guild_name,
                flag_type,
                &safe_reason,
                case_id,
            )
            .await;
        }
        let dm_status = if !payload.dm_user {
            "Skipped"
        } else if dm_sent {
            "DM sent"
        } else {
            "Couldn't DM (DMs off)"
        };
        let mut log_card =
            ModLogCard::new(format!("⚠️ Member Warned (#{warn_id} · Dashboard)"), color)
                .field("Member", format!("<@{}>", uid_nz.get()))
                .field("Severity", flag_type.as_str().to_uppercase())
                .field(
                    "Moderator",
                    format_staff_actor(&staff.display_name, staff_uid),
                )
                .field("DM Notice", dm_status)
                .field(
                    "Warning History",
                    format!("{active_user_warnings} active · {total_user_warnings} total"),
                );
        if let Some(cid) = case_id {
            log_card = log_card.field("Case", format!("#{cid}"));
        }
        log_card = log_card
            .block("Reason", &safe_reason)
            .button(resolve_item_button(warn_id, true));
        if let Some((ch_id, msg_id)) =
            send_mod_log_v2(&handle.http, &state, GuildId::new(gid), log_card).await
        {
            let _ = db::warnings::set_warning_log_message(
                &state.pool,
                gid,
                warn_id,
                ch_id.get(),
                msg_id.get(),
            )
            .await;
        }
    }

    Ok(Json(CreateWarningResponse {
        id: warn_id,
        dm_sent,
        active_user_warnings,
        total_user_warnings,
    }))
}

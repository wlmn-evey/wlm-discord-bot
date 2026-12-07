use std::borrow::Cow;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serenity::builder::EditCurrentMember;
use serenity::model::id::GuildId;
use serenity::model::permissions::Permissions;
use tracing::{info, warn};

use crate::api::auth::{AdminAuth, ApiError};
use crate::config::{DEFAULT_BOT_NAME, MAX_BOT_NICKNAME_LEN};
use crate::db;
use crate::state::AppState;

use super::super::internal_db_error;

#[derive(Debug, Deserialize)]
pub struct UpdateBotNicknameRequest {
    #[serde(default)]
    pub nickname: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct BotNicknameResponse {
    pub ok: bool,
    pub guild_id: String,
    pub bot_nickname: Option<String>,
    pub bot_display_name: String,
    pub bot_global_name: String,
    pub message: String,
}

/// Validate and normalize a requested per-server Discord bot nickname.
///
/// - `None` or whitespace-only input returns `Ok(None)` (clear nickname back to default).
/// - Rejects control characters (`\n`, `\r`, `\t`, `\0`, etc.), `@everyone` / `@here`,
///   and names exceeding Discord's 32-character limit (checked in both Unicode scalars and UTF-16 code units).
pub fn validate_bot_nickname(raw: Option<&str>) -> Result<Option<String>, &'static str> {
    let Some(raw_str) = raw else {
        return Ok(None);
    };
    let trimmed = raw_str.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().any(char::is_control) {
        return Err("Bot nickname cannot contain line breaks or control characters.");
    }
    if trimmed.chars().count() > MAX_BOT_NICKNAME_LEN
        || trimmed.encode_utf16().count() > MAX_BOT_NICKNAME_LEN
    {
        return Err(
            "Bot nickname must be 32 characters or fewer (Discord's server nickname limit).",
        );
    }
    let lowered = trimmed.to_ascii_lowercase();
    if lowered.contains("@everyone") || lowered.contains("@here") {
        return Err("Bot nickname cannot contain @everyone or @here mentions.");
    }
    Ok(Some(trimmed.to_string()))
}

fn map_discord_nickname_error(guild_id: u64, err: serenity::Error) -> ApiError {
    if let serenity::Error::Http(ref http_err) = err {
        match http_err.status_code().map(|s| s.as_u16()) {
            Some(403) => {
                warn!(
                    guild_id,
                    error = %err,
                    "Discord denied bot nickname change (missing Change Nickname permission)"
                );
                return ApiError::with_code(
                    StatusCode::FORBIDDEN,
                    "missing_change_nickname_permission",
                    format!(
                        "{DEFAULT_BOT_NAME} needs the Change Nickname permission in this server. Enable it under Discord Server Settings → Roles."
                    ),
                );
            }
            Some(429) => {
                warn!(guild_id, error = %err, "Discord rate-limited bot nickname change");
                return ApiError::with_code(
                    StatusCode::TOO_MANY_REQUESTS,
                    "discord_rate_limited",
                    "Discord is temporarily rate-limiting nickname updates in this server. Wait a few seconds and try again.",
                );
            }
            Some(400) => {
                warn!(guild_id, error = %err, "Discord rejected requested bot nickname");
                return ApiError::with_code(
                    StatusCode::BAD_REQUEST,
                    "discord_rejected_nickname",
                    "Discord rejected that nickname. Try a shorter name without restricted terms or unsupported characters.",
                );
            }
            _ => {}
        }
    }
    warn!(guild_id, error = %err, "Discord API error while updating bot nickname");
    ApiError::new(
        StatusCode::BAD_GATEWAY,
        "Discord couldn't update the bot nickname right now. Please try again in a moment.",
    )
}

/// `PUT /api/config/bot-nickname` (and `/api/guilds/{guild_id}/config/bot-nickname`)
/// Update or clear the bot's Discord server nickname in the active guild (Server Admin or Bot Owner).
pub async fn update_bot_nickname(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpdateBotNicknameRequest>,
) -> Result<Json<BotNicknameResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let validated = validate_bot_nickname(payload.nickname.as_deref())
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::with_code(
            StatusCode::SERVICE_UNAVAILABLE,
            "bot_offline",
            format!(
                "{DEFAULT_BOT_NAME} is not connected to Discord yet. Try again once it's back online."
            ),
        ));
    };

    let bot_global_name = {
        let current = handle.cache.current_user();
        let raw = current.name.trim();
        if raw.is_empty() {
            DEFAULT_BOT_NAME.to_string()
        } else {
            raw.to_string()
        }
    };
    let bot_uid = handle.cache.current_user().id;

    if let Some(guild) = handle.cache.guild(GuildId::new(gid))
        && let Some(bm) = guild.members.get(&bot_uid)
        && !guild
            .member_permissions(bm)
            .contains(Permissions::CHANGE_NICKNAME)
    {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "missing_change_nickname_permission",
            format!(
                "{DEFAULT_BOT_NAME} needs the Change Nickname permission in this server. Enable it under Discord Server Settings → Roles."
            ),
        ));
    }

    // Consume a rate-limit slot only after verifying the bot is online and holds CHANGE_NICKNAME.
    if let Err(retry_after) = state.check_bot_nickname_rate_limit(gid) {
        return Err(ApiError::with_code(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            format!(
                "Too many bot nickname changes in this server. Please wait {retry_after} seconds and try again."
            ),
        ));
    }

    let audit_reason = format!("Bot nickname updated via dashboard by @{}", staff.username);
    let builder = EditCurrentMember::new()
        .nickname(validated.as_deref().map(Cow::Borrowed))
        .audit_log_reason(audit_reason);

    let updated_member = GuildId::new(gid)
        .edit_current_member(&handle.http, builder)
        .await
        .map_err(|err| map_discord_nickname_error(gid, err))?;

    let confirmed_nick = updated_member
        .nick
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    db::settings::set_bot_nickname(&state.pool, gid, confirmed_nick.as_deref())
        .await
        .map_err(|err| internal_db_error("set_bot_nickname", err))?;

    state.record_recent_bot_nickname(gid, confirmed_nick.clone());
    state.invalidate_guild_config(gid);

    let bot_display_name = confirmed_nick
        .clone()
        .unwrap_or_else(|| DEFAULT_BOT_NAME.to_string());

    let audit_detail = match &confirmed_nick {
        Some(nick) => format!("Changed server bot nickname to \"{nick}\""),
        None => format!("Reset server bot nickname to default ({DEFAULT_BOT_NAME})"),
    };
    let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
    if let Err(err) = db::moderation::record_action(
        &state.pool,
        gid,
        "bot_nickname_updated",
        None,
        None,
        staff_uid,
        &audit_detail,
    )
    .await
    {
        warn!(guild_id = gid, error = %err, "Failed to record bot_nickname_updated audit log");
    }
    db::admin_audit::record(
        &state.pool,
        super::super::audit_log::staff_audit_entry(
            &staff,
            gid,
            db::admin_audit::AuditCategory::Config,
            "config.bot_nickname_updated",
            &audit_detail,
        )
        .target(
            db::admin_audit::AuditTargetType::Guild,
            gid,
            &bot_display_name,
        )
        .details(serde_json::json!({ "bot_nickname": confirmed_nick })),
    )
    .await;

    info!(
        by = %staff.username,
        guild_id = gid,
        bot_nickname = ?confirmed_nick,
        "Updated per-server bot nickname via dashboard"
    );

    let message = match &confirmed_nick {
        Some(nick) => format!("Updated bot name in this server to \"{nick}\"."),
        None => format!("Reset bot name in this server back to default ({DEFAULT_BOT_NAME})."),
    };

    Ok(Json(BotNicknameResponse {
        ok: true,
        guild_id: gid.to_string(),
        bot_nickname: confirmed_nick,
        bot_display_name,
        bot_global_name,
        message,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_bot_nickname_handles_reset_and_trimming() {
        assert_eq!(validate_bot_nickname(None), Ok(None));
        assert_eq!(validate_bot_nickname(Some("")), Ok(None));
        assert_eq!(validate_bot_nickname(Some("   \t  ")), Ok(None));
        assert_eq!(
            validate_bot_nickname(Some("  BookClub WLMNOP  ")),
            Ok(Some("BookClub WLMNOP".to_string()))
        );
    }

    #[test]
    fn validate_bot_nickname_enforces_discord_length_and_safety_rules() {
        let exact_32 = "a".repeat(32);
        assert_eq!(validate_bot_nickname(Some(&exact_32)), Ok(Some(exact_32)));

        let too_long = "a".repeat(33);
        assert!(validate_bot_nickname(Some(&too_long)).is_err());

        // 16 four-byte emojis = 16 scalar chars but 32 UTF-16 code units (allowed).
        let emoji_32_utf16 = "🍅".repeat(16);
        assert_eq!(
            validate_bot_nickname(Some(&emoji_32_utf16)),
            Ok(Some(emoji_32_utf16))
        );
        // 17 four-byte emojis = 34 UTF-16 code units (rejected).
        let emoji_34_utf16 = "🍅".repeat(17);
        assert!(validate_bot_nickname(Some(&emoji_34_utf16)).is_err());

        assert!(validate_bot_nickname(Some("WLMNOP\nHelper")).is_err());
        assert!(validate_bot_nickname(Some("WLMNOP\rHelper")).is_err());
        assert!(validate_bot_nickname(Some("WLMNOP\0Helper")).is_err());
        assert!(validate_bot_nickname(Some("WLMNOP\tHelper")).is_err());
        assert!(validate_bot_nickname(Some("Ping @everyone")).is_err());
        assert!(validate_bot_nickname(Some("Ping @HERE")).is_err());
    }
}

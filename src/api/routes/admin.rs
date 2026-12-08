use std::path::PathBuf;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use chrono::Utc;
use futures_util::stream;
use serde::{Deserialize, Serialize};
use serenity::model::id::{ChannelId, GuildId};
use tokio::io::AsyncReadExt;
use tracing::{error, info, warn};

use crate::api::auth::{AdminAuth, ApiError, BotOwnerAuth};
use crate::bot::approval::post_waiting_room_panel;
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::state::AppState;

use super::audit_log::staff_audit_entry;
use super::{AllowedChannelKinds, parse_optional_snowflake, validate_guild_channel_strict};

#[derive(Debug, Deserialize, Default)]
pub struct SetupWaitingRoomRequest {
    pub channel_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ActionResultResponse {
    pub ok: bool,
    pub message: String,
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

    let gid = staff.require_guild_id()?;
    let gcfg = state.guild_config(gid).await;

    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };

    let target_cid = parse_optional_snowflake(payload.channel_id.as_deref(), "channel_id")?
        .or(gcfg.approval_waiting_room_channel_id)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "No waiting room channel configured or provided.",
            )
        })?;

    let Some((guild_name, channel_label)) = validate_guild_channel_strict(
        &state,
        gid,
        target_cid,
        "Waiting Room channel",
        AllowedChannelKinds::TextOrNews,
        false,
        true,
    )
    .await?
    else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Server channel cache is not ready yet. Try again in a moment.",
        ));
    };

    let format_hint = gcfg.pronoun_format_hint.clone();

    post_waiting_room_panel(
        &handle.http,
        ChannelId::new(target_cid).widen(),
        &guild_name,
        format_hint.as_deref(),
    )
    .await
    .map_err(|err| {
        warn!(guild_id = gid, channel_id = target_cid, error = %err, "Failed to post waiting room panel via API");
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Discord rejected posting to that channel. Check that the bot has Send Messages and Embed Links permissions.",
        )
    })?;

    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            gid,
            AuditCategory::Config,
            "config.panel_posted",
            format!("Posted waiting room pronoun panel in {channel_label}"),
        )
        .target(AuditTargetType::Channel, target_cid, &channel_label)
        .details(serde_json::json!({ "panel": "waiting_room" })),
    )
    .await;

    info!(by = %staff.username, guild_id = gid, channel_id = target_cid, "Posted waiting room pronoun panel via dashboard");
    Ok(Json(ActionResultResponse {
        ok: true,
        message: format!("Posted the pronoun selection panel in {channel_label}."),
    }))
}

pub async fn action_sync_commands(
    AdminAuth(staff): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<ActionResultResponse>, ApiError> {
    let gid = staff.require_guild_id()?;
    let Some(handle) = state.discord_handle().await else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is not connected to Discord yet.",
        ));
    };

    let commands = crate::bot::all_commands();
    let count = commands.len();
    let guild_label = handle
        .cache
        .guild(GuildId::new(gid))
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "your server".to_string());

    // Clear any legacy per-guild command overrides so global slash commands never duplicate (`HYG-08`).
    GuildId::new(gid)
        .set_commands(&handle.http, &[])
        .await
        .map_err(|err| {
            error!(
                guild_id = gid,
                error = %err,
                "Failed to clear legacy guild slash command overrides via API"
            );
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected clearing legacy guild slash command overrides.",
            )
        })?;

    if staff.is_bot_owner {
        poise::builtins::register_globally(&handle.http, &commands)
            .await
            .map_err(|err| {
                error!(error = %err, "Failed to sync global slash commands via API");
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Discord rejected global slash command registration.",
                )
            })?;
        db::admin_audit::record(
            &state.pool,
            staff_audit_entry(
                &staff,
                gid,
                AuditCategory::Config,
                "config.commands_synced",
                format!("Synced {count} global slash commands and cleared legacy overrides"),
            )
            .target(AuditTargetType::Guild, gid, &guild_label)
            .details(serde_json::json!({ "command_count": count, "global_sync": true })),
        )
        .await;
        info!(by = %staff.username, guild_id = gid, count, "Synced global slash commands via dashboard");
        Ok(Json(ActionResultResponse {
            ok: true,
            message: format!(
                "Synced {count} global slash commands and cleared legacy overrides in {guild_label}."
            ),
        }))
    } else {
        db::admin_audit::record(
            &state.pool,
            staff_audit_entry(
                &staff,
                gid,
                AuditCategory::Config,
                "config.commands_synced",
                format!("Cleared legacy guild slash command overrides in {guild_label}"),
            )
            .target(AuditTargetType::Guild, gid, &guild_label)
            .details(serde_json::json!({ "command_count": count, "global_sync": false })),
        )
        .await;
        info!(by = %staff.username, guild_id = gid, "Cleared legacy guild slash command overrides via dashboard");
        Ok(Json(ActionResultResponse {
            ok: true,
            message: format!(
                "Refreshed slash command registration for {guild_label} (global commands active)."
            ),
        }))
    }
}

struct TempBackupFile(PathBuf);

impl Drop for TempBackupFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn create_private_backup_dir(log_dir: &str) -> std::io::Result<PathBuf> {
    let base = if !log_dir.trim().is_empty() {
        PathBuf::from(log_dir)
    } else {
        std::env::temp_dir()
    };

    let staging = base.join(".wlm-backups-tmp");
    tokio::fs::create_dir_all(&staging).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o700)).await;
    }
    Ok(staging)
}

/// Stream a consistent, session-scrubbed logical PostgreSQL JSON backup created inside a
/// `REPEATABLE READ` read-only transaction (Bot Owner only, POST + CSRF).
pub async fn download_sqlite_backup(
    BotOwnerAuth(staff): BotOwnerAuth,
    State(state): State<AppState>,
) -> Result<Response, ApiError> {
    let Ok(_backup_guard) = state.backup_lock.try_lock() else {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "backup_in_progress",
            "A database backup is already in progress. Please wait a moment and try again.",
        ));
    };

    let staging_dir = create_private_backup_dir(&state.config.log_dir)
        .await
        .map_err(|err| {
            error!(error = %err, "Failed to create private backup staging directory");
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to prepare database backup staging directory.",
            )
        })?;

    let nonce: u64 = rand::random();
    let temp_guard = TempBackupFile(staging_dir.join(format!(
        "wlm-backup-{}-{nonce:x}.json",
        Utc::now().format("%Y%m%dT%H%M%SZ")
    )));

    if let Err(err) = db::create_online_backup(&state.pool, &temp_guard.0).await {
        error!(error = %err, "PostgreSQL online backup failed");
        return Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to generate PostgreSQL database snapshot.",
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

    if let Some(gid) = state.primary_guild_id().await {
        let staff_uid = staff.user_id.parse::<u64>().unwrap_or(0);
        let _ = db::moderation::record_action(
            &state.pool,
            gid,
            "admin_backup",
            None,
            None,
            staff_uid,
            &format!("Downloaded sanitized PostgreSQL backup ({file_len} bytes)"),
        )
        .await;
    }
    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &staff,
            0,
            AuditCategory::Security,
            "security.backup_downloaded",
            format!("Downloaded sanitized PostgreSQL backup ({file_len} bytes)"),
        )
        .target(AuditTargetType::Backup, "postgres", "PostgreSQL Backup")
        .details(serde_json::json!({ "bytes": file_len })),
    )
    .await;

    info!(by = %staff.username, bytes = file_len, "Admin streaming sanitized online PostgreSQL backup");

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
        "attachment; filename=\"wlm-bot-backup-{}.json\"",
        Utc::now().format("%Y%m%d-%H%M%S")
    );
    let mut resp = Response::new(Body::from_stream(chunk_stream));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    if let Ok(cd) = HeaderValue::from_str(&filename) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
    }
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

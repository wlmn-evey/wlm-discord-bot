use std::path::{Path, PathBuf};

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use chrono::Utc;
use futures_util::stream;
use serde::{Deserialize, Serialize};
use serenity::model::channel::ChannelType;
use serenity::model::id::{ChannelId, GuildId};
use tokio::io::AsyncReadExt;
use tracing::{error, info, warn};

use crate::api::auth::{AdminAuth, ApiError};
use crate::bot::approval::post_waiting_room_panel;
use crate::db;
use crate::state::AppState;

use super::parse_optional_snowflake;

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

    let (guild_name, channel_label) = if let Some(gid) = state.config.guild_id {
        if let Some(guild) = handle.cache.guild(GuildId::new(gid)) {
            let cid = ChannelId::new(target_cid);
            let Some(ch) = guild.viewable_channels.get(&cid) else {
                let msg = if guild.obfuscated_channels.contains_key(&cid) {
                    "The bot cannot view that channel yet. Grant View Channel permission first."
                        .to_string()
                } else {
                    "That channel was not found in this Discord server.".to_string()
                };
                return Err(ApiError::new(StatusCode::BAD_REQUEST, msg));
            };
            if !matches!(ch.base.kind, ChannelType::Text | ChannelType::News) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "Channel #{} must be a text or announcement channel.",
                        ch.base.name
                    ),
                ));
            }
            (guild.name.to_string(), format!("#{}", ch.base.name))
        } else {
            ("the server".to_string(), "the waiting room".to_string())
        }
    } else {
        ("the server".to_string(), "the waiting room".to_string())
    };

    let format_hint = if let Some(gid) = state.config.guild_id {
        crate::bot::approval::resolve_pronoun_config(&state, GuildId::new(gid))
            .await
            .1
    } else {
        None
    };

    post_waiting_room_panel(
        &handle.http,
        ChannelId::new(target_cid).widen(),
        &guild_name,
        format_hint.as_deref(),
    )
    .await
    .map_err(|err| {
        warn!(channel_id = target_cid, error = %err, "Failed to post waiting room panel via API");
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Discord rejected posting to that channel. Check that the bot has Send Messages and Embed Links permissions.",
        )
    })?;

    info!(by = %staff.username, channel_id = target_cid, "Posted waiting room pronoun panel via dashboard");
    Ok(Json(ActionResultResponse {
        ok: true,
        message: format!("Posted the pronoun selection panel in {channel_label}."),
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
        let guild_label = handle
            .cache
            .guild(GuildId::new(gid))
            .map(|g| g.name.to_string())
            .unwrap_or_else(|| "your server".to_string());
        info!(by = %staff.username, guild_id = gid, count, "Synced guild slash commands via dashboard");
        Ok(Json(ActionResultResponse {
            ok: true,
            message: format!("Synced {count} slash commands to {guild_label}."),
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

use poise::serenity_prelude as serenity;
use serenity::{
    CreateAllowedMentions, CreateInteractionResponse, CreateInteractionResponseFollowup,
    CreateInteractionResponseMessage,
};
use tracing::{error, warn};

use crate::state::AppState;

use super::{BotContext, BotError};

/// Deliver an ephemeral error notice safely even if the command already sent a public response,
/// deferred publicly, or emitted an `IS_COMPONENTS_V2` message (where a plain `content` edit fails
/// with HTTP 400 / 50035).
async fn send_ephemeral_error(ctx: BotContext<'_>, message: impl Into<String>) {
    let msg = message.into();
    match ctx {
        poise::Context::Application(app_ctx) => {
            let initial = app_ctx
                .interaction
                .create_response(
                    ctx.http(),
                    CreateInteractionResponse::Message(
                        CreateInteractionResponseMessage::new()
                            .content(&msg)
                            .ephemeral(true)
                            .allowed_mentions(CreateAllowedMentions::new()),
                    ),
                )
                .await;
            if initial.is_err()
                && let Err(err) = app_ctx
                    .interaction
                    .create_followup(
                        ctx.http(),
                        CreateInteractionResponseFollowup::new()
                            .content(msg)
                            .ephemeral(true)
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await
            {
                warn!(
                    command = %ctx.command().name,
                    error = %err,
                    "Failed to deliver ephemeral error followup"
                );
            }
        }
        poise::Context::Prefix(_) => {
            if let Err(err) = ctx
                .send(
                    poise::CreateReply::default()
                        .content(msg)
                        .ephemeral(true)
                        .allowed_mentions(CreateAllowedMentions::new()),
                )
                .await
            {
                warn!(
                    command = %ctx.command().name,
                    error = %err,
                    "Failed to deliver prefix error response"
                );
            }
        }
    }
}

pub(super) async fn handle_framework_error(error: poise::FrameworkError<'_, AppState, BotError>) {
    match error {
        poise::FrameworkError::Command { error, ctx, .. } => {
            error!(command = %ctx.command().name, error = %error, "Error executing command");
            send_ephemeral_error(
                ctx,
                "Something went wrong running that command. Try again in a moment!",
            )
            .await;
        }
        poise::FrameworkError::CommandPanic { payload, ctx, .. } => {
            error!(
                command = %ctx.command().name,
                payload = ?payload,
                "Panic while executing command"
            );
            send_ephemeral_error(
                ctx,
                "Something unexpected went wrong running that command. Please try again!",
            )
            .await;
        }
        poise::FrameworkError::MissingUserPermissions {
            missing_permissions,
            ctx,
            ..
        } => {
            let msg = match missing_permissions {
                Some(perms) => format!("You'll need `{perms}` to use this command."),
                None => "You don't have permission to use this command.".to_string(),
            };
            send_ephemeral_error(ctx, msg).await;
        }
        poise::FrameworkError::MissingBotPermissions {
            missing_permissions,
            ctx,
            ..
        } => {
            send_ephemeral_error(
                ctx,
                format!("I'm missing the `{missing_permissions}` permission I need for that."),
            )
            .await;
        }
        poise::FrameworkError::CooldownHit {
            remaining_cooldown,
            ctx,
            ..
        } => {
            let secs = remaining_cooldown.as_secs().max(1);
            send_ephemeral_error(
                ctx,
                format!(
                    "⏳ Slow down! You can use `/{}` again in **{secs}s**.",
                    ctx.command().name
                ),
            )
            .await;
        }
        poise::FrameworkError::ArgumentParse {
            error, input, ctx, ..
        } => {
            warn!(
                command = %ctx.command().name,
                input = ?input,
                error = %error,
                "Failed to parse slash command argument"
            );
            let bad = input
                .as_deref()
                .map(|v| v.trim())
                .filter(|v| !v.is_empty())
                .map(|v| format!(" (`{}`)", crate::serde_snowflake::truncate_chars(v, 40)))
                .unwrap_or_default();
            send_ephemeral_error(
                ctx,
                format!(
                    "Couldn't understand that option{bad}. Please check the value and try again."
                ),
            )
            .await;
        }
        poise::FrameworkError::NotAnOwner { ctx, .. } => {
            send_ephemeral_error(ctx, "Only the bot owner can run that command.").await;
        }
        poise::FrameworkError::GuildOnly { ctx, .. } => {
            send_ephemeral_error(ctx, "You can only use that command inside a server.").await;
        }
        poise::FrameworkError::SubcommandRequired { ctx } => {
            send_ephemeral_error(
                ctx,
                format!(
                    "Please pick one of the subcommands under `/{}`.",
                    ctx.command().name
                ),
            )
            .await;
        }
        poise::FrameworkError::CommandCheckFailed { error, ctx, .. } => {
            if let Some(err) = error {
                error!(
                    command = %ctx.command().name,
                    error = %err,
                    "Error evaluating command check"
                );
                send_ephemeral_error(
                    ctx,
                    "Something went wrong checking access for that command. Please try again.",
                )
                .await;
            }
            // When `error` is `None`, the `command_check` hook intentionally declined the command
            // (and already sent its own ephemeral explanation), so do not emit a duplicate error.
        }
        poise::FrameworkError::PermissionFetchFailed { ctx, .. } => {
            warn!(
                command = %ctx.command().name,
                "Could not verify command permissions because Discord guild/member cache is still warming"
            );
            send_ephemeral_error(
                ctx,
                "I'm still warming up server permission cache right now — please try that command again in a few seconds.",
            )
            .await;
        }
        other => {
            if let Some(ctx) = other.ctx() {
                error!(command = %ctx.command().name, error = %other, "Unhandled poise command error");
                send_ephemeral_error(
                    ctx,
                    "Couldn't run that command right now. Please try again in a moment.",
                )
                .await;
            } else {
                error!(error = %other, "Unhandled poise framework error");
            }
        }
    }
}

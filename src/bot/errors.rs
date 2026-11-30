use tracing::error;

use crate::state::AppState;

use super::BotError;

pub(super) async fn handle_framework_error(error: poise::FrameworkError<'_, AppState, BotError>) {
    match error {
        poise::FrameworkError::Command { error, ctx, .. } => {
            error!(command = %ctx.command().name, error = %error, "Error executing command");
            let _ = ctx
                .send(
                    poise::CreateReply::default()
                        .content(
                            "Something went wrong running that command. Try again in a moment!",
                        )
                        .ephemeral(true),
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
            let _ = ctx
                .send(poise::CreateReply::default().content(msg).ephemeral(true))
                .await;
        }
        poise::FrameworkError::MissingBotPermissions {
            missing_permissions,
            ctx,
            ..
        } => {
            let _ = ctx
                .send(
                    poise::CreateReply::default()
                        .content(format!(
                            "I'm missing the `{missing_permissions}` permission I need for that."
                        ))
                        .ephemeral(true),
                )
                .await;
        }
        poise::FrameworkError::CooldownHit {
            remaining_cooldown,
            ctx,
            ..
        } => {
            let secs = remaining_cooldown.as_secs().max(1);
            let _ = ctx
                .send(
                    poise::CreateReply::default()
                        .content(format!(
                            "⏳ Slow down! You can use `/{}` again in **{secs}s**.",
                            ctx.command().name
                        ))
                        .ephemeral(true),
                )
                .await;
        }
        poise::FrameworkError::ArgumentParse {
            error, input, ctx, ..
        } => {
            let bad = input.map(|v| format!(" (`{v}`)")).unwrap_or_default();
            let _ = ctx
                .send(
                    poise::CreateReply::default()
                        .content(format!("Couldn't read that option{bad}: {error}"))
                        .ephemeral(true),
                )
                .await;
        }
        poise::FrameworkError::NotAnOwner { ctx, .. } => {
            let _ = ctx
                .send(
                    poise::CreateReply::default()
                        .content("Only the bot owner can run that command.")
                        .ephemeral(true),
                )
                .await;
        }
        poise::FrameworkError::GuildOnly { ctx, .. } => {
            let _ = ctx
                .send(
                    poise::CreateReply::default()
                        .content("You can only use that command inside a server.")
                        .ephemeral(true),
                )
                .await;
        }
        other => {
            if let Err(err) = poise::builtins::on_error(other).await {
                error!(error = %err, "Failed to handle poise framework error");
            }
        }
    }
}

pub mod approval;
pub mod core;
pub mod flag;
pub mod sam;
pub mod tomato_game;
pub mod welcome_wagon;

use std::collections::HashSet;

use poise::serenity_prelude as serenity;
use serenity::{ActivityData, FullEvent, GatewayIntents, GuildId, UserId};
use tracing::{error, info, warn};

use crate::state::{AppState, DiscordHandle};

pub type BotError = anyhow::Error;
pub type BotContext<'a> = poise::Context<'a, AppState, BotError>;

/// Start the Discord bot client and run until shutdown is requested or a fatal error occurs.
/// Errors are recorded in `AppState` rather than crashing the Dashboard API server.
pub async fn run_bot(state: AppState) {
    let Some(token) = state.config.discord_bot_token.clone() else {
        state
            .mark_bot_error("DISCORD_BOT_TOKEN is not configured.")
            .await;
        return;
    };

    if !state.missing_config.is_empty() {
        warn!(
            missing = ?state.missing_config,
            "Skipping Discord bot startup until required configuration keys are set."
        );
        return;
    }

    let owners: HashSet<UserId> = state
        .config
        .bot_owner_ids
        .iter()
        .copied()
        .map(UserId::new)
        .collect();

    let setup_state = state.clone();
    let framework = poise::Framework::builder()
        .options(poise::FrameworkOptions {
            commands: all_commands(),
            owners,
            on_error: |err| Box::pin(handle_framework_error(err)),
            event_handler: |framework, event| {
                Box::pin(handle_event(
                    framework.serenity_context,
                    event,
                    framework.user_data,
                ))
            },
            ..Default::default()
        })
        .setup(move |ctx, ready, framework| {
            let state = setup_state.clone();
            Box::pin(async move {
                info!(
                    bot_tag = %ready.user.tag(),
                    bot_id = ready.user.id.get(),
                    "Logged into Discord"
                );

                if let Some(guild_id) = state.config.guild_id {
                    poise::builtins::register_in_guild(
                        ctx,
                        &framework.options().commands,
                        GuildId::new(guild_id),
                    )
                    .await?;
                    info!(guild_id, "Registered guild slash commands");
                } else {
                    poise::builtins::register_globally(ctx, &framework.options().commands).await?;
                    info!("Registered global slash commands");
                }

                ctx.set_activity(Some(ActivityData::watching("for /help")));

                state
                    .mark_bot_ready(
                        ready.user.tag(),
                        ready.user.id.get(),
                        DiscordHandle {
                            http: ctx.http.clone(),
                            cache: ctx.cache.clone(),
                        },
                    )
                    .await;

                // Spawn background tasks governed by the shared CancellationToken
                approval::spawn_enforce_pronouns_task(ctx.clone(), state.clone());
                welcome_wagon::spawn_suggest_graduates_task(ctx.clone(), state.clone());
                welcome_wagon::spawn_graduation_queue_task(ctx.clone(), state.clone());
                sam::spawn_daily_appraisal_task(ctx.clone(), state.clone());

                Ok(state)
            })
        })
        .build();

    let intents = GatewayIntents::GUILDS
        | GatewayIntents::GUILD_MEMBERS
        | GatewayIntents::GUILD_MESSAGES
        | GatewayIntents::MESSAGE_CONTENT
        | GatewayIntents::GUILD_PRESENCES;

    let mut client = match serenity::ClientBuilder::new(token, intents)
        .framework(framework)
        .await
    {
        Ok(client) => client,
        Err(err) => {
            error!(error = %err, "Failed to initialize Discord client");
            state
                .mark_bot_error(format!("Failed to initialize Discord client: {err}"))
                .await;
            return;
        }
    };

    let shard_manager = client.shard_manager.clone();
    let shutdown = state.shutdown.clone();
    let shutdown_watcher = tokio::spawn(async move {
        shutdown.cancelled().await;
        info!("Shutting down Discord shards...");
        shard_manager.shutdown_all().await;
    });

    if let Err(err) = client.start().await {
        error!(error = %err, "Discord client terminated with error");
        state
            .mark_bot_error(format!("Discord client error: {err}"))
            .await;
    }

    shutdown_watcher.abort();
}

pub fn all_commands() -> Vec<poise::Command<AppState, BotError>> {
    vec![
        core::ping(),
        core::about(),
        core::serverinfo(),
        core::shutdown(),
        welcome_wagon::newmembers(),
        welcome_wagon::graduate(),
        flag::yellow(),
        flag::red(),
        sam::sam_update(),
        tomato_game::claim(),
        tomato_game::daily(),
        tomato_game::balance(),
        tomato_game::lootbox(),
        tomato_game::inventory(),
        tomato_game::tomato(),
        tomato_game::tomatoleaderboard(),
    ]
}

async fn handle_event(
    ctx: &serenity::Context,
    event: &FullEvent,
    state: &AppState,
) -> Result<(), BotError> {
    match event {
        FullEvent::GuildMemberAddition { new_member } => {
            approval::on_member_join(ctx, new_member, state).await;
        }
        FullEvent::GuildMemberUpdate {
            old_if_available,
            new: Some(after),
            ..
        } => {
            approval::on_member_update(ctx, old_if_available.as_ref(), after, state).await;
        }
        FullEvent::InteractionCreate { interaction } => {
            approval::on_interaction_create(ctx, interaction, state).await;
        }
        FullEvent::Message { new_message } => {
            welcome_wagon::on_message(new_message, state).await;
            tomato_game::on_message(ctx, new_message, state).await;
        }
        _ => {}
    }

    Ok(())
}

async fn handle_framework_error(error: poise::FrameworkError<'_, AppState, BotError>) {
    match error {
        poise::FrameworkError::Command { error, ctx, .. } => {
            error!(
                command = %ctx.command().qualified_name,
                error = %error,
                "Command execution error"
            );
            let _ = ctx
                .send(
                    poise::CreateReply::default()
                        .content("An unexpected error occurred while running that command.")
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
                Some(perms) => format!("You are missing required permissions: `{perms}`."),
                None => "You do not have permission to use this command.".to_string(),
            };
            let _ = ctx
                .send(poise::CreateReply::default().content(msg).ephemeral(true))
                .await;
        }
        poise::FrameworkError::NotAnOwner { ctx, .. } => {
            let _ = ctx
                .send(
                    poise::CreateReply::default()
                        .content("This command is restricted to bot owners.")
                        .ephemeral(true),
                )
                .await;
        }
        poise::FrameworkError::GuildOnly { ctx, .. } => {
            let _ = ctx
                .send(
                    poise::CreateReply::default()
                        .content("This command can only be used inside a server.")
                        .ephemeral(true),
                )
                .await;
        }
        other => {
            if let Err(err) = poise::builtins::on_error(other).await {
                error!(error = %err, "Failed to report Poise framework error");
            }
        }
    }
}

pub mod approval;
pub mod core;
pub mod flag;
pub mod levels;
pub mod moderation;
pub mod sam;
pub mod tomato_game;
pub mod welcome_wagon;

use std::collections::HashSet;
use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{
    ActivityData, ChunkGuildFilter, FullEvent, GatewayIntents, GuildId, Interaction, UserId,
};
use tracing::{error, info, warn};

use crate::state::{AppState, DiscordHandle};

pub type BotError = anyhow::Error;
pub type BotContext<'a> = poise::Context<'a, AppState, BotError>;

/// Start the Discord bot client with automatic exponential-backoff retry on transient failures,
/// running cleanly until `state.shutdown` is cancelled.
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

    let mut backoff_secs = 5u64;
    let mut background_tasks_spawned = false;

    loop {
        if state.shutdown.is_cancelled() {
            break;
        }

        let owners: HashSet<UserId> = state
            .config
            .bot_owner_ids
            .iter()
            .copied()
            .map(UserId::new)
            .collect();

        let setup_state = state.clone();
        let spawn_bg = !background_tasks_spawned;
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
                        if let Err(err) = poise::builtins::register_in_guild(
                            ctx,
                            &framework.options().commands,
                            GuildId::new(guild_id),
                        )
                        .await
                        {
                            state
                                .mark_bot_error(format!(
                                    "Failed to register guild slash commands: {err}"
                                ))
                                .await;
                            return Err(err.into());
                        }
                        info!(
                            guild_id,
                            commands = framework.options().commands.len(),
                            "Registered guild slash commands"
                        );
                    } else if let Err(err) =
                        poise::builtins::register_globally(ctx, &framework.options().commands).await
                    {
                        state
                            .mark_bot_error(format!(
                                "Failed to register global slash commands: {err}"
                            ))
                            .await;
                        return Err(err.into());
                    } else {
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

                    if spawn_bg {
                        approval::spawn_enforce_pronouns_task(state.clone());
                        welcome_wagon::spawn_suggest_graduates_task(state.clone());
                        welcome_wagon::spawn_graduation_queue_task(state.clone());
                        sam::spawn_daily_appraisal_task(state.clone());
                    }

                    Ok(state)
                })
            })
            .build();

        let intents = GatewayIntents::GUILDS
            | GatewayIntents::GUILD_MEMBERS
            | GatewayIntents::GUILD_MODERATION
            | GatewayIntents::GUILD_PRESENCES
            | GatewayIntents::GUILD_MESSAGES
            | GatewayIntents::DIRECT_MESSAGES
            | GatewayIntents::MESSAGE_CONTENT;

        let mut client = match serenity::ClientBuilder::new(&token, intents)
            .framework(framework)
            .await
        {
            Ok(client) => client,
            Err(err) => {
                error!(
                    error = %err,
                    retry_in_secs = backoff_secs,
                    "Failed to initialize Serenity client; retrying after backoff"
                );
                state
                    .mark_bot_error(format!("Discord client initialization failed: {err}"))
                    .await;
                tokio::select! {
                    _ = state.shutdown.cancelled() => {
                        state.mark_bot_offline().await;
                        break;
                    }
                    _ = tokio::time::sleep(std::time::Duration::from_secs(backoff_secs)) => {}
                }
                backoff_secs = (backoff_secs * 2).min(60);
                continue;
            }
        };

        let shard_manager = client.shard_manager.clone();
        let shutdown_signal = state.shutdown.clone();
        let shutdown_watcher = tokio::spawn(async move {
            shutdown_signal.cancelled().await;
            info!("Shutdown signal received; disconnecting Discord gateway shards");
            shard_manager.shutdown_all().await;
        });

        let start_result = client.start().await;
        shutdown_watcher.abort();

        if state.runtime.read().await.logged_in {
            background_tasks_spawned = true;
            backoff_secs = 5;
        }

        if state.shutdown.is_cancelled() {
            state.mark_bot_offline().await;
            break;
        }

        match start_result {
            Ok(()) => {
                warn!("Discord client exited unexpectedly without shutdown signal; retrying");
                state.mark_bot_offline().await;
            }
            Err(err) => {
                error!(error = %err, backoff_secs, "Discord client stopped with error; retrying after backoff");
                state
                    .mark_bot_error(format!("Discord gateway error: {err}"))
                    .await;
            }
        }

        tokio::select! {
            _ = state.shutdown.cancelled() => break,
            _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
        }
        backoff_secs = (backoff_secs * 2).min(60);
    }
}

pub fn all_commands() -> Vec<poise::Command<AppState, BotError>> {
    vec![
        // Core & Help
        core::help(),
        core::ping(),
        core::about(),
        core::serverinfo(),
        core::sync(),
        core::shutdown(),
        // Approval & Pronouns
        approval::pronouns(),
        approval::approve(),
        approval::setup_waiting_room(),
        // Welcome Wagon
        welcome_wagon::newmembers(),
        welcome_wagon::graduate(),
        welcome_wagon::ungraduate(),
        // Channel Flags & Full Moderation
        flag::yellow(),
        flag::red(),
        moderation::warn(),
        moderation::warnings(),
        moderation::flags(),
        moderation::resolve_flag(),
        moderation::reopen_flag(),
        moderation::delwarn(),
        moderation::timeout(),
        moderation::untimeout(),
        moderation::kick(),
        moderation::ban(),
        moderation::unban(),
        moderation::note(),
        moderation::notes(),
        moderation::delnote(),
        moderation::modlogs(),
        moderation::dossier(),
        moderation::slowmode(),
        moderation::lock(),
        moderation::unlock(),
        moderation::purge(),
        // Levels & XP
        levels::rank(),
        levels::leaderboard(),
        levels::xp(),
        // SAM Appraisal
        sam::sam_update(),
        sam::sam_report(),
        sam::sam_channel(),
        sam::sam_history(),
        sam::sam_exclude(),
        // Tomato Game
        tomato_game::claim(),
        tomato_game::daily(),
        tomato_game::balance(),
        tomato_game::lootbox(),
        tomato_game::tomato_shop(),
        tomato_game::inventory(),
        tomato_game::tomato(),
        tomato_game::tomato_duel(),
        tomato_game::tomato_optout(),
        tomato_game::tomato_info(),
        tomato_game::tomatostats(),
        tomato_game::give(),
        tomato_game::tomatoleaderboard(),
    ]
}

async fn handle_event(
    ctx: &serenity::Context,
    event: &FullEvent,
    state: &AppState,
) -> Result<(), BotError> {
    match event {
        FullEvent::GuildCreate { guild, .. } => {
            if state.config.guild_id == Some(guild.id.get()) {
                info!(
                    guild_id = guild.id.get(),
                    cached_members = guild.members.len(),
                    total_members = guild.member_count,
                    "Requesting full guild member chunk"
                );
                ctx.shard
                    .chunk_guild(guild.id, None, false, ChunkGuildFilter::None, None);
            }
        }
        FullEvent::GuildMemberAddition { new_member } => {
            approval::on_member_join(ctx, new_member, state).await;
        }
        FullEvent::GuildMemberRemoval { guild_id, user, .. } => {
            if state.config.guild_id == Some(guild_id.get()) {
                let _ =
                    crate::db::sessions::revoke_all_user_sessions(&state.pool, user.id.get()).await;
                let _ =
                    crate::db::graduations::remove_from_queue(&state.pool, user.id.get() as i64)
                        .await;
            }
        }
        FullEvent::GuildBanAddition {
            guild_id,
            banned_user,
            ..
        } => {
            if state.config.guild_id == Some(guild_id.get()) {
                let _ = crate::db::sessions::revoke_all_user_sessions(
                    &state.pool,
                    banned_user.id.get(),
                )
                .await;
                let _ = crate::db::graduations::remove_from_queue(
                    &state.pool,
                    banned_user.id.get() as i64,
                )
                .await;
            }
        }
        FullEvent::GuildMemberUpdate {
            old_if_available,
            new: Some(after),
            ..
        } => {
            if state.config.guild_id == Some(after.guild_id.get()) {
                let updated_caps = ctx.cache.guild(after.guild_id).map(|guild| {
                    crate::api::auth::capabilities_from_member(&guild, after, &state.config)
                });
                if let Some(caps) = updated_caps {
                    let uid = after.user.id.get();
                    if !caps.has_any_staff_access() {
                        let _ =
                            crate::db::sessions::revoke_all_user_sessions(&state.pool, uid).await;
                    } else {
                        let _ = crate::db::sessions::update_user_session_capabilities(
                            &state.pool,
                            uid,
                            caps.is_admin,
                            caps.is_moderator,
                            caps.is_welcome_wagon,
                        )
                        .await;
                    }
                }
            }
            approval::on_member_update(ctx, old_if_available.as_ref(), after, state).await;
        }
        FullEvent::InteractionCreate { interaction } => {
            if let Interaction::Component(component) = interaction
                && component
                    .data
                    .custom_id
                    .starts_with(moderation::BTN_RESOLVE_FLAG_PREFIX)
            {
                moderation::handle_resolve_flag_button(ctx, component, state).await;
            } else {
                approval::on_interaction_create(ctx, interaction, state).await;
            }
        }
        FullEvent::Message { new_message } => {
            welcome_wagon::on_message(new_message, state).await;
            levels::on_message(ctx, new_message, state).await;
            tomato_game::on_message(ctx, new_message, state).await;
        }
        _ => {}
    }

    Ok(())
}

async fn handle_framework_error(error: poise::FrameworkError<'_, AppState, BotError>) {
    match error {
        poise::FrameworkError::Setup { error, .. } => {
            error!(error = %error, "Failed to start bot framework");
        }
        poise::FrameworkError::Command { error, ctx, .. } => {
            error!(command = %ctx.command().name, error = %error, "Error executing command");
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
                None => "You do not have permission to run this command.".to_string(),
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
                            "I'm missing required Discord permissions to run that command: `{missing_permissions}`."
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
                        .content(format!("Invalid argument{bad}: {error}"))
                        .ephemeral(true),
                )
                .await;
        }
        poise::FrameworkError::NotAnOwner { ctx, .. } => {
            let _ = ctx
                .send(
                    poise::CreateReply::default()
                        .content("This command can only be used by the bot owner.")
                        .ephemeral(true),
                )
                .await;
        }
        poise::FrameworkError::GuildOnly { ctx, .. } => {
            let _ = ctx
                .send(
                    poise::CreateReply::default()
                        .content("This command can only be used inside a Discord server.")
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

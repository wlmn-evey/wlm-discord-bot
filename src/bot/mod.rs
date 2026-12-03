pub mod announcements;
pub mod approval;
pub mod ask_mod;
pub mod automod;
pub mod busy;
pub mod context_menus;
pub mod core;
pub mod donations;
mod errors;
pub mod flag;
pub mod goose;
pub mod help;
pub mod levels;
pub mod moderation;
pub mod privacy;
pub mod qa;
pub mod sam;
pub mod status;
pub mod suggestions;
pub mod tomato_game;
pub mod ui;
pub mod welcome_wagon;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{
    ActivityData, ChunkGuildFilter, FullEvent, GatewayIntents, GuildCreateGuild, GuildId,
    Interaction, Token, UserId,
};
use tracing::{error, info, warn};

use crate::state::{AppState, DiscordHandle};

pub type BotError = anyhow::Error;
pub type BotContext<'a> = poise::Context<'a, AppState, BotError>;

const FULL_SYNC_CHUNK_NONCE: &str = "wlm_full_member_sync";

struct BotEventHandler {
    spawn_background: Arc<AtomicBool>,
    commands_registered: Arc<AtomicBool>,
}

#[serenity::async_trait]
impl serenity::EventHandler for BotEventHandler {
    async fn dispatch(&self, ctx: &serenity::Context, event: &FullEvent) {
        let state = ctx.data_ref::<AppState>();
        if let Err(err) = handle_event(
            ctx,
            event,
            state,
            &self.spawn_background,
            &self.commands_registered,
        )
        .await
        {
            error!(error = %err, "Error handling Discord gateway event");
        }
    }
}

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

    let parsed_token: Token = match token.parse() {
        Ok(t) => t,
        Err(err) => {
            state
                .mark_bot_error(format!("Invalid DISCORD_BOT_TOKEN format: {err}"))
                .await;
            return;
        }
    };

    let mut backoff_secs = 5u64;
    let spawn_background = Arc::new(AtomicBool::new(true));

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

        let framework = poise::Framework::new(poise::FrameworkOptions {
            commands: all_commands(),
            owners,
            command_check: Some(|ctx| {
                Box::pin(async move {
                    if let Some(gid) = ctx.guild_id()
                        && !ctx.data().is_guild_allowed(gid.get())
                    {
                        let _ = ctx
                            .send(
                                poise::CreateReply::default()
                                    .content(
                                        "This bot is currently restricted to approved servers.",
                                    )
                                    .ephemeral(true),
                            )
                            .await;
                        return Ok(false);
                    }
                    Ok(true)
                })
            }),
            on_error: |err| Box::pin(errors::handle_framework_error(err)),
            ..Default::default()
        });

        let intents = GatewayIntents::GUILDS
            | GatewayIntents::GUILD_MEMBERS
            | GatewayIntents::GUILD_MODERATION
            | GatewayIntents::GUILD_PRESENCES
            | GatewayIntents::GUILD_VOICE_STATES
            | GatewayIntents::GUILD_MESSAGES
            | GatewayIntents::GUILD_MESSAGE_REACTIONS
            | GatewayIntents::DIRECT_MESSAGES
            | GatewayIntents::MESSAGE_CONTENT;

        let mut client = match serenity::ClientBuilder::new(parsed_token.clone(), intents)
            .data(Arc::new(state.clone()))
            .framework(Box::new(framework))
            .event_handler(Arc::new(BotEventHandler {
                spawn_background: Arc::clone(&spawn_background),
                commands_registered: Arc::new(AtomicBool::new(false)),
            }))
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

        let shutdown_trigger = client.shard_manager.get_shutdown_trigger();
        let shutdown_signal = state.shutdown.clone();
        let shutdown_watcher = tokio::spawn(async move {
            shutdown_signal.cancelled().await;
            info!("Shutdown signal received; disconnecting Discord gateway shards");
            let _ = shutdown_trigger();
        });

        let start_result = client.start().await;
        shutdown_watcher.abort();

        if state.runtime.read().await.logged_in {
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
        status::status(),
        core::sync(),
        core::shutdown(),
        // Approval & Pronouns & Profiles
        approval::pronouns(),
        announcements::profile(),
        approval::approve(),
        approval::waitingroom(),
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
        moderation::role(),
        moderation::promote(),
        moderation::note(),
        moderation::notes(),
        moderation::delnote(),
        moderation::modlogs(),
        moderation::dossier(),
        moderation::appeal(),
        moderation::modundo(),
        automod::raidmode(),
        moderation::slowmode(),
        moderation::lock(),
        moderation::unlock(),
        moderation::locks(),
        moderation::purge(),
        // Levels & XP
        levels::rank(),
        levels::leaderboard(),
        levels::xp(),
        // Privacy & GDPR
        privacy::privacy(),
        // Givebutter Donations & Supporter Role
        donations::donate(),
        // Community Q&A
        qa::qa(),
        qa::setup_qa_panel(),
        // Suggestion Box & Ask a Mod
        suggestions::suggest(),
        suggestions::setup_suggestion_panel(),
        ask_mod::ask_a_mod(),
        ask_mod::setup_ask_mod_panel(),
        // SAM Appraisal
        sam::sam_update(),
        sam::sam_report(),
        sam::sam_channel(),
        sam::sam_history(),
        sam::sam_exclude(),
        sam::sam_digest(),
        // Tomato Game
        tomato_game::tomato_admin(),
        tomato_game::claim(),
        tomato_game::daily(),
        tomato_game::balance(),
        tomato_game::lootbox(),
        tomato_game::tomato_shop(),
        tomato_game::inventory(),
        tomato_game::tomato(),
        tomato_game::basil(),
        tomato_game::splatted(),
        tomato_game::caprese(),
        tomato_game::tomato_duel(),
        tomato_game::tomato_optout(),
        tomato_game::tomato_info(),
        tomato_game::tomatostats(),
        tomato_game::give(),
        tomato_game::tomatoleaderboard(),
        // Goose Chaos Events
        goose::goose(),
        // Context Menus (5 User + 1 Message)
        context_menus::ctx_toss_tomato(),
        context_menus::ctx_check_rank(),
        context_menus::ctx_staff_dossier(),
        context_menus::ctx_quick_warn(),
        context_menus::ctx_add_staff_note(),
        context_menus::ctx_warn_message(),
    ]
}

async fn register_commands_with_retry(
    http: Arc<serenity::Http>,
    legacy_guild_id: Option<u64>,
    shutdown: tokio_util::sync::CancellationToken,
    commands_registered: Arc<AtomicBool>,
) {
    let commands = all_commands();
    let count = commands.len();
    let mut backoff_secs = 10u64;

    for attempt in 1..=5u8 {
        match poise::builtins::register_globally(&http, &commands).await {
            Ok(()) => {
                info!(commands = count, "Registered global slash commands");
                // Clear legacy guild-scoped commands from the primary guild so users never see duplicates.
                if let Some(gid) = legacy_guild_id
                    && let Err(err) = GuildId::new(gid).set_commands(&http, &[]).await
                {
                    warn!(
                        guild_id = gid,
                        error = %err,
                        "Failed to clear legacy guild-scoped slash commands (duplicate commands may appear until /sync runs)"
                    );
                }
                return;
            }
            Err(err) => {
                error!(
                    attempt,
                    retry_in_secs = backoff_secs,
                    error = %err,
                    "Failed to register global slash commands"
                );
                if attempt == 5 {
                    commands_registered.store(false, Ordering::SeqCst);
                    return;
                }
                tokio::select! {
                    _ = shutdown.cancelled() => {
                        commands_registered.store(false, Ordering::SeqCst);
                        return;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                }
                backoff_secs = (backoff_secs * 2).min(60);
            }
        }
    }
}

async fn handle_event(
    ctx: &serenity::Context,
    event: &FullEvent,
    state: &AppState,
    spawn_background: &AtomicBool,
    commands_registered: &Arc<AtomicBool>,
) -> Result<(), BotError> {
    match event {
        FullEvent::Ready { data_about_bot, .. } => {
            info!(
                bot_tag = %data_about_bot.user.tag(),
                bot_id = data_about_bot.user.id.get(),
                "Logged into Discord"
            );

            ctx.set_activity(Some(ActivityData::watching("for /help")));

            state
                .mark_bot_ready(
                    data_about_bot.user.tag().into_owned(),
                    data_about_bot.user.id.get(),
                    DiscordHandle {
                        http: ctx.http.clone(),
                        cache: ctx.cache.clone(),
                    },
                )
                .await;

            if spawn_background.swap(false, Ordering::SeqCst) {
                approval::spawn_onboarding_reconcile_task(state.clone());
                approval::spawn_enforce_pronouns_task(state.clone());
                welcome_wagon::spawn_suggest_graduates_task(state.clone());
                welcome_wagon::spawn_graduation_queue_task(state.clone());
                sam::spawn_daily_appraisal_task(state.clone());
                moderation::spawn_auto_unlock_task(state.clone());
                tomato_game::spawn_splatted_cleanup_task(state.clone());
                qa::spawn_qa_xp_award_task(state.clone());
                qa::spawn_qa_stale_escalation_task(state.clone());
                qa::spawn_qa_counter_reconciliation_task(state.clone());
                qa::spawn_qa_forum_reply_reconcile_task(state.clone());
                privacy::spawn_privacy_retention_task(state.clone());
                moderation::spawn_temp_ban_expiry_task(state.clone());
                moderation::spawn_appeal_timeout_task(state.clone());
                automod::spawn_raid_mode_expiry_task(state.clone());
                goose::spawn_goose_rampage_task(state.clone());
                goose::spawn_goose_arsenal_cleanup_task(state.clone());
                donations::spawn_donation_reconciliation_task(state.clone());
                announcements::spawn_scheduled_messages_task(state.clone());
                announcements::spawn_birthday_announcements_task(state.clone());
                levels::spawn_voice_xp_tick_task(state.clone());
            }

            for gid in state.active_guild_ids().await {
                qa::trigger_qa_forum_reply_reconciliation(
                    ctx.http.clone(),
                    ctx.cache.clone(),
                    state.clone(),
                    gid,
                    "ready",
                    true,
                );
            }

            if !commands_registered.swap(true, Ordering::SeqCst) {
                let http = ctx.http.clone();
                let legacy_guild_id = state.config.guild_id;
                let shutdown = state.shutdown.clone();
                let flag = Arc::clone(commands_registered);
                tokio::spawn(async move {
                    register_commands_with_retry(http, legacy_guild_id, shutdown, flag).await;
                });
            }
        }
        FullEvent::GuildCreate {
            guild: GuildCreateGuild::Available(guild),
            ..
        } => {
            let gid = guild.id.get();
            if !state.is_guild_allowed(gid) {
                warn!(
                    guild_id = gid,
                    guild_name = %guild.name,
                    "Ignoring guild not listed in ALLOWED_GUILD_IDS"
                );
                return Ok(());
            }
            let icon_hash = guild.icon.as_ref().map(|h| h.to_string());
            if let Err(err) = crate::db::guilds::upsert_guild(
                &state.pool,
                gid,
                &guild.name,
                icon_hash.as_deref(),
                true,
            )
            .await
            {
                warn!(guild_id = gid, error = %err, "Failed to upsert guild registry row on GuildCreate");
            }
            state.invalidate_guild_config(gid);
            info!(
                guild_id = gid,
                guild_name = %guild.name,
                cached_members = guild.members.len(),
                total_members = guild.member_count.get(),
                "Requesting full guild member chunk"
            );
            ctx.chunk_guild(
                guild.id,
                None,
                false,
                ChunkGuildFilter::None,
                Some(FULL_SYNC_CHUNK_NONCE.to_string()),
            );
            qa::trigger_qa_forum_reply_reconciliation(
                ctx.http.clone(),
                ctx.cache.clone(),
                state.clone(),
                gid,
                "guild_create",
                false,
            );
        }
        FullEvent::GuildUpdate { new_data, .. } => {
            let gid = new_data.id.get();
            if state.is_guild_allowed(gid) {
                let icon_hash = new_data.icon.as_ref().map(|h| h.to_string());
                let _ = crate::db::guilds::upsert_guild(
                    &state.pool,
                    gid,
                    &new_data.name,
                    icon_hash.as_deref(),
                    true,
                )
                .await;
                state.invalidate_guild_config(gid);
            }
        }
        FullEvent::GuildDelete { incomplete, .. } => {
            if !incomplete.unavailable {
                let gid = incomplete.id.get();
                info!(guild_id = gid, "Bot removed from guild; marking inactive");
                let _ = crate::db::guilds::mark_guild_inactive(&state.pool, gid).await;
                state.invalidate_guild_config(gid);
                state.voice_xp_sessions.retain(|(g, _), _| *g != gid);
            }
        }
        FullEvent::GuildMembersChunk { chunk, .. } => {
            let gid = chunk.guild_id.get();
            if state.is_guild_allowed(gid)
                && chunk
                    .nonce
                    .as_deref()
                    .is_none_or(|n| n == FULL_SYNC_CHUNK_NONCE)
                && chunk.chunk_index.saturating_add(1) >= chunk.chunk_count
            {
                info!(
                    guild_id = gid,
                    chunk_count = chunk.chunk_count,
                    "Guild member chunk sync complete; reconciling any missed downtime joins"
                );
                approval::trigger_missed_join_reconciliation(
                    ctx.http.clone(),
                    ctx.cache.clone(),
                    state.clone(),
                    chunk.guild_id,
                    "guild_members_chunk",
                );
            }
        }
        FullEvent::Resume { .. } => {
            info!("Discord gateway session resumed");
            for gid in state.active_guild_ids().await {
                info!(
                    guild_id = gid,
                    "Requesting full guild member chunk after gateway resume"
                );
                ctx.chunk_guild(
                    GuildId::new(gid),
                    None,
                    false,
                    ChunkGuildFilter::None,
                    Some(FULL_SYNC_CHUNK_NONCE.to_string()),
                );
                qa::trigger_qa_forum_reply_reconciliation(
                    ctx.http.clone(),
                    ctx.cache.clone(),
                    state.clone(),
                    gid,
                    "resume",
                    true,
                );
            }
        }
        FullEvent::GuildMemberAddition { new_member, .. } => {
            if !state.is_guild_allowed(new_member.guild_id.get()) {
                return Ok(());
            }
            automod::on_member_join_raid_check(ctx, new_member, state).await;
            approval::on_member_join(ctx, new_member, state).await;
            donations::resync_supporter_role_on_join(ctx, new_member, state).await;
            goose::on_member_join(ctx, new_member, state).await;
        }
        FullEvent::GuildMemberRemoval { guild_id, user, .. } => {
            let gid = guild_id.get();
            if state.is_guild_allowed(gid) {
                let uid = user.id.get();
                levels::clear_voice_session(state, gid, uid);
                let _ =
                    crate::db::sessions::revoke_user_guild_membership(&state.pool, uid, gid).await;
                let _ =
                    crate::db::graduations::remove_from_queue(&state.pool, gid, uid as i64).await;
                let _ = crate::db::tomato::clear_user_splatted(&state.pool, gid, uid).await;
                let _ = crate::db::goose::clear_user_activity(&state.pool, gid, uid).await;
                approval::cleanup_waiting_room_greeting(&ctx.http, state, gid, uid).await;
            }
        }
        FullEvent::GuildBanAddition {
            guild_id,
            banned_user,
            ..
        } => {
            let gid = guild_id.get();
            if state.is_guild_allowed(gid) {
                let uid = banned_user.id.get();
                levels::clear_voice_session(state, gid, uid);
                let _ =
                    crate::db::sessions::revoke_user_guild_membership(&state.pool, uid, gid).await;
                let _ =
                    crate::db::graduations::remove_from_queue(&state.pool, gid, uid as i64).await;
                let _ = crate::db::tomato::clear_user_splatted(&state.pool, gid, uid).await;
                let _ = crate::db::goose::clear_user_activity(&state.pool, gid, uid).await;
                approval::cleanup_waiting_room_greeting(&ctx.http, state, gid, uid).await;
                moderation::spawn_native_ban_audit_log(
                    ctx.http.clone(),
                    ctx.cache.clone(),
                    state.clone(),
                    *guild_id,
                    banned_user.clone(),
                    true,
                );
            }
        }
        FullEvent::GuildBanRemoval {
            guild_id,
            unbanned_user,
            ..
        } => {
            if state.is_guild_allowed(guild_id.get()) {
                moderation::spawn_native_ban_audit_log(
                    ctx.http.clone(),
                    ctx.cache.clone(),
                    state.clone(),
                    *guild_id,
                    unbanned_user.clone(),
                    false,
                );
            }
        }
        FullEvent::GuildMemberUpdate {
            old_if_available,
            new: Some(after),
            ..
        } => {
            let gid = after.guild_id.get();
            if !state.is_guild_allowed(gid) {
                return Ok(());
            }
            let gcfg = state.guild_config(gid).await;
            let updated_caps = ctx.cache.guild(after.guild_id).map(|guild| {
                crate::api::auth::capabilities_from_member_with_guild_config(
                    &guild,
                    after,
                    &state.config,
                    &gcfg,
                )
            });
            if let Some(caps) = updated_caps {
                let uid = after.user.id.get();
                if !caps.has_any_staff_access() {
                    let _ =
                        crate::db::sessions::revoke_user_guild_staff_access(&state.pool, uid, gid)
                            .await;
                } else {
                    let _ = crate::db::sessions::upsert_user_guild_access(
                        &state.pool,
                        uid,
                        gid,
                        caps.is_admin,
                        caps.is_moderator,
                        caps.is_welcome_wagon,
                        true,
                    )
                    .await;
                }
            }
            approval::on_member_update(ctx, old_if_available.as_ref(), after, state).await;
            if old_if_available.as_ref().is_some_and(|b| b.pending()) && !after.pending() {
                donations::resync_supporter_role_on_join(ctx, after, state).await;
                goose::on_member_join(ctx, after, state).await;
            }
        }
        FullEvent::InteractionCreate { interaction, .. } => {
            let interaction_guild_id = match interaction {
                Interaction::Component(c) => c.guild_id.map(|g| g.get()),
                Interaction::Modal(m) => m.guild_id.map(|g| g.get()),
                Interaction::Command(c) => c.guild_id.map(|g| g.get()),
                Interaction::Autocomplete(c) => c.guild_id.map(|g| g.get()),
                _ => None,
            };
            if let Some(gid) = interaction_guild_id
                && !state.is_guild_allowed(gid)
            {
                return Ok(());
            }
            if qa::handle_qa_interaction(ctx, interaction, state).await {
                // Handled by persistent Q&A component/modal dispatcher.
            } else if suggestions::handle_suggestion_interaction(ctx, interaction, state).await {
                // Handled by persistent Suggestion Box component/modal dispatcher.
            } else if ask_mod::handle_ask_mod_interaction(ctx, interaction, state).await {
                // Handled by persistent Ask a Mod component/modal dispatcher.
            } else if goose::handle_goose_interaction(ctx, interaction, state).await {
                // Handled by persistent Goose Chaos Event component dispatcher.
            } else if let Interaction::Component(component) = interaction
                && component
                    .data
                    .custom_id
                    .starts_with(moderation::BTN_RESOLVE_FLAG_PREFIX)
            {
                moderation::handle_resolve_flag_button(ctx, component, state).await;
            } else if let Interaction::Component(component) = interaction
                && component
                    .data
                    .custom_id
                    .starts_with(moderation::BTN_UNLOCK_CHANNEL_PREFIX)
            {
                moderation::handle_unlock_channel_button(ctx, component, state).await;
            } else if let Interaction::Modal(modal) = interaction
                && modal
                    .data
                    .custom_id
                    .starts_with(moderation::MODAL_RESOLVE_FLAG_PREFIX)
            {
                moderation::handle_resolve_flag_modal(ctx, modal, state).await;
            } else {
                welcome_wagon::handle_suggest_quick_grad_interaction(ctx, interaction, state).await;
                approval::on_interaction_create(ctx, interaction, state).await;
            }
        }
        FullEvent::Message { new_message, .. } => {
            if let Some(gid) = new_message.guild_id
                && !state.is_guild_allowed(gid.get())
            {
                return Ok(());
            }
            if is_ask_mod_private_thread(ctx, state, new_message, false).await {
                ask_mod::on_thread_message(ctx, new_message, state).await;
                return Ok(());
            }
            if automod::on_message(ctx, new_message, state).await {
                return Ok(());
            }
            busy::record_human_message(state, new_message);
            welcome_wagon::on_message(new_message, state).await;
            levels::on_message(ctx, new_message, state).await;
            tomato_game::on_message(ctx, new_message, state).await;
            goose::on_message(ctx, new_message, state).await;
            qa::on_forum_message(ctx, new_message, state).await;
            ask_mod::on_thread_message(ctx, new_message, state).await;
        }
        FullEvent::MessageUpdate { event, .. } => {
            if let Some(gid) = event.message.guild_id
                && !state.is_guild_allowed(gid.get())
            {
                return Ok(());
            }
            if is_ask_mod_private_thread(ctx, state, &event.message, true).await {
                ask_mod::on_thread_message_update(ctx, &event.message, state).await;
                return Ok(());
            }
            if automod::on_message_update(ctx, &event.message, state).await {
                return Ok(());
            }
            qa::on_forum_message_update(ctx, &event.message, state).await;
            ask_mod::on_thread_message_update(ctx, &event.message, state).await;
        }
        FullEvent::MessageDelete {
            channel_id,
            deleted_message_id,
            guild_id,
            ..
        } => {
            if let Some(gid) = guild_id
                && !state.is_guild_allowed(gid.get())
            {
                return Ok(());
            }
            qa::on_forum_messages_deleted(
                ctx,
                *guild_id,
                *channel_id,
                &[*deleted_message_id],
                state,
            )
            .await;
            ask_mod::on_thread_messages_deleted(
                ctx,
                *guild_id,
                *channel_id,
                &[*deleted_message_id],
                state,
            )
            .await;
        }
        FullEvent::MessageDeleteBulk {
            channel_id,
            multiple_deleted_messages_ids,
            guild_id,
            ..
        } => {
            if let Some(gid) = guild_id
                && !state.is_guild_allowed(gid.get())
            {
                return Ok(());
            }
            qa::on_forum_messages_deleted(
                ctx,
                *guild_id,
                *channel_id,
                multiple_deleted_messages_ids,
                state,
            )
            .await;
            ask_mod::on_thread_messages_deleted(
                ctx,
                *guild_id,
                *channel_id,
                multiple_deleted_messages_ids,
                state,
            )
            .await;
        }
        FullEvent::ReactionAdd { add_reaction, .. } => {
            if let Some(gid) = add_reaction.guild_id
                && !state.is_guild_allowed(gid.get())
            {
                return Ok(());
            }
            levels::on_reaction_add(ctx, add_reaction, state).await;
        }
        FullEvent::VoiceStateUpdate { old, new, .. } => {
            if let Some(gid) = new.guild_id
                && !state.is_guild_allowed(gid.get())
            {
                return Ok(());
            }
            levels::on_voice_state_update(ctx, old.as_ref(), new, state).await;
        }
        _ => {}
    }

    Ok(())
}

/// Returns `true` when `msg` was posted inside a tracked `/ask-a-mod` private thread,
/// skipping DMs and regular top-level guild channels via cache with zero DB queries.
async fn is_ask_mod_private_thread(
    ctx: &serenity::Context,
    state: &AppState,
    msg: &serenity::Message,
    is_edit: bool,
) -> bool {
    if !is_edit && msg.guild_id.is_none() {
        return false;
    }
    let Some(gid) = msg.guild_id.map(|g| g.get()) else {
        return false;
    };
    if !state.is_guild_allowed(gid) {
        return false;
    }
    if let Some(guild) = ctx.cache.guild(serenity::GuildId::new(gid))
        && guild
            .viewable_channels
            .contains_key(&serenity::ChannelId::new(msg.channel_id.get()))
    {
        return false;
    }
    matches!(
        crate::db::ask_mod::get_inquiry_by_thread(&state.pool, gid, msg.channel_id.get()).await,
        Ok(Some(_))
    )
}

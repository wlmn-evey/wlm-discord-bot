pub mod action;
pub mod announcements;
pub mod approval;
pub mod ask_mod;
pub mod automod;
pub mod busy;
pub mod command_diff;
pub mod context_menus;
pub mod core;
pub mod donations;
mod errors;
pub mod flag;
pub mod flag_abuse;
pub mod forms;
pub mod goose;
pub mod help;
pub mod levels;
pub mod lookup;
pub mod moderation;
pub mod privacy;
pub mod qa;
pub mod rehearsal;
mod retry;
pub mod sam;
pub mod setup_cmd;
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

/// Build a Discord slash-command [`AuditEntry`] pre-populated with the invoking user and `AuditSource::Discord`.
pub fn audit_entry(
    ctx: BotContext<'_>,
    guild_id: u64,
    category: crate::db::admin_audit::AuditCategory,
    action: impl Into<String>,
    summary: impl Into<String>,
) -> crate::db::admin_audit::AuditEntry {
    audit_entry_for_user(ctx.author(), guild_id, category, action, summary)
}

/// Build a Discord interaction [`AuditEntry`] for a given [`serenity::User`].
pub fn audit_entry_for_user(
    user: &serenity::User,
    guild_id: u64,
    category: crate::db::admin_audit::AuditCategory,
    action: impl Into<String>,
    summary: impl Into<String>,
) -> crate::db::admin_audit::AuditEntry {
    let actor_name = user
        .global_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&user.name)
        .to_string();
    crate::db::admin_audit::AuditEntry::new(guild_id, category, action, summary)
        .actor(Some(user.id.get()), actor_name)
        .source(crate::db::admin_audit::AuditSource::Discord)
}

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
            let _ = tokio::time::timeout(
                Duration::from_secs(5),
                levels::voice::flush_all_sessions_on_shutdown(&state),
            )
            .await;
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
        setup_cmd::setup(),
        status::status(),
        core::sync(),
        core::shutdown(),
        // Approval & Pronouns & Profiles & Onboarding
        approval::pronouns(),
        approval::roles(),
        approval::setup_roles_panel(),
        approval::census_cmd(),
        approval::setup_census_panel(),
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
        flag_abuse::flag_restrict(),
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

/// Fast cache-backed check verifying that `channel_id` belongs to `guild_id`
/// (either as a viewable guild channel or an active thread in that guild).
/// Fails closed (`false`) if the guild is not cached or the channel does not belong to it.
pub(crate) fn channel_belongs_to_guild(
    cache: &serenity::Cache,
    guild_id: u64,
    channel_id: u64,
) -> bool {
    let cid = serenity::ChannelId::new(channel_id);
    cache.guild(GuildId::new(guild_id)).is_some_and(|g| {
        g.viewable_channels.contains_key(&cid) || g.threads.iter().any(|t| t.id.get() == channel_id)
    })
}

/// Build a clickable URL to a guild's Staff Dashboard page (e.g. `/g/{gid}/configuration`),
/// reusing the `dashboard_origin` parser pattern from `announcements/profile_cmd.rs`.
pub(crate) fn dashboard_guild_url(
    state: &AppState,
    guild_id: u64,
    subpath: &str,
) -> Option<String> {
    let base = state
        .config
        .dashboard_origin
        .split(',')
        .next()
        .map(str::trim)
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))?;
    let mut parsed = url::Url::parse(base).ok()?;
    let clean_sub = subpath.trim_start_matches('/');
    if clean_sub.is_empty() {
        parsed.set_path(&format!("/g/{guild_id}/configuration"));
    } else {
        parsed.set_path(&format!("/g/{guild_id}/{clean_sub}"));
    }
    parsed.set_query(None);
    parsed.set_fragment(None);
    Some(parsed.to_string())
}

/// Resolve a live Discord role's name from the guild cache, falling back to `fallback` when the
/// role ID is unset or not yet cached. Useful for DMs and plain-text messages where `<@&id>` pills
/// do not render.
pub(crate) fn role_display_name(
    cache: &serenity::Cache,
    guild_id: GuildId,
    role_id: Option<u64>,
    fallback: &str,
) -> String {
    role_id
        .and_then(|rid| {
            cache.guild(guild_id).and_then(|g| {
                g.roles
                    .get(&serenity::RoleId::new(rid))
                    .map(|r| r.name.to_string())
            })
        })
        .unwrap_or_else(|| fallback.to_string())
}

/// Render a Discord role mention (`<@&id>`) when configured, or `**fallback**` when unset.
pub(crate) fn role_mention_or_label(role_id: Option<u64>, fallback: &str) -> String {
    role_id
        .map(|rid| format!("<@&{rid}>"))
        .unwrap_or_else(|| format!("**{fallback}**"))
}

/// Returns `true` when Ask a Mod is BOTH enabled AND has a host channel configured for `guild_id`.
pub(crate) async fn is_ask_mod_ready(pool: &sqlx::PgPool, guild_id: u64) -> bool {
    crate::db::ask_mod::settings::get_settings(pool, guild_id)
        .await
        .map(|s| s.enabled && s.parent_channel_id.is_some())
        .unwrap_or(false)
}

/// Safely resolve a destination Text or Announcement channel for `/setup-*-panel` commands.
/// Rejects threads with a friendly message instead of panicking on `GenericChannelId::expect_channel()`,
/// rejects Forum/Voice/Category channels, and checks bot View/Send/Embed permissions when cached.
pub(crate) fn resolve_panel_target_channel(
    cache: &serenity::Cache,
    bot_id: UserId,
    guild_id: GuildId,
    explicit_channel: Option<&serenity::GuildChannel>,
    default_channel_id: Option<u64>,
    invoked_channel_id: serenity::GenericChannelId,
) -> Result<(serenity::ChannelId, bool), String> {
    let (target_cid, fell_back) = if let Some(ch) = explicit_channel {
        if !matches!(
            ch.base.kind,
            serenity::ChannelType::Text | serenity::ChannelType::News
        ) {
            return Err(
                "Please pick a regular text or announcement channel (threads and forums cannot host permanent setup panels)."
                    .to_string(),
            );
        }
        (ch.id, false)
    } else if let Some(default_raw) = default_channel_id {
        (serenity::ChannelId::new(default_raw), false)
    } else {
        let raw_id = invoked_channel_id.get();
        let invoked_is_thread = cache
            .guild(guild_id)
            .is_some_and(|g| g.threads.iter().any(|t| t.id.get() == raw_id));
        if invoked_is_thread {
            return Err(
                "You ran this command inside a thread. Please run it inside a regular text or announcement channel, or specify the `channel:` option."
                    .to_string(),
            );
        }
        let cid = serenity::ChannelId::new(raw_id);
        if let Some(g) = cache.guild(guild_id) {
            match g.viewable_channels.get(&cid) {
                Some(ch)
                    if matches!(
                        ch.base.kind,
                        serenity::ChannelType::Text | serenity::ChannelType::News
                    ) => {}
                Some(_) => {
                    return Err(
                        "Permanent setup panels can only be posted in a regular text or announcement channel (not forums, voice, or threads)."
                            .to_string(),
                    );
                }
                None => {
                    return Err(
                        "This channel looks like a thread or isn't a regular text channel I can view. Run this in a text/announcement channel or pass `channel:`."
                            .to_string(),
                    );
                }
            }
        }
        (cid, true)
    };

    if let Some(g) = cache.guild(guild_id) {
        let Some(ch) = g.viewable_channels.get(&target_cid) else {
            return Err(format!(
                "I can't see <#{}> (it may be deleted, hidden, or in a different server). Check my **View Channel** permission.",
                target_cid.get()
            ));
        };
        if !matches!(
            ch.base.kind,
            serenity::ChannelType::Text | serenity::ChannelType::News
        ) {
            return Err(format!(
                "<#{}> is not a text or announcement channel. Pick a regular text channel for this panel.",
                target_cid.get()
            ));
        }
        if let Some(bot_member) = g.members.get(&bot_id) {
            let perms = g.user_permissions_in(ch, bot_member);
            let mut missing = Vec::new();
            if !perms.contains(serenity::Permissions::VIEW_CHANNEL) {
                missing.push("View Channel");
            }
            if !perms.contains(serenity::Permissions::SEND_MESSAGES) {
                missing.push("Send Messages");
            }
            if !perms.contains(serenity::Permissions::EMBED_LINKS) {
                missing.push("Embed Links");
            }
            if !missing.is_empty() {
                return Err(format!(
                    "I'm missing **{}** permission(s) in <#{}>. Grant those permissions and try again.",
                    missing.join(", "),
                    target_cid.get()
                ));
            }
        }
    }

    Ok((target_cid, fell_back))
}

/// Defense-in-depth check verifying that `channel_id` belongs to `guild_id`.
/// Uses the Discord cache first (also immediately rejecting channels known to belong to another
/// cached guild), then falls back to fetching the channel metadata from Discord REST (for archived
/// threads or uncached channels). Fails closed (`false`) on error or DM/other channel types.
pub(crate) async fn verify_channel_belongs_to_guild(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    guild_id: u64,
    channel_id: u64,
) -> bool {
    if let Some(c) = cache {
        if channel_belongs_to_guild(c, guild_id, channel_id) {
            return true;
        }
        let cid = serenity::ChannelId::new(channel_id);
        for other_gid in c.guilds() {
            if other_gid.get() != guild_id
                && c.guild(other_gid).is_some_and(|g| {
                    g.viewable_channels.contains_key(&cid)
                        || g.threads.iter().any(|t| t.id.get() == channel_id)
                })
            {
                return false;
            }
        }
    }
    match serenity::ChannelId::new(channel_id)
        .widen()
        .to_channel(http, None)
        .await
    {
        Ok(serenity::Channel::GuildViewable(ch)) => ch.base.guild_id.get() == guild_id,
        Ok(serenity::Channel::GuildThread(th)) => th.base.guild_id.get() == guild_id,
        Ok(_) | Err(_) => false,
    }
}

/// Persisted job key tracking whether legacy guild-scoped slash commands have already been
/// cleared for a guild (`PERF-10`) so restarts do not re-issue redundant `set_commands(&[])`
/// REST calls against every guild.
pub const JOB_LEGACY_GUILD_COMMANDS_CLEARED: &str = "legacy_guild_commands_cleared";
const GUILD_STARTUP_PACING_DELAY: Duration = Duration::from_millis(250);
const GUILD_RESUME_PACING_DELAY: Duration = Duration::from_millis(150);

async fn register_commands_with_retry(
    http: Arc<serenity::Http>,
    state: AppState,
    connected_gids: Vec<u64>,
    commands_registered: Arc<AtomicBool>,
) {
    let commands = all_commands();
    let count = commands.len();
    let mut backoff_secs = 10u64;

    for attempt in 1..=5u8 {
        match poise::builtins::register_globally(&http, &commands).await {
            Ok(()) => {
                info!(commands = count, "Registered global slash commands");
                // Clear legacy guild-scoped commands once per guild (tracked in
                // `scheduled_job_runs`) so servers do not retain duplicate slash commands
                // alongside globals without hammering Discord REST on every restart (`PERF-10`).
                let mut clear_gids_set: HashSet<u64> = connected_gids.iter().copied().collect();
                for gid in state.active_guild_ids().await {
                    clear_gids_set.insert(gid);
                }
                if let Some(gid) = state.config.guild_id {
                    clear_gids_set.insert(gid);
                }
                let mut clear_gids: Vec<u64> = clear_gids_set.into_iter().collect();
                clear_gids.sort_unstable();

                let mut cleared_requests = 0usize;
                for gid in clear_gids {
                    if state.shutdown.is_cancelled() {
                        return;
                    }
                    if matches!(
                        crate::db::jobs::get_last_run(
                            &state.pool,
                            gid,
                            JOB_LEGACY_GUILD_COMMANDS_CLEARED,
                        )
                        .await,
                        Ok(Some(_))
                    ) {
                        continue;
                    }
                    if cleared_requests > 0 {
                        tokio::select! {
                            biased;
                            _ = state.shutdown.cancelled() => return,
                            _ = tokio::time::sleep(GUILD_STARTUP_PACING_DELAY) => {}
                        }
                    }
                    cleared_requests += 1;
                    match GuildId::new(gid).set_commands(&http, &[]).await {
                        Ok(_) => {
                            if let Err(err) = crate::db::jobs::record_run(
                                &state.pool,
                                gid,
                                JOB_LEGACY_GUILD_COMMANDS_CLEARED,
                            )
                            .await
                            {
                                warn!(
                                    guild_id = gid,
                                    error = %err,
                                    "Cleared legacy guild slash commands but failed to persist completion marker"
                                );
                            }
                        }
                        Err(err) => {
                            warn!(
                                guild_id = gid,
                                error = %err,
                                "Failed to clear guild-scoped slash commands (duplicate commands may appear until /sync runs)"
                            );
                        }
                    }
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
                    _ = state.shutdown.cancelled() => {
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

/// Coordinate graceful runtime shutdown: cancel `state.shutdown`, flush any remaining in-flight
/// `voice_xp_sessions` & `PENDING_DEPARTED_VOICE_SETTLEMENTS`, close `state.tasks`, and drain all
/// tracked background workers up to `drain_timeout`. Returns `true` if all tasks finished cleanly.
pub async fn shutdown_runtime_gracefully(state: &AppState, drain_timeout: Duration) -> bool {
    state.shutdown.cancel();
    match tokio::time::timeout(
        Duration::from_secs(5),
        levels::voice::flush_all_sessions_on_shutdown(state),
    )
    .await
    {
        Ok(flushed) if flushed > 0 => {
            info!(
                flushed,
                "Flushed in-flight voice XP sessions during graceful shutdown"
            );
        }
        Ok(_) => {}
        Err(_) => {
            warn!("Timed out flushing voice XP sessions during graceful shutdown");
        }
    }
    state.tasks.close();
    match tokio::time::timeout(drain_timeout, state.tasks.wait()).await {
        Ok(()) => true,
        Err(_) => {
            warn!(
                remaining_tasks = state.tasks.len(),
                timeout_secs = drain_timeout.as_secs(),
                "Timed out waiting for tracked background tasks to drain on shutdown"
            );
            false
        }
    }
}

/// Purge all guild-keyed and channel-keyed in-memory runtime caches, locks, sessions, cooldowns,
/// and module-level static maps when the bot leaves a guild (`GuildDelete`) or deactivates one.
pub fn cleanup_departed_guild_state(state: &AppState, guild_id: u64, channel_ids: &[u64]) {
    state.cleanup_guild_runtime_state(guild_id);
    if !channel_ids.is_empty() {
        state.cleanup_guild_channel_runtime_state(channel_ids);
    }
    automod::cleanup_guild_state(guild_id);
    flag::cleanup_guild_state(guild_id);
    flag_abuse::cleanup_guild_state(guild_id);
    levels::cleanup_guild_state(guild_id, channel_ids);
    qa::forum::cleanup_guild_state(guild_id, channel_ids);
    rehearsal::cleanup_guild_state(guild_id);
    suggestions::cleanup_guild_state(guild_id);
}

/// Pure guard deciding whether `FullEvent::GuildMemberUpdate` must hit PostgreSQL to synchronize
/// dashboard staff sessions: skips DB writes when a cached pre-update snapshot shows identical
/// staff capabilities (nickname changes, boosts, timeouts, or cosmetic/non-staff role changes).
pub fn should_sync_member_staff_session(
    old_caps: Option<crate::api::auth::StaffCapabilities>,
    new_caps: crate::api::auth::StaffCapabilities,
) -> bool {
    old_caps.is_none_or(|prev| prev != new_caps)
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

            let connected_gids: Vec<u64> = data_about_bot
                .guilds
                .iter()
                .map(|g| g.id.get())
                .filter(|&gid| state.is_guild_allowed(gid))
                .collect();
            match crate::db::guilds::reconcile_active_guilds(&state.pool, &connected_gids).await {
                Ok(deactivated) => {
                    for gid in deactivated {
                        info!(
                            guild_id = gid,
                            "Guild absent from Ready payload; marked inactive and cleared runtime state"
                        );
                        cleanup_departed_guild_state(state, gid, &[]);
                    }
                }
                Err(err) => {
                    warn!(
                        error = %err,
                        "Failed to reconcile active guilds on Ready"
                    );
                }
            }

            if spawn_background.swap(false, Ordering::SeqCst) {
                approval::spawn_onboarding_reconcile_task(state.clone());
                approval::spawn_enforce_pronouns_task(state.clone());
                welcome_wagon::spawn_suggest_graduates_task(state.clone());
                welcome_wagon::spawn_graduation_queue_task(state.clone());
                welcome_wagon::spawn_checkin_dm_task(state.clone());
                welcome_wagon::spawn_falling_off_task(state.clone());
                sam::spawn_daily_appraisal_task(state.clone());
                moderation::spawn_auto_unlock_task(state.clone());
                tomato_game::spawn_splatted_cleanup_task(state.clone());
                qa::spawn_qa_xp_award_task(state.clone());
                qa::spawn_qa_stale_escalation_task(state.clone());
                qa::spawn_qa_counter_reconciliation_task(state.clone());
                qa::spawn_qa_forum_reply_reconcile_task(state.clone());
                approval::census::spawn_census_role_worker(state.clone());
                crate::api::routes::spawn_onboarding_backfill_worker(state.clone());
                privacy::spawn_discord_cleanup_worker(state.clone());
                moderation::spawn_temp_ban_expiry_task(state.clone());
                flag_abuse::spawn_flag_restriction_expiry_task(state.clone());
                moderation::spawn_appeal_timeout_task(state.clone());
                automod::spawn_raid_mode_expiry_task(state.clone());
                goose::spawn_goose_rampage_task(state.clone());
                goose::spawn_goose_arsenal_cleanup_task(state.clone());
                donations::spawn_donation_reconciliation_task(state.clone());
                announcements::spawn_scheduled_messages_task(state.clone());
                announcements::spawn_birthday_announcements_task(state.clone());
                levels::spawn_voice_xp_tick_task(state.clone());
                ask_mod::spawn_ask_mod_sla_task(state.clone());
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
                let st = state.clone();
                let flag = Arc::clone(commands_registered);
                state.spawn_tracked(async move {
                    register_commands_with_retry(http, st, connected_gids, flag).await;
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
            state.set_whole_member_list(gid, false);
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
            let bot_uid = ctx.cache.current_user().id;
            if let Some(bm) = guild.members.get(&bot_uid) {
                let live_nick = bm.nick.as_deref().map(str::trim).filter(|s| !s.is_empty());
                let saved_nick = crate::db::settings::get_guild_settings(&state.pool, gid)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|s| s.bot_nickname);
                if saved_nick.as_deref() != live_nick
                    && let Err(err) =
                        crate::db::settings::set_bot_nickname(&state.pool, gid, live_nick).await
                {
                    warn!(guild_id = gid, error = %err, "Failed to sync bot nickname on GuildCreate");
                }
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
        FullEvent::GuildDelete {
            incomplete, full, ..
        } => {
            if !incomplete.unavailable {
                let gid = incomplete.id.get();
                info!(guild_id = gid, "Bot removed from guild; marking inactive");
                let _ = crate::db::guilds::mark_guild_inactive(&state.pool, gid).await;
                let channel_ids: Vec<u64> = full
                    .as_ref()
                    .map(|g| {
                        g.viewable_channels
                            .iter()
                            .map(|c| c.id.get())
                            .chain(g.threads.iter().map(|t| t.id.get()))
                            .collect()
                    })
                    .unwrap_or_default();
                cleanup_departed_guild_state(state, gid, &channel_ids);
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
                state.set_whole_member_list(gid, true);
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
            for (idx, gid) in state.active_guild_ids().await.into_iter().enumerate() {
                if idx > 0 {
                    tokio::select! {
                        biased;
                        _ = state.shutdown.cancelled() => return Ok(()),
                        _ = tokio::time::sleep(GUILD_RESUME_PACING_DELAY) => {}
                    }
                }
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
                if let Err(err) =
                    crate::db::onboarding::census::forget_removed_roles(&state.pool, gid, uid, None)
                        .await
                {
                    warn!(guild_id = gid, error = %err, "Failed to clear departed member's census role ownership");
                }
                levels::clear_voice_session(state, gid, uid).await;
                let gcfg = state.guild_config(gid).await;
                if let Err(err) = crate::db::sessions::revoke_guild_user_sessions(
                    &state.pool,
                    gid,
                    gcfg.is_primary,
                    uid,
                )
                .await
                {
                    warn!(
                        guild_id = gid,
                        user_id = uid,
                        error = %err,
                        "Failed to revoke guild sessions on member removal"
                    );
                }
                let _ =
                    crate::db::graduations::remove_from_queue(&state.pool, gid, uid as i64).await;
                let _ = crate::db::onboarding::welcome_queue::mark_welcome_departed(
                    &state.pool,
                    gid,
                    uid,
                )
                .await;
                let _ = crate::db::onboarding::checkins::cancel_pending_checkins_for_user(
                    &state.pool,
                    gid,
                    uid,
                    "cancelled",
                )
                .await;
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
                levels::clear_voice_session(state, gid, uid).await;
                let gcfg = state.guild_config(gid).await;
                if let Err(err) = crate::db::sessions::revoke_guild_user_sessions(
                    &state.pool,
                    gid,
                    gcfg.is_primary,
                    uid,
                )
                .await
                {
                    warn!(
                        guild_id = gid,
                        user_id = uid,
                        error = %err,
                        "Failed to revoke guild sessions on guild ban"
                    );
                }
                let _ =
                    crate::db::graduations::remove_from_queue(&state.pool, gid, uid as i64).await;
                let _ = crate::db::onboarding::welcome_queue::mark_welcome_departed(
                    &state.pool,
                    gid,
                    uid,
                )
                .await;
                let _ = crate::db::onboarding::checkins::cancel_pending_checkins_for_user(
                    &state.pool,
                    gid,
                    uid,
                    "cancelled",
                )
                .await;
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
            if after.user.id == ctx.cache.current_user().id {
                state.clear_recent_bot_nickname(gid);
                let live_nick = after
                    .nick
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if gcfg.bot_nickname.as_deref() != live_nick {
                    if let Err(err) =
                        crate::db::settings::set_bot_nickname(&state.pool, gid, live_nick).await
                    {
                        warn!(guild_id = gid, error = %err, "Failed to sync bot nickname on GuildMemberUpdate");
                    } else {
                        state.invalidate_guild_config(gid);
                    }
                }
            }
            let sync_caps = ctx.cache.guild(after.guild_id).and_then(|guild| {
                let new_caps = crate::api::auth::capabilities_from_member_with_guild_config(
                    &guild,
                    after,
                    &state.config,
                    &gcfg,
                );
                let old_caps = old_if_available.as_ref().map(|before| {
                    crate::api::auth::capabilities_from_member_with_guild_config(
                        &guild,
                        before,
                        &state.config,
                        &gcfg,
                    )
                });
                should_sync_member_staff_session(old_caps, new_caps).then_some(new_caps)
            });
            if let Some(caps) = sync_caps {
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
            if let Some(before) = old_if_available.as_ref() {
                let removed: Vec<i64> = before
                    .roles
                    .iter()
                    .filter(|r| !after.roles.contains(r))
                    .map(|r| r.get() as i64)
                    .collect();
                if !removed.is_empty()
                    && let Err(err) = crate::db::onboarding::census::forget_removed_roles(
                        &state.pool,
                        gid,
                        after.user.id.get(),
                        Some(&removed),
                    )
                    .await
                {
                    warn!(guild_id = gid, error = %err, "Failed to release removed census role ownership");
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
            if forms::handle_form_interaction(ctx, interaction, state).await {
                // Handled by the dispatcher for forms opened from a command or a list.
            } else if qa::handle_qa_interaction(ctx, interaction, state).await {
                // Handled by persistent Q&A component/modal dispatcher.
            } else if suggestions::handle_suggestion_interaction(ctx, interaction, state).await {
                // Handled by persistent Suggestion Box component/modal dispatcher.
            } else if ask_mod::handle_ask_mod_interaction(ctx, interaction, state).await {
                // Handled by persistent Ask a Mod component/modal dispatcher.
            } else if goose::handle_goose_interaction(ctx, interaction, state).await {
                // Handled by persistent Goose Chaos Event component dispatcher.
            } else if approval::handle_self_roles_interaction(ctx, interaction, state).await {
                // Handled by persistent Self-Assignable Roles (/roles) dispatcher.
            } else if approval::handle_census_interaction(ctx, interaction, state).await {
                // Handled by persistent Onboarding Census (/census & Welcome DM) dispatcher.
            } else if welcome_wagon::handle_checkin_interaction(ctx, interaction, state).await {
                // Handled by persistent Check-In DM button dispatcher.
            } else if flag_abuse::handle_flag_abuse_interaction(ctx, interaction, state).await {
                // Handled by persistent Safety Flag Abuse Controls button/modal dispatcher.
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
                moderation::handle_resolve_flag_modal(&ctx.http, &ctx.cache, state, modal).await;
            } else if welcome_wagon::handle_suggest_quick_grad_interaction(ctx, interaction, state)
                .await
            {
                // Handled by the daily graduation suggestions button/form dispatcher.
            } else if approval::on_interaction_create(ctx, interaction, state).await {
                // Handled by the persistent pronoun button/form dispatcher.
            } else if let Interaction::Modal(modal) = interaction {
                forms::answer_unrecognized_form(&ctx.http, state, modal).await;
            }
        }
        FullEvent::Message { new_message, .. } => {
            if let Some(gid) = new_message.guild_id
                && !state.is_guild_allowed(gid.get())
            {
                return Ok(());
            }
            if is_ask_mod_private_thread(ctx, state, new_message, false).await? {
                ask_mod::on_thread_message(ctx, new_message, state).await;
                return Ok(());
            }
            if automod::on_message(ctx, new_message, state).await {
                return Ok(());
            }
            if let Some(gid) = new_message.guild_id {
                let gcfg = state.guild_config(gid.get()).await;
                busy::record_human_message(state, new_message, &gcfg);
                welcome_wagon::on_message(new_message, state).await;
                levels::on_message_with_config(ctx, new_message, state, &gcfg, true).await;
                tomato_game::on_message_with_config(ctx, new_message, state, &gcfg, true).await;
                goose::on_message_with_config(ctx, new_message, state, &gcfg, true).await;
                qa::on_forum_message(ctx, new_message, state).await;
            }
        }
        FullEvent::MessageUpdate { event, .. } => {
            if let Some(gid) = event.message.guild_id
                && !state.is_guild_allowed(gid.get())
            {
                return Ok(());
            }
            if is_ask_mod_private_thread(ctx, state, &event.message, true).await? {
                ask_mod::on_thread_message_update(ctx, &event.message, state).await;
                return Ok(());
            }
            if automod::on_message_update(ctx, &event.message, state).await {
                return Ok(());
            }
            qa::on_forum_message_update(ctx, &event.message, state).await;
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
            let gid_opt = new
                .guild_id
                .or_else(|| old.as_ref().and_then(|o| o.guild_id));
            if let Some(gid) = gid_opt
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

/// Pure guild-resolution guard matching Automod's partial `MESSAGE_UPDATE` cache lookup so
/// edited messages in confidential `/ask-a-mod` private threads never slip past into Automod.
pub fn resolve_ask_mod_thread_guild_id_from_parts(
    msg_guild_id: Option<u64>,
    is_edit: bool,
    cached_thread_guild_id: Option<u64>,
    is_allowed: impl Fn(u64) -> bool,
) -> Option<u64> {
    match msg_guild_id {
        Some(gid) if is_allowed(gid) => Some(gid),
        Some(_) => None,
        None if !is_edit => None,
        None => cached_thread_guild_id.filter(|&gid| is_allowed(gid)),
    }
}

/// Returns `true` when `msg` was posted inside a tracked `/ask-a-mod` private thread,
/// skipping DMs and regular top-level guild channels via cache with zero DB queries.
async fn is_ask_mod_private_thread(
    ctx: &serenity::Context,
    state: &AppState,
    msg: &serenity::Message,
    is_edit: bool,
) -> Result<bool, crate::db::ask_mod::AskModError> {
    let cached_thread_guild_id = if is_edit && msg.guild_id.is_none() {
        ctx.cache.guilds().into_iter().find_map(|gid| {
            let raw = gid.get();
            (state.is_guild_allowed(raw)
                && ctx
                    .cache
                    .guild(gid)
                    .is_some_and(|g| g.threads.iter().any(|t| t.id.get() == msg.channel_id.get())))
            .then_some(raw)
        })
    } else {
        None
    };
    let Some(gid) = resolve_ask_mod_thread_guild_id_from_parts(
        msg.guild_id.map(|g| g.get()),
        is_edit,
        cached_thread_guild_id,
        |raw| state.is_guild_allowed(raw),
    ) else {
        return Ok(false);
    };
    if let Some(guild) = ctx.cache.guild(serenity::GuildId::new(gid))
        && guild
            .viewable_channels
            .contains_key(&serenity::ChannelId::new(msg.channel_id.get()))
    {
        return Ok(false);
    }
    // An unknown thread audience must never enter ordinary moderation or activity handlers.
    crate::db::ask_mod::is_inquiry_thread(&state.pool, gid, msg.channel_id.get()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_commands_stay_within_discord_hard_limits() {
        let commands = all_commands();
        let mut slash_count = 0usize;
        let mut user_ctx_count = 0usize;
        let mut msg_ctx_count = 0usize;

        for cmd in &commands {
            if cmd.slash_action.is_some() {
                slash_count += 1;
            }
            if let Some(action) = cmd.context_menu_action {
                match action {
                    poise::ContextMenuCommandAction::User(_) => user_ctx_count += 1,
                    poise::ContextMenuCommandAction::Message(_) => msg_ctx_count += 1,
                    _ => {}
                }
            }
        }

        assert!(
            slash_count <= 100,
            "Discord global slash command limit is 100 (got {slash_count})"
        );
        assert!(
            user_ctx_count <= 5,
            "Discord global user context menu limit is 5 (got {user_ctx_count})"
        );
        assert!(
            msg_ctx_count <= 5,
            "Discord global message context menu limit is 5 (got {msg_ctx_count})"
        );
    }
}

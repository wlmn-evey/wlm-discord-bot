pub mod commands;
pub mod effects;
pub mod workers;

use std::time::{Duration, Instant};

use chrono::Utc;
use poise::serenity_prelude as serenity;
use rand::Rng;
use serenity::{
    ChannelId, ChannelType, Color, CreateAllowedMentions, CreateInteractionResponse,
    CreateInteractionResponseMessage, EditInteractionResponse, GuildId, Interaction, Member,
    Message, MessageFlags, MessageType, PermissionOverwriteType, Permissions, RoleId,
};
use tracing::{info, warn};

use crate::bot::busy::react_emoji_silent;
use crate::bot::ui::{
    container, disable_button_in_v2_components, divider, send_text_followup, send_v2_followup, text,
};
use crate::db;
use crate::db::goose::{
    GooseError, GooseGazetteData, GooseRampageRow, GooseResult, GooseSpawnSource,
    format_duration_minutes, generate_goose_name, parse_utc_iso,
};
use crate::db::guilds::ResolvedGuildConfig;
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

pub use commands::goose;
pub use effects::{BTN_GOOSE_FEED_PREFIX, format_goose_reward_public_text};
pub use workers::{
    JOB_GOOSE_ARSENAL_CLEANUP, JOB_GOOSE_RAMPAGE, award_crew_ammo_drops,
    spawn_goose_arsenal_cleanup_task, spawn_goose_rampage_task, sweep_orphaned_goose_webhooks,
};

use effects::{
    announce_spawn_and_setup_thread, chaos_color, cleanup_and_delete_rampage_webhook, post_gazette,
    post_watch_thread_update, render_chaos_progress_line,
};

const ACTIVITY_DEDUP_WINDOW: Duration = Duration::from_secs(300);
const FOOTPRINT_CHANNEL_COOLDOWN: Duration = Duration::from_secs(60);
const FOOTPRINT_REACTION_CHANCE: f64 = 0.08;

/// Brief spawn banner returned to Tomato / Basil / Caprese callers when a spontaneous Goose appears.
#[derive(Debug, Clone)]
pub struct GooseSpawnBanner {
    pub rampage_id: i64,
    pub goose_name: String,
    pub channel_id: u64,
    pub watch_thread_id: Option<u64>,
}

impl GooseSpawnBanner {
    pub fn chat_shoutout(&self, current_channel_id: u64) -> String {
        let loc = if let Some(tid) = self.watch_thread_id {
            format!(" — follow the chaos in <#{tid}>!")
        } else if self.channel_id != current_channel_id {
            format!(" — spotted in <#{}>!", self.channel_id)
        } else {
            " — use `/goose feed` to escalate the chaos!".to_string()
        };
        format!(
            "🪿 **A wild goose named {} has appeared!**{loc}",
            self.goose_name
        )
    }
}

/// Verify that a fallback spontaneous spawn channel (when no explicit `settings.channel_id` is
/// configured) is a public text/news channel viewable by regular members (`@everyone`, or the
/// configured `Member` role on waiting-room servers) so server-wide Goose events never spawn
/// trapped inside private or staff-only channels.
async fn resolve_public_spawn_channel(
    state: &AppState,
    guild_id: u64,
    trigger_channel_id: u64,
) -> Option<u64> {
    let gcfg = state.guild_config(guild_id).await;
    if gcfg.approval_waiting_room_channel_id == Some(trigger_channel_id) {
        return None;
    }
    if db::ask_mod::get_inquiry_by_thread(&state.pool, guild_id, trigger_channel_id)
        .await
        .ok()
        .flatten()
        .is_some()
    {
        return None;
    }
    let handle = state.discord_handle().await?;
    let guild = handle.cache.guild(GuildId::new(guild_id))?;

    let target_channel = if let Some(ch) = guild
        .viewable_channels
        .get(&ChannelId::new(trigger_channel_id))
    {
        if !matches!(ch.base.kind, ChannelType::Text | ChannelType::News) {
            return None;
        }
        ch
    } else {
        let th = guild
            .threads
            .iter()
            .find(|t| t.id.get() == trigger_channel_id)?;
        if matches!(th.base.kind, ChannelType::PrivateThread) {
            return None;
        }
        let parent = guild.viewable_channels.get(&th.parent_id)?;
        if !matches!(parent.base.kind, ChannelType::Text | ChannelType::News) {
            return None;
        }
        parent
    };

    // Ensure the bot itself can post the Spawn Alert card in this fallback channel.
    let bot_id = handle.cache.current_user().id;
    if let Some(bot_member) = guild.members.get(&bot_id)
        && !guild
            .user_permissions_in(target_channel, bot_member)
            .contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES)
    {
        return None;
    }

    let everyone_role_id = RoleId::new(guild_id);
    let find_ow = |rid: RoleId| {
        target_channel
            .permission_overwrites
            .iter()
            .find(|ow| ow.kind == PermissionOverwriteType::Role(rid))
    };

    let everyone_base = guild
        .roles
        .get(&everyone_role_id)
        .map(|r| r.permissions)
        .unwrap_or_else(Permissions::empty);
    let mut everyone_effective = everyone_base;
    if let Some(ow) = find_ow(everyone_role_id) {
        everyone_effective.remove(ow.deny);
        everyone_effective.insert(ow.allow);
    }
    if everyone_effective.contains(Permissions::VIEW_CHANNEL) {
        return Some(target_channel.id.get());
    }

    // On waiting-room servers where regular channels are visible to the approved Member role
    // rather than @everyone, allow spawning if approved members can view the channel.
    if let Some(member_role_u64) = gcfg.approval_member_role_id {
        let member_role_id = RoleId::new(member_role_u64);
        let member_base = guild
            .roles
            .get(&member_role_id)
            .map(|r| r.permissions)
            .unwrap_or_else(Permissions::empty);
        let mut member_effective = everyone_base | member_base;
        if let Some(ow) = find_ow(everyone_role_id) {
            member_effective.remove(ow.deny);
            member_effective.insert(ow.allow);
        }
        if let Some(ow) = find_ow(member_role_id) {
            member_effective.remove(ow.deny);
            member_effective.insert(ow.allow);
        }
        if member_effective.contains(Permissions::VIEW_CHANNEL) {
            return Some(target_channel.id.get());
        }
    }

    None
}

/// Attempt a spontaneous Goose spawn after a successful `/tomato`, `/basil`, or `/caprese` play.
/// Fail-open: errors are logged and return `None` so the triggering game command never fails.
pub async fn maybe_trigger_natural_spawn(
    http: &serenity::Http,
    state: &AppState,
    guild_id: u64,
    trigger_channel_id: u64,
    harvester_id: u64,
    source: GooseSpawnSource,
) -> Option<GooseSpawnBanner> {
    if !state.is_guild_allowed(guild_id) {
        return None;
    }
    let settings = state.goose_settings_cached(guild_id).await.ok()?;
    if !settings.enabled || settings.spawn_chance <= 0.0 {
        return None;
    }

    // Fast pre-check so we skip RNG/DB writes while a goose is already active.
    if state
        .goose_active_rampage_cached(guild_id)
        .await
        .ok()?
        .is_some()
    {
        return None;
    }

    let (spawn_roll, interval_roll) = {
        let mut rng = rand::rng();
        (rng.random::<f64>(), rng.random::<f64>())
    };
    if spawn_roll >= settings.spawn_chance {
        return None;
    }

    let cache_opt = state.discord_handle().await.map(|h| h.cache);
    let configured_channel = match settings.channel_id.and_then(from_db_id).map(|n| n.get()) {
        Some(configured) => {
            if crate::bot::verify_channel_belongs_to_guild(
                http,
                cache_opt.as_deref(),
                guild_id,
                configured,
            )
            .await
            {
                Some(configured)
            } else {
                warn!(
                    guild_id,
                    channel_id = configured,
                    "Ignoring configured Goose channel outside guild during spontaneous spawn"
                );
                None
            }
        }
        None => None,
    };
    let target_channel_id = match configured_channel {
        Some(configured) => configured,
        None => resolve_public_spawn_channel(state, guild_id, trigger_channel_id).await?,
    };

    let lock = state.goose_lifecycle_lock_for(guild_id);
    let _guard = lock.lock().await;

    let goose_name = generate_goose_name();
    let rampage = match db::goose::create_rampage(
        &state.pool,
        guild_id,
        &goose_name,
        harvester_id,
        source,
        Some(target_channel_id),
        &settings,
        Utc::now(),
        interval_roll,
    )
    .await
    {
        Ok(r) => r,
        Err(GooseError::AlreadyActive(_)) => return None,
        Err(err) => {
            warn!(guild_id, error = %err, "Failed to create spontaneous Goose rampage");
            return None;
        }
    };
    state.invalidate_goose_active_rampage(guild_id);

    let (watch_thread_id, _) = announce_spawn_and_setup_thread(
        http,
        state,
        &rampage,
        ChannelId::new(target_channel_id),
        source,
        &settings,
    )
    .await;
    state.invalidate_goose_active_rampage(guild_id);

    info!(
        guild_id,
        rampage_id = rampage.id,
        goose_name = %rampage.goose_name,
        harvester_id,
        source = source.as_str(),
        "Spontaneous Goose rampage spawned"
    );

    Some(GooseSpawnBanner {
        rampage_id: rampage.id,
        goose_name: rampage.goose_name,
        channel_id: target_channel_id,
        watch_thread_id,
    })
}

/// Staff/Dashboard force-spawn bypassing random spawn chance.
pub async fn force_spawn_rampage(
    state: &AppState,
    guild_id: u64,
    admin_id: u64,
    channel_override: Option<u64>,
) -> GooseResult<GooseRampageRow> {
    let lock = state.goose_lifecycle_lock_for(guild_id);
    let _guard = lock.lock().await;
    let settings = db::goose::get_settings(&state.pool, guild_id).await?;
    if !settings.enabled {
        return Err(GooseError::Disabled(
            "Goose Chaos Events are currently paused. Enable them in Settings before force-spawning."
                .to_string(),
        ));
    }
    let target_channel_id =
        channel_override.or_else(|| settings.channel_id.and_then(from_db_id).map(|n| n.get()));

    let handle = state.discord_handle().await;
    if let (Some(cid), Some(h)) = (target_channel_id, handle.as_ref())
        && !crate::bot::verify_channel_belongs_to_guild(&h.http, Some(&h.cache), guild_id, cid)
            .await
    {
        warn!(
            guild_id,
            channel_id = cid,
            "Refusing to force-spawn Goose into channel outside guild"
        );
        return Err(GooseError::Validation(
            "Configured Goose channel does not belong to this server.".to_string(),
        ));
    }

    let goose_name = generate_goose_name();
    let interval_roll: f64 = {
        let mut rng = rand::rng();
        rng.random::<f64>()
    };

    let rampage = db::goose::create_rampage(
        &state.pool,
        guild_id,
        &goose_name,
        admin_id,
        GooseSpawnSource::AdminForce,
        target_channel_id,
        &settings,
        Utc::now(),
        interval_roll,
    )
    .await?;
    state.invalidate_goose_active_rampage(guild_id);

    if let (Some(cid), Some(handle)) = (target_channel_id, handle) {
        announce_spawn_and_setup_thread(
            &handle.http,
            state,
            &rampage,
            ChannelId::new(cid),
            GooseSpawnSource::AdminForce,
            &settings,
        )
        .await;
        state.invalidate_goose_active_rampage(guild_id);
    }

    // Re-read so returned row reflects attached watch_thread_id & channel_id.
    let fresh = db::goose::get_rampage(&state.pool, guild_id, rampage.id)
        .await?
        .unwrap_or(rampage);
    Ok(fresh)
}

/// Staff/Dashboard force-end: finalizes active rampage, awards Goose Crew ammo drops, optionally
/// posts The Goose Gazette, and deletes any temporary webhook.
pub async fn force_end_rampage(
    state: &AppState,
    guild_id: u64,
    should_post_gazette: bool,
) -> GooseResult<GooseGazetteData> {
    let lock = state.goose_lifecycle_lock_for(guild_id);
    let _guard = lock.lock().await;
    let settings = db::goose::get_settings(&state.pool, guild_id).await?;
    let now = Utc::now();

    let (gazette, webhook) =
        db::goose::finalize_rampage(&state.pool, guild_id, "force_ended", now).await?;
    state.invalidate_goose_active_rampage(guild_id);

    award_crew_ammo_drops(
        state,
        guild_id,
        &gazette.goose_crew_member_ids,
        gazette.rampage.id,
        settings.ammo_expiry_hours,
        now,
    )
    .await;

    if let Some(handle) = state.discord_handle().await {
        if should_post_gazette {
            let configured_ch = settings.channel_id.and_then(from_db_id).map(|n| n.get());
            post_gazette(
                &handle.http,
                state,
                &gazette,
                configured_ch,
                settings.ammo_expiry_hours,
            )
            .await;
        }
        cleanup_and_delete_rampage_webhook(&handle.http, &state.pool, webhook).await;
    }

    Ok(gazette)
}

/// Persistent button handler for the `🍅 Feed the Goose!` button on Spawn Alert, Watch Thread, & Status cards.
pub async fn handle_goose_interaction(
    ctx: &serenity::Context,
    interaction: &Interaction,
    state: &AppState,
) -> bool {
    let Interaction::Component(comp) = interaction else {
        return false;
    };
    let custom_id = comp.data.custom_id.as_str();
    let Some(raw_rampage_id) = custom_id.strip_prefix(BTN_GOOSE_FEED_PREFIX) else {
        return false;
    };

    let Some(guild_id) = comp.guild_id.map(|g| g.get()) else {
        reply_component_ephemeral(&ctx.http, comp, "Feeding only works inside a server.").await;
        return true;
    };
    if !state.is_guild_allowed(guild_id) {
        reply_component_ephemeral(&ctx.http, comp, "Goose Chaos Events aren't active here.").await;
        return true;
    }

    // ACK immediately before any DB queries/mutations so clicks never hit the 3s timeout, while
    // allowing ephemeral followups for rejections and public V2 cards for successful feeds.
    if let Err(err) = comp
        .create_response(&ctx.http, CreateInteractionResponse::Acknowledge)
        .await
    {
        warn!(
            custom_id = %comp.data.custom_id,
            user_id = comp.user.id.get(),
            error = %err,
            "Failed to acknowledge Goose feed button interaction"
        );
        return true;
    }

    let Ok(clicked_id) = raw_rampage_id.parse::<i64>() else {
        followup_component_ephemeral(&ctx.http, comp, "This Feed button is no longer valid.").await;
        return true;
    };

    let feeder_id = comp.user.id.get();
    if state
        .is_privacy_restricted(guild_id, feeder_id, "game_participation")
        .await
    {
        followup_component_ephemeral(
            &ctx.http,
            comp,
            "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to re-enable.",
        )
        .await;
        return true;
    }

    let scope_key = state.tomato_scope_key(guild_id).await;
    match db::tomato::get_stats(&state.pool, &scope_key, feeder_id).await {
        Ok(Some(stats)) if stats.opted_out => {
            followup_component_ephemeral(
                &ctx.http,
                comp,
                "You're opted out of Tomato/Goose games. Run `/tomato-optout` to opt back in before feeding the goose!",
            )
            .await;
            return true;
        }
        Ok(_) => {}
        Err(err) => {
            warn!(user_id = feeder_id, error = %err, "Failed to check Tomato opt-out before Goose feed");
            followup_component_ephemeral(
                &ctx.http,
                comp,
                "Couldn't check your game settings right now. Try `/goose feed` in a moment!",
            )
            .await;
            return true;
        }
    }

    let settings = match db::goose::get_settings(&state.pool, guild_id).await {
        Ok(s) => s,
        Err(err) => {
            warn!(guild_id, error = %err, "Failed to load Goose settings on button click");
            followup_component_ephemeral(
                &ctx.http,
                comp,
                "Couldn't check Goose settings right now. Try `/goose feed` in a moment!",
            )
            .await;
            return true;
        }
    };

    if !settings.enabled {
        followup_component_ephemeral(
            &ctx.http,
            comp,
            "Goose Chaos Events are currently paused by server staff.",
        )
        .await;
        return true;
    }

    // Guard against clicking an old Spawn Alert / Watch Thread / Status button from a departed goose.
    let now = Utc::now();
    match db::goose::get_active_rampage(&state.pool, guild_id).await {
        Ok(Some(active)) if active.id == clicked_id && !active.is_expired(now) => {}
        Ok(Some(active)) if active.id == clicked_id => {
            disable_stale_feed_button(&ctx.http, comp, "Goose Departing").await;
            followup_component_ephemeral(
                &ctx.http,
                comp,
                "The goose is already wrapping up its rampage! Watch for **The Goose Gazette** shortly.",
            )
            .await;
            return true;
        }
        Ok(Some(_)) => {
            disable_stale_feed_button(&ctx.http, comp, "Goose Departed").await;
            followup_component_ephemeral(
                &ctx.http,
                comp,
                "That goose has already departed! Run `/goose status` to see the current visitor.",
            )
            .await;
            return true;
        }
        Ok(None) => {
            disable_stale_feed_button(&ctx.http, comp, "Goose Departed").await;
            followup_component_ephemeral(
                &ctx.http,
                comp,
                "That goose has already waddled off! Play `/tomato`, `/basil`, or `/caprese` for a chance to summon the next one.",
            )
            .await;
            return true;
        }
        Err(err) => {
            warn!(guild_id, error = %err, "Failed to check active Goose rampage on button click");
            followup_component_ephemeral(
                &ctx.http,
                comp,
                "Couldn't check the active goose right now. Try `/goose feed` in a moment!",
            )
            .await;
            return true;
        }
    }

    match db::goose::feed_goose_for_rampage(
        &state.pool,
        guild_id,
        clicked_id,
        feeder_id,
        Some(comp.channel_id.get()),
        &settings,
        Utc::now(),
    )
    .await
    {
        Ok(outcome) => {
            state.invalidate_goose_active_rampage(guild_id);
            let display_name = comp
                .member
                .as_deref()
                .map(|m| m.display_name().to_string())
                .unwrap_or_else(|| comp.user.display_name().to_string());
            let expires_ts = parse_utc_iso(&outcome.new_expires_at)
                .map(|dt| format!("<t:{}:R>", dt.timestamp()))
                .unwrap_or_else(|| outcome.new_expires_at.clone());
            let ext_line = if outcome.capped_at_max && outcome.actual_added_minutes == 0 {
                "⏱️ Rampage is at its maximum duration cap!".to_string()
            } else if outcome.capped_at_max {
                format!(
                    "⏱️ **+{}** added *(max cap reached · ends {expires_ts})*",
                    format_duration_minutes(outcome.actual_added_minutes.max(1))
                )
            } else {
                format!(
                    "⏱️ **+{}** added *(ends {expires_ts})*",
                    format_duration_minutes(outcome.actual_added_minutes.max(1))
                )
            };
            let esc_note = if outcome.escalated {
                format!(
                    "\n\n🎉 **CHAOS ESCALATED** to {} **{}**!",
                    outcome.chaos_level.emoji(),
                    outcome.chaos_level.label()
                )
            } else {
                String::new()
            };

            let card = vec![container(
                if outcome.escalated {
                    chaos_color(outcome.chaos_level)
                } else {
                    Color::from_rgb(34, 197, 94)
                },
                vec![
                    text(format!("## 🍅 {display_name} fed {}!", outcome.goose_name)),
                    divider(),
                    text(format!(
                        "{ext_line}\n{} **Chaos Level:** **{}**\n{}{esc_note}",
                        outcome.chaos_level.emoji(),
                        outcome.chaos_level.label(),
                        render_chaos_progress_line(outcome.chaos_level, outcome.total_feedings)
                    )),
                    text(format!(
                        "-# You're on the Goose Crew for this rampage and will earn a {}h special ammo drop when the goose departs!",
                        settings.ammo_expiry_hours.max(1)
                    )),
                ],
            )];
            let _ = send_v2_followup(
                &ctx.http,
                &comp.token,
                card,
                CreateAllowedMentions::new(),
                false,
            )
            .await;

            // Avoid posting a duplicate escalation card into the same channel when no Watch Thread exists.
            let escalation_target = outcome.watch_thread_id.or(outcome.channel_id);
            if outcome.escalated && escalation_target != Some(comp.channel_id.get() as i64) {
                let notice = format!(
                    "{} **CHAOS ESCALATED to {}!** <@{feeder_id}> fed **{}** (feeding #{}).",
                    outcome.chaos_level.emoji(),
                    outcome.chaos_level.label(),
                    outcome.goose_name,
                    outcome.total_feedings
                );
                post_watch_thread_update(
                    &ctx.http,
                    Some(&ctx.cache),
                    guild_id,
                    outcome.watch_thread_id,
                    outcome.channel_id,
                    chaos_color(outcome.chaos_level),
                    &notice,
                )
                .await;
            }
        }
        Err(GooseError::Cooldown { ready_unix, .. }) => {
            followup_component_ephemeral(
                &ctx.http,
                comp,
                &format!(
                    "⏳ The goose is still chewing your last snack! You can feed again <t:{ready_unix}:R>."
                ),
            )
            .await;
        }
        Err(GooseError::NotFound(msg)) => {
            disable_stale_feed_button(&ctx.http, comp, "Goose Departed").await;
            followup_component_ephemeral(&ctx.http, comp, &msg).await;
        }
        Err(err) => {
            warn!(user_id = feeder_id, error = %err, "Failed to feed Goose from button");
            followup_component_ephemeral(&ctx.http, comp, &err.user_message()).await;
        }
    }

    true
}

async fn disable_stale_feed_button(
    http: &serenity::Http,
    comp: &serenity::ComponentInteraction,
    label: &str,
) {
    let done_id = format!("{}_done", comp.data.custom_id);
    if let Some(updated) = disable_button_in_v2_components(
        &comp.message.components,
        &comp.data.custom_id,
        &done_id,
        label,
        Some(Color::DARK_GREY),
    ) && let Err(err) = comp
        .edit_response(
            http,
            EditInteractionResponse::new()
                .flags(MessageFlags::IS_COMPONENTS_V2)
                .components(updated)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await
    {
        warn!(
            custom_id = %comp.data.custom_id,
            error = %err,
            "Failed to disable stale Goose feed button on card"
        );
    }
}

async fn reply_component_ephemeral(
    http: &serenity::Http,
    comp: &serenity::ComponentInteraction,
    content: &str,
) {
    if let Err(err) = comp
        .create_response(
            http,
            CreateInteractionResponse::Message(
                CreateInteractionResponseMessage::new()
                    .content(content)
                    .ephemeral(true)
                    .allowed_mentions(CreateAllowedMentions::new()),
            ),
        )
        .await
    {
        warn!(
            custom_id = %comp.data.custom_id,
            error = %err,
            "Failed to send ephemeral Goose component reply"
        );
    }
}

async fn followup_component_ephemeral(
    http: &serenity::Http,
    comp: &serenity::ComponentInteraction,
    content: &str,
) {
    let _ = send_text_followup(
        http,
        &comp.token,
        content,
        CreateAllowedMentions::new(),
        true,
    )
    .await;
}

/// Guild message listener: records 5-minute-deduped human activity for Goose activity recharges
/// (5 unique chatters in 15 min = +10 min) and occasionally leaves a subtle `🪿` footprint reaction.
pub async fn on_message(ctx: &serenity::Context, message: &Message, state: &AppState) {
    let Some(guild_id) = message.guild_id.map(|g| g.get()) else {
        return;
    };
    if !state.is_guild_allowed(guild_id) {
        return;
    }
    let gcfg = state.guild_config(guild_id).await;
    on_message_with_config(ctx, message, state, &gcfg, false).await;
}

/// Dispatch-optimized Goose message listener accepting pre-resolved `gcfg` and
/// `known_not_ask_mod_thread` from `FullEvent::Message` and using bounded TTL caches so idle
/// chat bursts perform zero database queries.
pub async fn on_message_with_config(
    ctx: &serenity::Context,
    message: &Message,
    state: &AppState,
    gcfg: &ResolvedGuildConfig,
    known_not_ask_mod_thread: bool,
) {
    if message.author.bot() {
        return;
    }
    if !matches!(
        message.kind,
        MessageType::Regular | MessageType::InlineReply
    ) {
        return;
    }
    let Some(guild_id) = message.guild_id.map(|g| g.get()) else {
        return;
    };
    if !state.is_guild_allowed(guild_id) {
        return;
    }
    if gcfg.approval_waiting_room_channel_id == Some(message.channel_id.get()) {
        return;
    }

    // Fast path: cached active-rampage check (caches `None` for 30s, invalidated on spawn/end).
    let active = match state.goose_active_rampage_cached(guild_id).await {
        Ok(Some(r)) => r,
        _ => return,
    };
    if active.is_expired(Utc::now()) {
        return;
    }

    let settings = match state.goose_settings_cached(guild_id).await {
        Ok(s) if s.enabled => s,
        _ => return,
    };

    // Never leave Goose footprints or track activity inside private Ask-a-Mod threads
    // (skip DB check when the top-level dispatcher already confirmed this is not an Ask-a-Mod thread).
    if !known_not_ask_mod_thread {
        let maybe_thread = ctx.cache.guild(GuildId::new(guild_id)).is_none_or(|g| {
            !g.viewable_channels
                .contains_key(&ChannelId::new(message.channel_id.get()))
        });
        if maybe_thread
            && db::ask_mod::get_inquiry_by_thread(&state.pool, guild_id, message.channel_id.get())
                .await
                .ok()
                .flatten()
                .is_some()
        {
            return;
        }
    }

    let uid = message.author.id.get();

    // Fail-closed GDPR Art. 21 check BEFORE footprints AND activity tracking so opted-out users
    // never receive Goose reactions or get added to the candidate pool.
    if state
        .is_privacy_restricted(guild_id, uid, "game_participation")
        .await
    {
        return;
    }

    // Subtle `🪿` footprint reaction (rate-limited per channel, never spams busy chat).
    if settings.footprints_enabled {
        let should_react = {
            let mut rng = rand::rng();
            rng.random::<f64>() < FOOTPRINT_REACTION_CHANCE
        };
        if should_react {
            let now_inst = Instant::now();
            let cid = message.channel_id.get();
            let can_react = state
                .goose_footprint_cooldowns
                .get(&cid)
                .is_none_or(|last| now_inst.duration_since(*last) >= FOOTPRINT_CHANNEL_COOLDOWN);
            if can_react {
                let tomato_opted_out =
                    db::tomato::get_stats(&state.pool, &gcfg.tomato_scope_key, uid)
                        .await
                        .ok()
                        .flatten()
                        .is_some_and(|s| s.opted_out);
                if !tomato_opted_out {
                    state.record_goose_footprint_cooldown(
                        cid,
                        now_inst,
                        FOOTPRINT_CHANNEL_COOLDOWN,
                    );
                    react_emoji_silent(&ctx.http, message, "🪿").await;
                }
            }
        }
    }

    // 5-minute per-user dedup before recording activity.
    let now_inst = Instant::now();
    let dedup_key = (guild_id, uid);
    if state
        .goose_activity_dedup
        .get(&dedup_key)
        .is_some_and(|last| now_inst.duration_since(*last) < ACTIVITY_DEDUP_WINDOW)
    {
        return;
    }

    state.record_goose_activity_dedup(guild_id, uid, now_inst, ACTIVITY_DEDUP_WINDOW);

    match db::goose::record_activity_and_check_recharge(
        &state.pool,
        guild_id,
        uid,
        &settings,
        Utc::now(),
    )
    .await
    {
        Ok(outcome) if outcome.recharged => {
            state.invalidate_goose_active_rampage(guild_id);
            if let (Some(name), Some(exp)) = (&outcome.goose_name, &outcome.new_expires_at) {
                let exp_ts = parse_utc_iso(exp)
                    .map(|dt| format!("<t:{}:R>", dt.timestamp()))
                    .unwrap_or_else(|| exp.clone());
                let notice = format!(
                    "⚡ **Lively Chat Recharge!** 5+ chatters energized **{name}** for **+{}** *(now ends {exp_ts})*!",
                    format_duration_minutes(outcome.added_minutes)
                );
                post_watch_thread_update(
                    &ctx.http,
                    Some(&ctx.cache),
                    guild_id,
                    outcome.watch_thread_id,
                    outcome.channel_id,
                    Color::from_rgb(245, 158, 11),
                    &notice,
                )
                .await;
            }
        }
        Ok(_) => {}
        Err(err) => {
            warn!(guild_id, user_id = uid, error = %err, "Failed to record Goose chat activity");
        }
    }
}

/// Guild member join listener: extends an active rampage by `+30 minutes` (capped at max duration)
/// when a new human joins the server during an active rampage (skipping Membership Screening
/// pending accounts, active raid mode, and repeat joins by the same user).
pub async fn on_member_join(ctx: &serenity::Context, new_member: &Member, state: &AppState) {
    if new_member.user.bot() || new_member.pending() {
        return;
    }
    let guild_id = new_member.guild_id.get();
    if !state.is_guild_allowed(guild_id) {
        return;
    }
    if state
        .is_privacy_restricted(guild_id, new_member.user.id.get(), "game_participation")
        .await
    {
        return;
    }

    let now = Utc::now();
    // Skip extending rampages while emergency raid mode is active.
    if db::automod::get_raid_mode(&state.pool, guild_id)
        .await
        .ok()
        .is_some_and(|rm| {
            rm.active
                && rm
                    .expires_at
                    .as_deref()
                    .and_then(parse_utc_iso)
                    .is_none_or(|exp| exp > now)
        })
    {
        return;
    }

    let settings = match state.goose_settings_cached(guild_id).await {
        Ok(s) if s.enabled && s.new_member_bonus_enabled => s,
        _ => return,
    };

    match db::goose::apply_new_member_bonus(
        &state.pool,
        guild_id,
        new_member.user.id.get(),
        &settings,
        now,
    )
    .await
    {
        Ok(Some(outcome)) => {
            state.invalidate_goose_active_rampage(guild_id);
            let exp_ts = parse_utc_iso(&outcome.new_expires_at)
                .map(|dt| format!("<t:{}:R>", dt.timestamp()))
                .unwrap_or_else(|| outcome.new_expires_at.clone());
            let notice = format!(
                "👋 **New Member Welcome Bonus!** A fresh face joined the server, exciting **{}** for **+{}** *(now ends {exp_ts})*!",
                outcome.goose_name,
                format_duration_minutes(outcome.added_minutes)
            );
            post_watch_thread_update(
                &ctx.http,
                Some(&ctx.cache),
                guild_id,
                outcome.watch_thread_id,
                outcome.channel_id,
                Color::from_rgb(34, 197, 94),
                &notice,
            )
            .await;
        }
        Ok(None) => {}
        Err(err) => {
            warn!(guild_id, error = %err, "Failed to apply Goose new member bonus");
        }
    }
}

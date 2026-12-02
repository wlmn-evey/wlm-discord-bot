pub mod commands;
pub mod effects;
pub mod workers;

use std::time::{Duration, Instant};

use chrono::Utc;
use poise::serenity_prelude as serenity;
use rand::Rng;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, CreateInteractionResponse,
    CreateInteractionResponseMessage, Interaction, Member, Message, MessageType,
};
use tracing::{info, warn};

use crate::bot::busy::react_emoji_silent;
use crate::bot::ui::{container, divider, text};
use crate::db;
use crate::db::goose::{
    GooseError, GooseGazetteData, GooseRampageRow, GooseResult, GooseSpawnSource,
    format_duration_minutes, generate_goose_name, parse_utc_iso,
};
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

pub use commands::goose;
pub use effects::BTN_GOOSE_FEED_PREFIX;
pub use workers::{
    JOB_GOOSE_ARSENAL_CLEANUP, JOB_GOOSE_RAMPAGE, award_crew_ammo_drops,
    spawn_goose_arsenal_cleanup_task, spawn_goose_rampage_task,
};

use effects::{
    announce_spawn_and_setup_thread, chaos_color, cleanup_webhook_best_effort, post_gazette,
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
    let settings = db::goose::get_settings(&state.pool, guild_id).await.ok()?;
    if !settings.enabled || settings.spawn_chance <= 0.0 {
        return None;
    }

    // Fast pre-check so we skip RNG/DB writes while a goose is already active.
    if db::goose::get_active_rampage(&state.pool, guild_id)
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

    let target_channel_id = settings
        .channel_id
        .and_then(from_db_id)
        .map(|n| n.get())
        .unwrap_or(trigger_channel_id);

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

    let (watch_thread_id, _) = announce_spawn_and_setup_thread(
        http,
        state,
        &rampage,
        ChannelId::new(target_channel_id),
        source,
        settings.base_duration_minutes,
    )
    .await;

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
    let settings = db::goose::get_settings(&state.pool, guild_id).await?;
    let target_channel_id =
        channel_override.or_else(|| settings.channel_id.and_then(from_db_id).map(|n| n.get()));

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

    if let (Some(cid), Some(handle)) = (target_channel_id, state.discord_handle().await) {
        announce_spawn_and_setup_thread(
            &handle.http,
            state,
            &rampage,
            ChannelId::new(cid),
            GooseSpawnSource::AdminForce,
            settings.base_duration_minutes,
        )
        .await;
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
    let _guard = state.goose_lifecycle_lock.lock().await;
    let settings = db::goose::get_settings(&state.pool, guild_id).await?;
    let now = Utc::now();

    let (gazette, webhook) =
        db::goose::finalize_rampage(&state.pool, guild_id, "force_ended", now).await?;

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
            post_gazette(&handle.http, state, &gazette, configured_ch).await;
        }
        cleanup_webhook_best_effort(&handle.http, webhook).await;
    }

    Ok(gazette)
}

/// Persistent button handler for the `🍅 Feed the Goose!` button on Spawn Alert & Status cards.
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
    if state
        .config
        .guild_id
        .is_some_and(|expected| expected != guild_id)
    {
        reply_component_ephemeral(&ctx.http, comp, "Goose Chaos Events aren't active here.").await;
        return true;
    }

    let feeder_id = comp.user.id.get();
    if db::privacy::is_restricted_fail_closed(&state.pool, feeder_id, "game_participation").await {
        reply_component_ephemeral(
            &ctx.http,
            comp,
            "You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to re-enable.",
        )
        .await;
        return true;
    }

    let settings = match db::goose::get_settings(&state.pool, guild_id).await {
        Ok(s) => s,
        Err(_) => {
            reply_component_ephemeral(
                &ctx.http,
                comp,
                "Couldn't check Goose settings right now. Try `/goose feed` in a moment!",
            )
            .await;
            return true;
        }
    };

    // Guard against clicking an old Spawn Alert button from a completed rampage.
    if let Ok(clicked_id) = raw_rampage_id.parse::<i64>()
        && let Ok(Some(active)) = db::goose::get_active_rampage(&state.pool, guild_id).await
        && active.id != clicked_id
    {
        reply_component_ephemeral(
            &ctx.http,
            comp,
            "That goose has already departed! Run `/goose status` to see the current visitor.",
        )
        .await;
        return true;
    }

    match db::goose::feed_goose(
        &state.pool,
        guild_id,
        feeder_id,
        Some(comp.channel_id.get()),
        &settings,
        Utc::now(),
    )
    .await
    {
        Ok(outcome) => {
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
                ],
            )];
            let _ = comp
                .create_response(
                    &ctx.http,
                    CreateInteractionResponse::Message(
                        CreateInteractionResponseMessage::new()
                            .flags(serenity::MessageFlags::IS_COMPONENTS_V2)
                            .components(card)
                            .allowed_mentions(CreateAllowedMentions::new()),
                    ),
                )
                .await;

            if outcome.escalated && outcome.watch_thread_id != Some(comp.channel_id.get() as i64) {
                let notice = format!(
                    "{} **CHAOS ESCALATED to {}!** <@{feeder_id}> fed **{}** (feeding #{}).",
                    outcome.chaos_level.emoji(),
                    outcome.chaos_level.label(),
                    outcome.goose_name,
                    outcome.total_feedings
                );
                post_watch_thread_update(
                    &ctx.http,
                    outcome.watch_thread_id,
                    outcome.channel_id,
                    chaos_color(outcome.chaos_level),
                    &notice,
                )
                .await;
            }
        }
        Err(GooseError::Cooldown { ready_unix, .. }) => {
            reply_component_ephemeral(
                &ctx.http,
                comp,
                &format!(
                    "⏳ The goose is still chewing your last snack! You can feed again <t:{ready_unix}:R>."
                ),
            )
            .await;
        }
        Err(err) => {
            reply_component_ephemeral(&ctx.http, comp, &err.to_string()).await;
        }
    }

    true
}

async fn reply_component_ephemeral(
    http: &serenity::Http,
    comp: &serenity::ComponentInteraction,
    content: &str,
) {
    let _ = comp
        .create_response(
            http,
            CreateInteractionResponse::Message(
                CreateInteractionResponseMessage::new()
                    .content(content)
                    .ephemeral(true),
            ),
        )
        .await;
}

/// Guild message listener: records 5-minute-deduped human activity for Goose activity recharges
/// (5 unique chatters in 15 min = +10 min) and occasionally leaves a subtle `🪿` footprint reaction.
pub async fn on_message(ctx: &serenity::Context, message: &Message, state: &AppState) {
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
    if state.config.guild_id != Some(guild_id) {
        return;
    }
    if state.config.approval_waiting_room_channel_id == Some(message.channel_id.get()) {
        return;
    }

    // Fast path: skip DB activity writes when no rampage is active.
    let active = match db::goose::get_active_rampage(&state.pool, guild_id).await {
        Ok(Some(r)) => r,
        _ => return,
    };
    if active.is_expired(Utc::now()) {
        return;
    }

    let settings = match db::goose::get_settings(&state.pool, guild_id).await {
        Ok(s) if s.enabled => s,
        _ => return,
    };

    let uid = message.author.id.get();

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
                if state.goose_footprint_cooldowns.len() > 500 {
                    state
                        .goose_footprint_cooldowns
                        .retain(|_, ts| now_inst.duration_since(*ts) < FOOTPRINT_CHANNEL_COOLDOWN);
                }
                state.goose_footprint_cooldowns.insert(cid, now_inst);
                react_emoji_silent(&ctx.http, message, "🪿").await;
            }
        }
    }

    // 5-minute per-user dedup before checking privacy/recording activity.
    let now_inst = Instant::now();
    let dedup_key = (guild_id, uid);
    if state
        .goose_activity_dedup
        .get(&dedup_key)
        .is_some_and(|last| now_inst.duration_since(*last) < ACTIVITY_DEDUP_WINDOW)
    {
        return;
    }

    // Fail-closed GDPR Art. 21 check: opted-out users are never tracked or added to candidate pool.
    if db::privacy::is_restricted_fail_closed(&state.pool, uid, "game_participation").await {
        return;
    }

    if state.goose_activity_dedup.len() > 2_000 {
        state
            .goose_activity_dedup
            .retain(|_, ts| now_inst.duration_since(*ts) < ACTIVITY_DEDUP_WINDOW);
    }
    state.goose_activity_dedup.insert(dedup_key, now_inst);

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
/// when a new human joins the server during an active rampage.
pub async fn on_member_join(ctx: &serenity::Context, new_member: &Member, state: &AppState) {
    if new_member.user.bot() {
        return;
    }
    let guild_id = new_member.guild_id.get();
    if state.config.guild_id != Some(guild_id) {
        return;
    }

    let settings = match db::goose::get_settings(&state.pool, guild_id).await {
        Ok(s) if s.enabled && s.new_member_bonus_enabled => s,
        _ => return,
    };

    match db::goose::apply_new_member_bonus(
        &state.pool,
        guild_id,
        new_member.user.id.get(),
        &settings,
        Utc::now(),
    )
    .await
    {
        Ok(Some(outcome)) => {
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

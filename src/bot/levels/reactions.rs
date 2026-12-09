use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use poise::serenity_prelude as serenity;
use rand::Rng;
use serenity::{ChannelId, Color, CreateAllowedMentions, CreateMessage, GuildId, Reaction, UserId};
use tracing::warn;

use crate::bot::busy::{
    BusyMode, ChannelBusyLevel, channel_busy_level_from_config, spawn_auto_delete,
    try_claim_busy_notice_slot,
};
use crate::bot::ui::{container, divider, section_thumb, text, v2_channel_message};
use crate::db;
use crate::db::guilds::ResolvedGuildConfig;
use crate::db::xp_ledger::{
    PassiveXpAwardInput, XpSource, apply_multiplier, effective_multiplier_for_roles,
};
use crate::state::AppState;

use super::build_level_up_shadow_event;
use super::exclusions::is_channel_xp_excluded_for_config;
use super::negative_xp_cooldown;
use super::rewards::{
    format_with_commas, grant_level_rewards_with_handles, preview_level_rewards_with_handles,
};

/// Returns `true` when the reacted message's author is ineligible for Reaction XP
/// (self-reactions, bot messages, or webhook messages).
pub fn is_reaction_message_author_ineligible(
    reacting_user_id: u64,
    message_author_id: u64,
    author_is_bot: bool,
    has_webhook_id: bool,
) -> bool {
    reacting_user_id == message_author_id || author_is_bot || has_webhook_id
}

/// Record the reaction XP cooldown for both awarded and non-awarded (`awarded == false`) outcomes
/// so reaction toggles or daily-capped users cannot trigger per-reaction `FOR UPDATE` storms.
pub fn record_reaction_xp_outcome_cooldown(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    now: Instant,
    configured_cooldown: Duration,
    awarded: bool,
) {
    let dur = if awarded {
        configured_cooldown
    } else {
        negative_xp_cooldown(configured_cooldown)
    };
    state.record_xp_reaction_cooldown(guild_id, user_id, now, dur);
}

/// Award passive Reaction XP when a member adds a reaction to someone else's message.
pub async fn on_reaction_add(ctx: &serenity::Context, reaction: &Reaction, state: &AppState) {
    let Some(guild_id) = reaction.guild_id else {
        return;
    };
    let gid = guild_id.get();
    if !state.is_guild_allowed(gid) {
        return;
    }
    let Some(user_id) = reaction.user_id else {
        return;
    };
    let uid = user_id.get();

    // Skip bots conservatively: fail closed (`true`) when neither reaction.member nor guild cache
    // knows the reacting user so uncached bots never earn reaction XP.
    let is_bot = reaction
        .member
        .as_ref()
        .map(|m| m.user.bot())
        .or_else(|| {
            ctx.cache
                .guild(guild_id)
                .and_then(|g| g.members.get(&user_id).map(|m| m.user.bot()))
        })
        .unwrap_or(true);
    if is_bot {
        return;
    }

    // Fast-path self-reaction rejection when the gateway includes message_author_id.
    if reaction.message_author_id == Some(user_id) {
        return;
    }

    // Fast-path in-memory cooldown BEFORE any cached/DB work.
    let now_inst = Instant::now();
    if state.is_xp_reaction_cooldown_active(gid, uid, now_inst) {
        return;
    }

    // Short-circuit reaction XP immediately from cached `xp_settings` (0 DB queries when disabled).
    let xp_cfg = match state.xp_settings_cached(gid).await {
        Ok(cfg) => cfg,
        Err(err) => {
            warn!(guild_id = gid, error = %err, "Failed to load XP settings for reaction");
            return;
        }
    };
    if !xp_cfg.reaction_xp_enabled || xp_cfg.reaction_xp_max <= 0 {
        return;
    }
    let cd_dur = Duration::from_secs(xp_cfg.reaction_cooldown_seconds.max(1) as u64);

    let gcfg = state.guild_config(gid).await;
    if gcfg.approval_waiting_room_channel_id == Some(reaction.channel_id.get()) {
        return;
    }

    // Verify the reacted message author is neither self, nor a bot, nor a webhook.
    // Fast-path via guild member cache when `message_author_id` is provided (webhooks are never
    // guild members, so they fall through to the REST fetch); fail closed on REST errors.
    let cached_author_bot: Option<bool> = reaction.message_author_id.and_then(|author_id| {
        ctx.cache
            .guild(guild_id)
            .and_then(|g| g.members.get(&author_id).map(|m| m.user.bot()))
    });
    match cached_author_bot {
        Some(true) => return,
        Some(false) => {}
        None => {
            match reaction
                .channel_id
                .message(&ctx.http, reaction.message_id)
                .await
            {
                Ok(msg)
                    if is_reaction_message_author_ineligible(
                        uid,
                        msg.author.id.get(),
                        msg.author.bot(),
                        msg.webhook_id.is_some(),
                    ) =>
                {
                    return;
                }
                Ok(_) => {}
                Err(err) => {
                    warn!(
                        guild_id = gid,
                        channel_id = reaction.channel_id.get(),
                        message_id = reaction.message_id.get(),
                        error = %err,
                        "Failed to verify reacted message author; skipping reaction XP (fail-closed)"
                    );
                    return;
                }
            }
        }
    }

    // Skip Ask-a-Mod private threads
    let maybe_thread = ctx.cache.guild(guild_id).is_none_or(|g| {
        !g.viewable_channels
            .contains_key(&ChannelId::new(reaction.channel_id.get()))
    });
    if maybe_thread
        && db::ask_mod::get_inquiry_by_thread(&state.pool, gid, reaction.channel_id.get())
            .await
            .ok()
            .flatten()
            .is_some()
    {
        return;
    }

    if is_channel_xp_excluded_for_config(
        &ctx.http,
        &ctx.cache,
        guild_id,
        reaction.channel_id,
        &gcfg,
    )
    .await
    {
        return;
    }

    let member_role_ids_opt: Option<Vec<u64>> = reaction
        .member
        .as_ref()
        .map(|m| m.roles.iter().map(|r| r.get()).collect())
        .or_else(|| {
            ctx.cache.guild(guild_id).and_then(|g| {
                g.members
                    .get(&user_id)
                    .map(|m| m.roles.iter().map(|r| r.get()).collect())
            })
        });

    let excluded_roles = xp_cfg.excluded_roles();
    let member_role_ids = match member_role_ids_opt {
        Some(roles) => {
            if roles.iter().any(|rid| excluded_roles.contains(rid)) {
                state.record_xp_reaction_cooldown(gid, uid, now_inst, negative_xp_cooldown(cd_dur));
                return;
            }
            roles
        }
        None => {
            if !excluded_roles.is_empty() {
                state.record_xp_reaction_cooldown(gid, uid, now_inst, negative_xp_cooldown(cd_dur));
                return;
            }
            Vec::new()
        }
    };

    // Fail-closed GDPR opt-out enforcement: record negative cooldown so opted-out users do not
    // re-query PostgreSQL on every reaction.
    if state.is_privacy_restricted(gid, uid, "xp_tracking").await {
        state.record_xp_reaction_cooldown(gid, uid, now_inst, negative_xp_cooldown(cd_dur));
        return;
    }

    let multipliers = state
        .xp_role_multipliers_cached(gid)
        .await
        .unwrap_or_default();
    let mult = effective_multiplier_for_roles(&multipliers, &member_role_ids);

    let min_xp = xp_cfg.reaction_xp_min.max(0);
    let max_xp = xp_cfg.reaction_xp_max.max(min_xp);
    let base_roll = {
        let mut rng = rand::rng();
        rng.random_range(min_xp..=max_xp)
    };
    let xp_gain = apply_multiplier(base_roll, mult);
    if xp_gain <= 0 {
        state.record_xp_reaction_cooldown(gid, uid, now_inst, negative_xp_cooldown(cd_dur));
        return;
    }

    // Key idempotency by `(guild, user, message)` (1 Reaction XP award per user per message,
    // blocking both remove/re-add and multi-emoji farming on the same message).
    let idem_key = format!("reaction:{}:{}:{}", gid, uid, reaction.message_id.get());
    let outcome = match db::xp_ledger::award_passive_xp(
        &state.pool,
        &PassiveXpAwardInput {
            guild_id: gid,
            user_id: uid,
            source: XpSource::Reaction,
            amount: xp_gain,
            daily_cap: xp_cfg.reaction_daily_cap,
            cooldown_seconds: Some(xp_cfg.reaction_cooldown_seconds),
            reason: "Reaction XP",
            idempotency_key: Some(&idem_key),
            now: Utc::now(),
        },
    )
    .await
    {
        Ok(o) => o,
        Err(err) => {
            warn!(user_id = uid, error = %err, "Failed to award reaction XP");
            return;
        }
    };

    // Record cooldown even when `awarded == false` (daily-capped / toggled duplicate / DB cooldown)
    // so rapid reaction toggling cannot hammer PostgreSQL with `FOR UPDATE` transactions.
    record_reaction_xp_outcome_cooldown(state, gid, uid, now_inst, cd_dur, outcome.awarded);
    if !outcome.leveled_up() {
        return;
    }

    let unlocked_rewards = if gcfg.rehearsal_mode {
        preview_level_rewards_with_handles(
            &ctx.cache,
            guild_id,
            user_id,
            outcome.old_level,
            outcome.new_level,
            state,
            &gcfg,
        )
        .await
    } else {
        grant_level_rewards_with_handles(
            &ctx.http,
            &ctx.cache,
            guild_id,
            user_id,
            outcome.old_level,
            outcome.new_level,
            state,
        )
        .await
    };

    announce_passive_level_up(
        &ctx.http,
        &ctx.cache,
        state,
        guild_id,
        user_id,
        outcome.old_level,
        outcome.new_level,
        outcome.total_xp,
        &unlocked_rewards,
        &gcfg,
        Some(reaction.channel_id),
    )
    .await;
}

/// Shared level-up notification helper for non-message passive XP (Reaction & Voice).
/// Respects `gcfg.level_up_announcements`, `level_up_overflow_only`, and `BusyMode`/`ChannelBusyLevel`,
/// failing open so notification failures never affect XP awards.
#[allow(clippy::too_many_arguments)]
pub async fn announce_passive_level_up(
    http: &Arc<serenity::Http>,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    user_id: UserId,
    old_level: i64,
    new_level: i64,
    total_xp: i64,
    unlocked_rewards: &[String],
    gcfg: &ResolvedGuildConfig,
    fallback_channel: Option<serenity::GenericChannelId>,
) {
    if gcfg.rehearsal_mode {
        let dest_channel_id = gcfg
            .level_up_channel_id
            .filter(|&cid| crate::bot::channel_belongs_to_guild(cache, guild_id.get(), cid))
            .or_else(|| fallback_channel.map(|c| c.get()));
        let (display_name, dest_channel_name) = cache
            .guild(guild_id)
            .map(|g| {
                let name = g
                    .members
                    .get(&user_id)
                    .map(|m| m.display_name().to_string())
                    .unwrap_or_else(|| format!("Member {}", user_id.get()));
                let ch = dest_channel_id.and_then(|cid| {
                    g.viewable_channels
                        .get(&ChannelId::new(cid))
                        .map(|c| c.base.name.to_string())
                        .or_else(|| {
                            g.threads
                                .iter()
                                .find(|t| t.id.get() == cid)
                                .map(|t| t.base.name.to_string())
                        })
                });
                (name, ch)
            })
            .unwrap_or_else(|| (format!("Member {}", user_id.get()), None));

        let payload = build_level_up_shadow_event(
            guild_id.get(),
            user_id.get(),
            &display_name,
            old_level,
            new_level,
            total_xp,
            gcfg.level_up_announcements,
            dest_channel_id,
            dest_channel_name.as_deref(),
            unlocked_rewards,
        );
        crate::bot::rehearsal::record_shadow_event_with_debounce(
            state,
            &payload,
            Duration::from_secs(crate::bot::rehearsal::DEFAULT_NOISY_DEBOUNCE_SECS),
        )
        .await;
        return;
    }

    if !gcfg.level_up_announcements {
        return;
    }

    let configured_channel = gcfg
        .level_up_channel_id
        .and_then(std::num::NonZeroU64::new)
        .filter(|nz| crate::bot::channel_belongs_to_guild(cache, guild_id.get(), nz.get()))
        .map(|nz| ChannelId::new(nz.get()).widen());
    let overflow_only = gcfg.level_up_overflow_only;
    let busy_mode = BusyMode::from_str_lossy(&gcfg.busy_mode);
    let effective_overflow_only = overflow_only && busy_mode != BusyMode::Off;

    let (display_name, avatar_url) = cache
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&user_id)
                .map(|m| (m.display_name().to_string(), m.face()))
        })
        .unwrap_or_else(|| {
            (
                format!("Member {}", user_id.get()),
                "https://cdn.discordapp.com/embed/avatars/0.png".to_string(),
            )
        });

    let total_xp_str = format_with_commas(total_xp);
    let build_card = |with_ping: bool| {
        let heading = if with_ping {
            format!("### ✨ Level Up, <@{}>!", user_id.get())
        } else {
            "### ✨ Level Up!".to_string()
        };
        let mut children = vec![section_thumb(
            vec![
                heading,
                format!(
                    "Way to go, **{display_name}**! You just hit **Level {new_level}** (`{total_xp_str} XP` total)."
                ),
            ],
            avatar_url.clone(),
            Some("Member avatar".into()),
        )];
        if !unlocked_rewards.is_empty() {
            children.push(divider());
            children.push(text(unlocked_rewards.join("\n")));
        }
        vec![container(Color::GOLD, children)]
    };

    let has_rewards = !unlocked_rewards.is_empty();
    let compact_toast = || {
        let reward_tail = if has_rewards {
            format!(" · {}", unlocked_rewards.join(" · "))
        } else {
            String::new()
        };
        format!("✨ **{display_name}** just hit **Level {new_level}**!{reward_tail}")
    };

    // Dedicated level-up channel mode (when Adaptive Overflow is off, Busy-Awareness is off,
    // or there is no source text channel such as Voice XP).
    if let Some(dest) = configured_channel
        && (!effective_overflow_only || fallback_channel.is_none())
    {
        let payload = v2_channel_message(
            build_card(true),
            CreateAllowedMentions::new().users(vec![user_id]),
        );
        match dest.send_message(http, payload).await {
            Ok(_) => return,
            Err(err) => {
                warn!(
                    channel_id = dest.get(),
                    user_id = user_id.get(),
                    error = %err,
                    "Could not send passive XP level-up announcement to dedicated channel"
                );
                if fallback_channel.is_none() || fallback_channel == Some(dest) {
                    return;
                }
            }
        }
    }

    let Some(fallback_ch) = fallback_channel else {
        return;
    };

    let busy_level = channel_busy_level_from_config(state, cache, guild_id, fallback_ch, gcfg);

    match busy_level {
        ChannelBusyLevel::Quiet => {
            let payload = v2_channel_message(
                build_card(true),
                CreateAllowedMentions::new().users(vec![user_id]),
            );
            if let Err(err) = fallback_ch.send_message(http, payload).await {
                warn!(
                    channel_id = fallback_ch.get(),
                    user_id = user_id.get(),
                    error = %err,
                    "Could not send passive XP level-up announcement"
                );
            }
        }
        ChannelBusyLevel::Busy => {
            if has_rewards || try_claim_busy_notice_slot(state, fallback_ch.get()) {
                let ttl = if has_rewards || new_level % 5 == 0 {
                    60
                } else {
                    30
                };
                if let Ok(sent) = fallback_ch
                    .send_message(
                        http,
                        CreateMessage::new()
                            .content(compact_toast())
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await
                {
                    spawn_auto_delete(state, Arc::clone(http), sent, ttl);
                }
            }
            if effective_overflow_only
                && has_rewards
                && let Some(dest) = configured_channel
                && dest != fallback_ch
                && let Err(err) = dest
                    .send_message(
                        http,
                        v2_channel_message(
                            build_card(true),
                            CreateAllowedMentions::new().users(vec![user_id]),
                        ),
                    )
                    .await
            {
                warn!(
                    channel_id = dest.get(),
                    user_id = user_id.get(),
                    error = %err,
                    "Could not send passive XP reward overflow card"
                );
            }
        }
        ChannelBusyLevel::VeryBusy => {
            let mut overflow_sent = false;
            if effective_overflow_only
                && let Some(dest) = configured_channel
                && dest != fallback_ch
            {
                match dest
                    .send_message(
                        http,
                        v2_channel_message(
                            build_card(true),
                            CreateAllowedMentions::new().users(vec![user_id]),
                        ),
                    )
                    .await
                {
                    Ok(_) => overflow_sent = true,
                    Err(err) => {
                        warn!(
                            channel_id = dest.get(),
                            user_id = user_id.get(),
                            error = %err,
                            "Could not send VeryBusy passive XP overflow card"
                        );
                    }
                }
            }
            if !overflow_sent
                && has_rewards
                && let Ok(sent) = fallback_ch
                    .send_message(
                        http,
                        CreateMessage::new()
                            .content(compact_toast())
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await
            {
                spawn_auto_delete(state, Arc::clone(http), sent, 30);
            }
        }
    }
}

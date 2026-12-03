use std::time::{Duration, Instant};

use chrono::Utc;
use poise::serenity_prelude as serenity;
use rand::Rng;
use serenity::{ChannelId, Color, CreateAllowedMentions, GuildId, Reaction, ReactionType, UserId};
use tracing::warn;

use crate::bot::ui::{container, divider, section_thumb, text, v2_channel_message};
use crate::db;
use crate::db::xp_ledger::{
    PassiveXpAwardInput, XpSource, apply_multiplier, effective_multiplier_for_roles,
};
use crate::state::AppState;

use super::exclusions::is_channel_xp_excluded;
use super::rewards::{format_with_commas, grant_level_rewards_with_handles};

fn reaction_emoji_key(emoji: &ReactionType) -> String {
    match emoji {
        ReactionType::Custom { id, .. } => format!("c{}", id.get()),
        ReactionType::Unicode(s) => s.to_string(),
        _ => "other".to_string(),
    }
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

    // Skip bots
    let is_bot = reaction
        .member
        .as_ref()
        .map(|m| m.user.bot())
        .or_else(|| {
            ctx.cache
                .guild(guild_id)
                .and_then(|g| g.members.get(&user_id).map(|m| m.user.bot()))
        })
        .unwrap_or(false);
    if is_bot {
        return;
    }

    // Prevent self-reactions (reactor == message author). Fail safe if author matches.
    if reaction.message_author_id == Some(user_id) {
        return;
    }
    // If gateway omitted message_author_id, double-check cache/message to prevent self-farming.
    if reaction.message_author_id.is_none()
        && let Ok(msg) = reaction
            .channel_id
            .message(&ctx.http, reaction.message_id)
            .await
        && msg.author.id == user_id
    {
        return;
    }

    let gcfg = state.guild_config(gid).await;
    if gcfg.approval_waiting_room_channel_id == Some(reaction.channel_id.get()) {
        return;
    }

    let xp_cfg = match db::xp_ledger::get_xp_settings(&state.pool, guild_id.get()).await {
        Ok(cfg) => cfg,
        Err(err) => {
            warn!(guild_id = guild_id.get(), error = %err, "Failed to load XP settings for reaction");
            return;
        }
    };
    if !xp_cfg.reaction_xp_enabled || xp_cfg.reaction_xp_max <= 0 {
        return;
    }

    // Fast-path in-memory cooldown
    let now_inst = Instant::now();
    let cd_dur = Duration::from_secs(xp_cfg.reaction_cooldown_seconds.max(1) as u64);
    if let Some(last) = state.xp_reaction_cooldowns.get(&(gid, uid))
        && now_inst.duration_since(*last) < cd_dur
    {
        return;
    }

    // Skip Ask-a-Mod private threads
    let maybe_thread = ctx.cache.guild(guild_id).is_none_or(|g| {
        !g.viewable_channels
            .contains_key(&ChannelId::new(reaction.channel_id.get()))
    });
    if maybe_thread
        && db::ask_mod::get_inquiry_by_thread(
            &state.pool,
            guild_id.get(),
            reaction.channel_id.get(),
        )
        .await
        .ok()
        .flatten()
        .is_some()
    {
        return;
    }

    let guild_settings = db::settings::get_guild_settings(&state.pool, guild_id.get())
        .await
        .ok()
        .flatten();
    if is_channel_xp_excluded(
        &ctx.cache,
        guild_id,
        reaction.channel_id,
        guild_settings.as_ref(),
    ) {
        return;
    }

    let member_role_ids: Vec<u64> = reaction
        .member
        .as_ref()
        .map(|m| m.roles.iter().map(|r| r.get()).collect())
        .or_else(|| {
            ctx.cache.guild(guild_id).and_then(|g| {
                g.members
                    .get(&user_id)
                    .map(|m| m.roles.iter().map(|r| r.get()).collect())
            })
        })
        .unwrap_or_default();

    let excluded_roles = xp_cfg.excluded_roles();
    if member_role_ids
        .iter()
        .any(|rid| excluded_roles.contains(rid))
    {
        return;
    }

    // Fail-closed GDPR opt-out enforcement
    if state.is_privacy_restricted(gid, uid, "xp_tracking").await {
        return;
    }

    if state.xp_reaction_cooldowns.len() > 1000 {
        state
            .xp_reaction_cooldowns
            .retain(|_, ts| now_inst.duration_since(*ts) < cd_dur);
    }

    let multipliers = db::xp_ledger::list_role_multipliers(&state.pool, guild_id.get())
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
        return;
    }

    let emoji_key = reaction_emoji_key(&reaction.emoji);
    let idem_key = format!(
        "reaction:{}:{}:{}:{emoji_key}",
        guild_id.get(),
        uid,
        reaction.message_id.get()
    );
    let outcome = match db::xp_ledger::award_passive_xp(
        &state.pool,
        &PassiveXpAwardInput {
            guild_id: guild_id.get(),
            user_id: uid,
            source: XpSource::Reaction,
            amount: xp_gain,
            daily_cap: xp_cfg.reaction_daily_cap,
            cooldown_seconds: None,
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

    if outcome.awarded {
        state.xp_reaction_cooldowns.insert((gid, uid), now_inst);
    }
    if !outcome.leveled_up() {
        return;
    }

    let unlocked_rewards = grant_level_rewards_with_handles(
        &ctx.http,
        &ctx.cache,
        guild_id,
        user_id,
        outcome.old_level,
        outcome.new_level,
        state,
    )
    .await;

    announce_passive_level_up(
        &ctx.http,
        &ctx.cache,
        guild_id,
        user_id,
        outcome.new_level,
        outcome.total_xp,
        &unlocked_rewards,
        guild_settings.as_ref(),
        Some(reaction.channel_id),
    )
    .await;
}

/// Shared level-up notification helper for non-message passive XP (Reaction & Voice).
/// Uses the configured dedicated level-up channel when set, or falls back to `fallback_channel`
/// (reaction channel) if available; fails open so notification failures never affect XP awards.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn announce_passive_level_up(
    http: &serenity::Http,
    cache: &serenity::Cache,
    guild_id: GuildId,
    user_id: UserId,
    new_level: i64,
    total_xp: i64,
    unlocked_rewards: &[String],
    guild_settings: Option<&db::settings::GuildSettingsRow>,
    fallback_channel: Option<serenity::GenericChannelId>,
) {
    let announce_enabled = guild_settings
        .map(|s| s.level_up_announcements)
        .unwrap_or(true);
    if !announce_enabled {
        return;
    }

    let dest = guild_settings
        .and_then(|s| s.resolve_opt_u64(s.level_up_channel_id, "level_up_channel_id", None))
        .and_then(std::num::NonZeroU64::new)
        .map(|nz| ChannelId::new(nz.get()).widen())
        .or(fallback_channel);
    let Some(dest_ch) = dest else {
        return;
    };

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
    let mut children = vec![section_thumb(
        vec![
            format!("### ✨ Level Up, <@{}>!", user_id.get()),
            format!(
                "Way to go, **{display_name}**! You just hit **Level {new_level}** (`{total_xp_str} XP` total)."
            ),
        ],
        avatar_url,
        Some("Member avatar".into()),
    )];
    if !unlocked_rewards.is_empty() {
        children.push(divider());
        children.push(text(unlocked_rewards.join("\n")));
    }

    let payload = v2_channel_message(
        vec![container(Color::GOLD, children)],
        CreateAllowedMentions::new().users(vec![user_id]),
    );
    if let Err(err) = dest_ch.send_message(http, payload).await {
        warn!(
            channel_id = dest_ch.get(),
            user_id = user_id.get(),
            error = %err,
            "Could not send passive XP level-up announcement"
        );
    }
}

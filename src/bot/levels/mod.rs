mod admin;
mod exclusions;
mod leaderboard;
mod reactions;
mod rewards;
mod voice;

pub use admin::xp;
pub use leaderboard::leaderboard;
pub use reactions::on_reaction_add;
pub use rewards::format_with_commas;
pub(crate) use rewards::grant_level_rewards_with_handles;
pub use voice::{clear_voice_session, on_voice_state_update, spawn_voice_xp_tick_task};

use std::time::{Duration, Instant};

use chrono::Utc;
use poise::serenity_prelude as serenity;
use rand::Rng;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, CreateMessage, GuildId, Member, Message, MessageType,
};
use tracing::warn;

use crate::bot::busy::{
    BusyMode, ChannelBusyLevel, channel_busy_level_from_settings, react_emoji_silent,
    send_ephemeral_with_share, spawn_auto_delete, try_claim_busy_notice_slot,
};
use crate::bot::ui::{
    button_row, container, divider, section_thumb, send_v2_deferred, text, v2_channel_message,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

fn roll_xp_range(min_xp: i64, max_xp: i64) -> i64 {
    let low = min_xp.max(0);
    let high = max_xp.max(low);
    if high == 0 {
        return 0;
    }
    let mut rng = rand::rng();
    rng.random_range(low..=high)
}

/// Render an ASCII/Unicode progress bar for embeds (e.g. `██████░░░░ 60%`).
pub fn render_progress_bar(current: i64, total: i64, width: usize) -> String {
    let safe_total = total.max(1) as f64;
    let ratio = (current.clamp(0, total.max(1)) as f64 / safe_total).clamp(0.0, 1.0);
    let filled = (ratio * width as f64).round() as usize;
    let empty = width.saturating_sub(filled);
    let pct = (ratio * 100.0).round() as u32;
    format!("`{}{}` {pct}%", "█".repeat(filled), "░".repeat(empty))
}

/// Award XP on non-bot regular messages outside `#waiting-room` and excluded channels/categories
/// (60-second per-user cooldown).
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
    let Some(guild_id) = message.guild_id else {
        return;
    };
    let gid = guild_id.get();
    if !state.is_guild_allowed(gid) {
        return;
    }
    let gcfg = state.guild_config(gid).await;
    if gcfg.approval_waiting_room_channel_id == Some(message.channel_id.get()) {
        return;
    }

    // Fast-path in-memory cooldown BEFORE any database queries (`get_inquiry_by_thread`,
    // `get_xp_settings`, `get_guild_settings`).
    let uid = message.author.id.get();
    let now_inst = Instant::now();
    if state.is_xp_cooldown_active(gid, uid, now_inst) {
        return;
    }

    // Automatically skip private Ask-a-Mod inquiry threads so sensitive mod conversations
    // never get interrupted by chat XP or level-up cards (only query DB for threads).
    let maybe_thread = ctx.cache.guild(guild_id).is_none_or(|g| {
        !g.viewable_channels
            .contains_key(&ChannelId::new(message.channel_id.get()))
    });
    if maybe_thread
        && db::ask_mod::get_inquiry_by_thread(&state.pool, guild_id.get(), message.channel_id.get())
            .await
            .ok()
            .flatten()
            .is_some()
    {
        return;
    }

    let xp_cfg = db::xp_ledger::get_xp_settings(&state.pool, guild_id.get())
        .await
        .unwrap_or_else(|_| db::xp_ledger::XpSettingsRow::defaults_for(guild_id.get()));
    if !xp_cfg.message_xp_enabled || xp_cfg.message_xp_max <= 0 {
        return;
    }
    if xp_cfg.message_min_length > 0
        && (message.content.trim().chars().count() as i64) < xp_cfg.message_min_length
    {
        return;
    }

    let cooldown_secs = xp_cfg.message_cooldown_seconds.max(1) as u64;
    let cooldown_dur = Duration::from_secs(cooldown_secs);

    let settings = db::settings::get_guild_settings(&state.pool, guild_id.get())
        .await
        .ok()
        .flatten();
    if exclusions::is_channel_xp_excluded_async(
        &ctx.http,
        &ctx.cache,
        guild_id,
        message.channel_id,
        settings.as_ref(),
    )
    .await
    {
        return;
    }

    // Prefer `message.member` (live gateway payload) before guild member cache; fail closed when
    // `excluded_roles` is non-empty and member roles cannot be resolved.
    let member_role_ids_opt: Option<Vec<u64>> = message
        .member
        .as_ref()
        .map(|m| m.roles.iter().map(|r| r.get()).collect())
        .or_else(|| {
            ctx.cache.guild(guild_id).and_then(|g| {
                g.members
                    .get(&message.author.id)
                    .map(|m| m.roles.iter().map(|r| r.get()).collect())
            })
        });
    let excluded_roles = xp_cfg.excluded_roles();
    let member_role_ids = match member_role_ids_opt {
        Some(roles) => {
            if roles.iter().any(|rid| excluded_roles.contains(rid)) {
                return;
            }
            roles
        }
        None => {
            if !excluded_roles.is_empty() {
                return;
            }
            Vec::new()
        }
    };

    // Fail-closed GDPR opt-out enforcement: skip XP tracking when the user has opted out.
    if state.is_privacy_restricted(gid, uid, "xp_tracking").await {
        return;
    }

    let multipliers = db::xp_ledger::list_role_multipliers(&state.pool, guild_id.get())
        .await
        .unwrap_or_default();
    let mult = db::xp_ledger::effective_multiplier_for_roles(&multipliers, &member_role_ids);
    let base_xp = roll_xp_range(xp_cfg.message_xp_min, xp_cfg.message_xp_max);
    let xp_gain = db::xp_ledger::apply_multiplier(base_xp, mult);
    if xp_gain <= 0 {
        return;
    }

    let idem_key = format!("message:{}:{}:{}", guild_id.get(), uid, message.id.get());
    let outcome = match db::xp_ledger::award_passive_xp(
        &state.pool,
        &db::xp_ledger::PassiveXpAwardInput {
            guild_id: guild_id.get(),
            user_id: uid,
            source: db::xp_ledger::XpSource::Message,
            amount: xp_gain,
            daily_cap: xp_cfg.message_daily_cap,
            cooldown_seconds: Some(xp_cfg.message_cooldown_seconds),
            reason: "Chat message XP",
            idempotency_key: Some(&idem_key),
            now: Utc::now(),
        },
    )
    .await
    {
        Ok(o) => o,
        Err(err) => {
            warn!(user_id = uid, error = %err, "Failed to award message XP");
            return;
        }
    };

    if outcome.awarded {
        state.record_xp_cooldown(gid, uid, now_inst, cooldown_dur);
    }

    if !outcome.leveled_up() {
        return;
    }

    // Grant milestone role rewards & bonus coins even when level-up chat announcements are off.
    let unlocked_rewards = rewards::grant_level_rewards(
        ctx,
        guild_id,
        message.author.id,
        outcome.old_level,
        outcome.new_level,
        state,
    )
    .await;

    if !gcfg.level_up_announcements {
        return;
    }

    let configured_channel = gcfg
        .level_up_channel_id
        .and_then(std::num::NonZeroU64::new)
        .filter(|nz| crate::bot::channel_belongs_to_guild(&ctx.cache, gid, nz.get()))
        .map(|nz| ChannelId::new(nz.get()).widen());
    let overflow_only = gcfg.level_up_overflow_only;
    let busy_mode = BusyMode::from_str_lossy(&gcfg.busy_mode);
    let effective_overflow_only = overflow_only && busy_mode != BusyMode::Off;
    let busy_level = channel_busy_level_from_settings(
        state,
        &ctx.cache,
        guild_id,
        message.channel_id,
        settings.as_ref(),
    );

    // Prefer guild nickname (which includes pronouns) & server avatar.
    let (display_name, avatar_url) = ctx
        .cache
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&message.author.id)
                .map(|m| (m.display_name().to_string(), m.face()))
        })
        .unwrap_or_else(|| {
            (
                message.author.display_name().to_string(),
                message.author.face(),
            )
        });

    let total_xp_str = format_with_commas(outcome.total_xp);
    let build_card = |with_ping: bool| {
        let heading = if with_ping {
            format!("### ✨ Level Up, <@{uid}>!")
        } else {
            "### ✨ Level Up!".to_string()
        };
        let mut children = vec![section_thumb(
            vec![
                heading,
                format!(
                    "Way to go, **{display_name}**! You just hit **Level {}** (`{total_xp_str} XP` total).",
                    outcome.new_level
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
        format!(
            "✨ **{display_name}** just hit **Level {}**!{reward_tail}",
            outcome.new_level
        )
    };

    // Dedicated level-up channel mode (when Adaptive Overflow is off or Busy-Awareness is off).
    if let Some(dest) = configured_channel
        && !effective_overflow_only
    {
        let same_channel = dest == message.channel_id;
        let mentions = if same_channel {
            CreateAllowedMentions::new()
        } else {
            CreateAllowedMentions::new().users(vec![message.author.id])
        };
        let msg = v2_channel_message(build_card(!same_channel), mentions);
        match dest.send_message(&ctx.http, msg).await {
            Ok(_) => return,
            Err(err) => {
                warn!(channel_id = dest.get(), error = %err, "Could not send level-up announcement to dedicated channel");
                if same_channel {
                    return;
                }
                // Fall through to busy-aware handling in `message.channel_id`.
            }
        }
    }

    match busy_level {
        ChannelBusyLevel::Quiet => {
            if let Err(err) = message
                .channel_id
                .send_message(
                    &ctx.http,
                    v2_channel_message(build_card(false), CreateAllowedMentions::new()),
                )
                .await
            {
                warn!(channel_id = message.channel_id.get(), error = %err, "Could not send level-up announcement");
            }
        }
        ChannelBusyLevel::Busy => {
            if has_rewards || try_claim_busy_notice_slot(state, message.channel_id.get()) {
                let ttl = if has_rewards || outcome.new_level % 5 == 0 {
                    60
                } else {
                    30
                };
                if let Ok(sent) = message
                    .channel_id
                    .send_message(
                        &ctx.http,
                        CreateMessage::new()
                            .content(compact_toast())
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await
                {
                    spawn_auto_delete(ctx.http.clone(), state.shutdown.clone(), sent, ttl);
                }
            } else {
                react_emoji_silent(&ctx.http, message, "🎉").await;
            }
            if effective_overflow_only
                && has_rewards
                && let Some(dest) = configured_channel
                && dest != message.channel_id
                && let Err(err) = dest
                    .send_message(
                        &ctx.http,
                        v2_channel_message(
                            build_card(true),
                            CreateAllowedMentions::new().users(vec![message.author.id]),
                        ),
                    )
                    .await
            {
                warn!(channel_id = dest.get(), error = %err, "Could not send level-up reward overflow card");
            }
        }
        ChannelBusyLevel::VeryBusy => {
            react_emoji_silent(&ctx.http, message, "🎉").await;
            let mut overflow_sent = false;
            if effective_overflow_only
                && let Some(dest) = configured_channel
                && dest != message.channel_id
            {
                match dest
                    .send_message(
                        &ctx.http,
                        v2_channel_message(
                            build_card(true),
                            CreateAllowedMentions::new().users(vec![message.author.id]),
                        ),
                    )
                    .await
                {
                    Ok(_) => overflow_sent = true,
                    Err(err) => {
                        warn!(channel_id = dest.get(), error = %err, "Could not send VeryBusy level-up overflow card");
                    }
                }
            }
            if !overflow_sent
                && has_rewards
                && let Ok(sent) = message
                    .channel_id
                    .send_message(
                        &ctx.http,
                        CreateMessage::new()
                            .content(compact_toast())
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await
            {
                spawn_auto_delete(ctx.http.clone(), state.shutdown.clone(), sent, 30);
            }
        }
    }
}

/// GDPR-filtered XP gap to the next non-restricted member ranked directly ahead of `user_id`.
pub async fn get_public_xp_gap_to_next_rank(
    pool: &sqlx::PgPool,
    user_id: u64,
    guild_id: u64,
    privacy_scope_key: &str,
    public_rank: i64,
    user_xp: i64,
) -> sqlx::Result<Option<(i64, i64)>> {
    if public_rank <= 1 || user_xp <= 0 {
        return Ok(None);
    }
    let ahead: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT u.xp
        FROM users u
        WHERE u.guild_id = $1
          AND u.xp > 0
          AND (u.xp > $2 OR (u.xp = $2 AND u.user_id < $3))
          AND NOT EXISTS (
              SELECT 1 FROM processing_restrictions pr
              WHERE pr.scope_key = $4
                AND pr.user_id = u.user_id
                AND pr.restriction_type = 'xp_tracking'
                AND pr.lifted_at IS NULL
          )
        ORDER BY u.xp ASC, u.user_id DESC
        LIMIT 1
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_xp)
    .bind(user_id as i64)
    .bind(privacy_scope_key)
    .fetch_optional(pool)
    .await?;
    Ok(ahead.map(|(ahead_xp,)| (public_rank - 1, (ahead_xp - user_xp).max(1))))
}

/// Shared rank card renderer used by `/rank` and the `✨ Check Rank` user context menu.
pub(crate) async fn show_rank_for_member(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    member: Option<Member>,
    ephemeral: bool,
) -> Result<(), BotError> {
    if let Some(ref m) = member
        && m.user.bot()
    {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots don't earn XP or levels!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    if ephemeral {
        ctx.defer_ephemeral().await?;
    } else {
        ctx.defer().await?;
    }

    let (target_id, display_name, avatar_url) = match &member {
        Some(m) => (m.user.id.get(), m.display_name().to_string(), m.face()),
        None => match ctx.author_member().await {
            Some(m) => (m.user.id.get(), m.display_name().to_string(), m.face()),
            None => (
                ctx.author().id.get(),
                ctx.author().display_name().to_string(),
                ctx.author().face(),
            ),
        },
    };

    let is_self = target_id == ctx.author().id.get();
    let xp_opted_out = ctx
        .data()
        .is_privacy_restricted(guild_id.get(), target_id, "xp_tracking")
        .await;

    // Never expose stats, opt-out status, or a Share button when looking up another member
    // who has an active GDPR `xp_tracking` restriction.
    if !is_self && xp_opted_out {
        let card = container(
            Color::from_rgb(99, 102, 241),
            vec![text(format!(
                "## ✨ {display_name}'s Rank\nRank information isn't available for this member."
            ))],
        );
        send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    let state = ctx.data();
    let gcfg = state.guild_config(guild_id.get()).await;
    let privacy_scope_key = gcfg.privacy_scope_key.as_str();
    let pool = &state.pool;
    let now = Utc::now();
    let xp = db::levels::get_user(pool, target_id, guild_id.get())
        .await?
        .map(|p| p.xp)
        .unwrap_or(0);
    let server_rank = db::xp_ledger::get_public_user_rank_window(
        pool,
        target_id,
        guild_id.get(),
        privacy_scope_key,
        db::xp_ledger::XpLeaderboardWindow::AllTime,
        now,
    )
    .await?
    .map(|(r, _)| r);
    let total_ranked = db::xp_ledger::count_public_ranked_users_window(
        pool,
        guild_id.get(),
        privacy_scope_key,
        db::xp_ledger::XpLeaderboardWindow::AllTime,
        now,
    )
    .await?;
    let next_gap = match server_rank {
        Some(rank) => get_public_xp_gap_to_next_rank(
            pool,
            target_id,
            guild_id.get(),
            privacy_scope_key,
            rank,
            xp,
        )
        .await
        .ok()
        .flatten(),
        None => None,
    };
    let msg_count = db::activity::get_message_count(pool, guild_id.get(), target_id)
        .await
        .unwrap_or(0);
    let rewards = db::levels::list_level_role_rewards(pool, guild_id.get())
        .await
        .unwrap_or_default();

    let rank_str = match server_rank {
        Some(r) if total_ranked > 0 => format!("#{r} of {}", format_with_commas(total_ranked)),
        Some(r) => format!("#{r}"),
        None => "Unranked".to_string(),
    };

    let (level, into_level, needed) = db::levels::level_progress(xp);
    let remaining = (needed - into_level).max(0);
    let bar = render_progress_bar(into_level, needed, 16);

    let gap_note = match (server_rank, next_gap) {
        (Some(1), _) => " · 👑 Leading the server!".to_string(),
        (_, Some((ahead_rank, gap))) => {
            format!(
                " · **{} XP** behind **#{ahead_rank}**",
                format_with_commas(gap)
            )
        }
        _ => String::new(),
    };

    let next_reward = rewards.into_iter().find(|r| r.level > level);
    let xp_cfg = db::xp_ledger::get_xp_settings(pool, guild_id.get())
        .await
        .unwrap_or_else(|_| db::xp_ledger::XpSettingsRow::defaults_for(guild_id.get()));
    let multipliers = db::xp_ledger::list_role_multipliers(pool, guild_id.get())
        .await
        .unwrap_or_default();
    let target_roles: Vec<u64> = ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&serenity::UserId::new(target_id))
                .map(|m| m.roles.iter().map(|r| r.get()).collect())
        })
        .unwrap_or_default();
    let active_mult = db::xp_ledger::effective_multiplier_for_roles(&multipliers, &target_roles);
    let mult_badge = if (active_mult - 1.0).abs() > 0.001 {
        format!(" · ⚡ **{active_mult:.2}x** role boost")
    } else {
        String::new()
    };
    let header_lines = vec![
        format!("## ✨ {display_name}'s Rank"),
        format!(
            "🏆 **Rank {rank_str}** · **Level {level}** · `{} Total XP`{gap_note}{mult_badge}",
            format_with_commas(xp)
        ),
    ];
    let progress_line = format!(
        "**Progress to Level {}**\n{bar}\n`{} / {} XP` *({} XP to go)*",
        level + 1,
        format_with_commas(into_level),
        format_with_commas(needed),
        format_with_commas(remaining)
    );
    let bot_id = ctx.framework().bot_id();
    let milestone_line = next_reward.map(|nr| {
        let bonus = if nr.bonus_coins > 0 {
            format!(" + **{}c**", format_with_commas(nr.bonus_coins))
        } else {
            String::new()
        };
        let role_invalid = from_db_id(nr.role_id).is_none_or(|nz| {
            let rid = serenity::RoleId::new(nz.get());
            ctx.cache().guild(guild_id).is_some_and(|g| {
                let Some(role) = g.roles.get(&rid) else {
                    return true;
                };
                if role.id.get() == guild_id.get() || role.managed() {
                    return true;
                }
                g.members.get(&bot_id).is_some_and(|bm| {
                    let bot_top = bm
                        .roles
                        .iter()
                        .filter_map(|r| {
                            g.roles
                                .get(r)
                                .map(|rl| (rl.position, std::cmp::Reverse(rl.id.get())))
                        })
                        .max()
                        .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)));
                    bot_top <= (role.position, std::cmp::Reverse(role.id.get()))
                })
            })
        });
        let role_warn = if role_invalid {
            " *(⚠️ role currently unavailable)*"
        } else {
            ""
        };
        format!(
            "🎁 **Next Milestone:** Level **{}** unlocks <@&{}>{bonus}{role_warn}",
            nr.level, nr.role_id
        )
    });
    let mut earn_ways = Vec::new();
    if xp_cfg.message_xp_enabled {
        earn_ways.push(format!(
            "chatting ({}–{} XP)",
            xp_cfg.message_xp_min, xp_cfg.message_xp_max
        ));
    }
    if xp_cfg.reaction_xp_enabled {
        earn_ways.push("reacting".to_string());
    }
    if xp_cfg.voice_xp_enabled {
        earn_ways.push("voice channels".to_string());
    }
    let earn_hint = if earn_ways.is_empty() {
        "Passive XP earning is currently paused".to_string()
    } else {
        format!("Earn XP by {}", earn_ways.join(", "))
    };
    let base_footer = if xp_opted_out && ephemeral {
        format!(
            "-# 💬 {} {} · 🔒 XP tracking is paused via `/privacy opt-out`",
            format_with_commas(msg_count),
            if msg_count == 1 {
                "message"
            } else {
                "messages"
            }
        )
    } else {
        format!(
            "-# 💬 {} {} · {earn_hint}",
            format_with_commas(msg_count),
            if msg_count == 1 {
                "message"
            } else {
                "messages"
            }
        )
    };

    if ephemeral && !xp_opted_out {
        send_ephemeral_with_share(ctx, "Share in Chat", |share_btn, shared_by| {
            let mut children = vec![
                section_thumb(
                    header_lines.clone(),
                    avatar_url.clone(),
                    Some("Member avatar".into()),
                ),
                divider(),
                text(progress_line.clone()),
            ];
            if let Some(ref line) = milestone_line {
                children.push(text(line.clone()));
            }
            children.push(divider());
            children.push(text(match shared_by {
                Some(who) => format!("{base_footer}\n{who}"),
                None => base_footer.clone(),
            }));
            if let Some(btn) = share_btn {
                children.push(divider());
                children.push(button_row(vec![btn]));
            }
            vec![container(Color::from_rgb(99, 102, 241), children)]
        })
        .await?;
    } else {
        let mut children = vec![
            section_thumb(header_lines, avatar_url, Some("Member avatar".into())),
            divider(),
            text(progress_line),
        ];
        if let Some(line) = milestone_line {
            children.push(text(line));
        }
        children.push(divider());
        children.push(text(base_footer));
        let card = container(Color::from_rgb(99, 102, 241), children);
        send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
    }
    Ok(())
}

/// Check your (or someone else's) level, rank, and XP (private to you, with a Share button)
#[poise::command(slash_command, guild_only)]
pub async fn rank(
    ctx: BotContext<'_>,
    #[description = "Member to check (leave blank for yourself)"] member: Option<Member>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    show_rank_for_member(ctx, guild_id, member, true).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_progress_bar_cleanly() {
        assert_eq!(render_progress_bar(0, 100, 10), "`░░░░░░░░░░` 0%");
        assert_eq!(render_progress_bar(50, 100, 10), "`█████░░░░░` 50%");
        assert_eq!(render_progress_bar(100, 100, 10), "`██████████` 100%");
    }

    #[test]
    fn formats_numbers_with_commas() {
        assert_eq!(format_with_commas(0), "0");
        assert_eq!(format_with_commas(999), "999");
        assert_eq!(format_with_commas(1000), "1,000");
        assert_eq!(format_with_commas(12450), "12,450");
        assert_eq!(format_with_commas(-1234567), "-1,234,567");
    }
}

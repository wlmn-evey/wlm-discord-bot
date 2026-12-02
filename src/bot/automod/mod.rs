pub mod engine;

use std::time::Duration;

use chrono::{DateTime, Utc};
use poise::serenity_prelude as serenity;
use serenity::{
    Color, CreateAllowedMentions, EditMember, GuildId, Member, Message, Timestamp, UserId,
};
use tracing::{info, warn};

use crate::bot::moderation::{
    ModLogCard, is_staff_moderator, member_is_staff_moderator, resolve_dm_privacy_url,
    send_mod_log_v2,
};
use crate::bot::ui::{
    container, divider, safe_v2_text, send_v2_deferred, text, v2_channel_message,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::automod::{self, EscalationTrackPreview};
use crate::serde_snowflake::truncate_chars;
use crate::state::AppState;

use engine::{MessageEvalContext, RuleMatch, evaluate_rules};

pub const JOB_RAID_MODE_EXPIRY: &str = "raid_mode_expiry";

fn format_discord_ts(iso: &str) -> String {
    DateTime::parse_from_rfc3339(iso)
        .map(|dt| format!("<t:{}:f> (<t:{}:R>)", dt.timestamp(), dt.timestamp()))
        .unwrap_or_else(|_| iso.to_string())
}

async fn send_automod_dm(
    http: &serenity::Http,
    user_id: UserId,
    guild_name: &str,
    hit: &RuleMatch,
    applied_summary: &str,
    escalation: Option<&EscalationTrackPreview>,
    public_dsr_url: Option<&str>,
) -> bool {
    let is_enforce = hit.tier == "enforce";
    let (color, title) = if is_enforce {
        (
            Color::DARK_ORANGE,
            format!("🛡️ Automated Moderation Notice from {guild_name}"),
        )
    } else {
        (Color::GOLD, format!("💬 Message Removed in {guild_name}"))
    };

    let mut body = format!("**Rule:** {}\n**Action:** {applied_summary}", hit.rule_name);
    if let Some(esc) = escalation
        && let Some(ref next) = esc.next_tier
    {
        body.push_str(&format!(
            "\n**Next Escalation Step:** {} (`{}` at score {:.1}; your current {} score is {:.1})",
            next.label, next.recommended_action, next.severity_threshold, esc.track, esc.score
        ));
    }
    if is_enforce {
        body.push_str("\n\nIf you believe this was a mistake, you can request a staff review with `/appeal submit`.");
    }

    let mut children = vec![
        text(format!("## {title}")),
        divider(),
        text(safe_v2_text(&body, 1_500)),
    ];
    if is_enforce
        && matches!(hit.action.as_str(), "timeout" | "kick" | "ban")
        && let Some(pointer) = db::privacy::build_privacy_rights_pointer(public_dsr_url)
    {
        children.push(divider());
        children.push(text(safe_v2_text(&pointer, 600)));
    }

    let Ok(dm) = user_id.create_dm_channel(http).await else {
        return false;
    };
    dm.id
        .widen()
        .send_message(
            http,
            v2_channel_message(
                vec![container(color, children)],
                CreateAllowedMentions::new(),
            ),
        )
        .await
        .is_ok()
}

/// Evaluate an incoming Discord guild message against enabled automod rules.
/// Returns `true` if the message was deleted by a `soft` or `enforce` rule so downstream handlers
/// (XP, activity) can skip it.
pub async fn on_message(ctx: &serenity::Context, msg: &Message, state: &AppState) -> bool {
    if msg.author.bot() {
        return false;
    }
    let Some(guild_id) = msg.guild_id else {
        return false;
    };
    if state.config.guild_id != Some(guild_id.get()) {
        return false;
    }

    let gid = guild_id.get();
    let uid = msg.author.id.get();

    // Never automod bot owners, guild owner, or staff moderators/admins.
    if state.config.bot_owner_ids.contains(&uid) {
        return false;
    }
    let (is_staff, role_ids, guild_name, bot_can_act_on_target) = ctx
        .cache
        .guild(guild_id)
        .map(|g| {
            let bot_uid = ctx.cache.current_user().id;
            let member = g.members.get(&msg.author.id);
            let staff = member.is_some_and(|m| {
                g.owner_id == m.user.id || member_is_staff_moderator(&ctx.cache, guild_id, m, state)
            });
            let roles: Vec<u64> = member
                .map(|m| m.roles.iter().map(|r| r.get()).collect())
                .unwrap_or_default();
            let bot_above = match (g.members.get(&bot_uid), member) {
                (Some(bm), Some(tm)) if g.owner_id != tm.user.id => {
                    let bot_top = bm
                        .roles
                        .iter()
                        .filter_map(|r| g.roles.get(r).map(|role| role.position))
                        .max()
                        .unwrap_or(-1);
                    let target_top = tm
                        .roles
                        .iter()
                        .filter_map(|r| g.roles.get(r).map(|role| role.position))
                        .max()
                        .unwrap_or(-1);
                    bot_top > target_top
                }
                _ => false,
            };
            (staff, roles, g.name.to_string(), bot_above)
        })
        .unwrap_or((false, vec![], "the server".to_string(), false));

    if is_staff {
        return false;
    }

    let rules = match automod::list_enabled_rules(&state.pool, gid).await {
        Ok(r) if !r.is_empty() => r,
        _ => return false,
    };

    let has_spam_rule = rules.iter().any(|r| r.rule_type == "spam_rate");
    let spam_counter = |window_secs: u64| -> usize {
        if has_spam_rule {
            state.record_automod_spam_sample(gid, uid, window_secs)
        } else {
            1
        }
    };

    let mention_count = (msg.mentions.len() as usize)
        + (msg.mention_roles.len() as usize)
        + usize::from(msg.mention_everyone());
    let hit = {
        let eval_ctx = MessageEvalContext {
            raw_content: &msg.content,
            mention_count,
            channel_id: Some(msg.channel_id.get()),
            role_ids: &role_ids,
            spam_window_counts: &spam_counter,
        };
        let (_norm, hits) = evaluate_rules(&rules, &eval_ctx);
        hits.into_iter().next()
    };
    let Some(hit) = hit else {
        return false;
    };

    let _ = automod::record_rule_hit(&state.pool, hit.rule_id).await;
    let snippet = truncate_chars(msg.content.trim(), 300);

    match hit.tier.as_str() {
        "shadow" => {
            let card = ModLogCard::new(
                format!("👁️ Automod Shadow Hit · {}", hit.rule_name),
                Color::from_rgb(148, 163, 184),
            )
            .field("Member", format!("<@{uid}> (`{uid}`)"))
            .field("Channel", format!("<#{}>", msg.channel_id.get()))
            .field(
                "Rule Type",
                format!("`{}` (shadow mode — no action taken)", hit.rule_type),
            )
            .field("Match", &hit.matched_detail)
            .block(
                "Message Excerpt",
                if snippet.is_empty() {
                    "[empty]"
                } else {
                    &snippet
                },
            );
            send_mod_log_v2(&ctx.http, state, guild_id, card).await;
            false
        }
        "soft" => {
            let deleted = msg
                .delete(
                    &ctx.http,
                    Some(&format!("Automod (soft): {}", hit.rule_name)),
                )
                .await
                .is_ok();
            let dm_ok = send_automod_dm(
                &ctx.http,
                msg.author.id,
                &guild_name,
                &hit,
                "Message deleted (soft reminder — no formal moderation strike recorded)",
                None,
                None,
            )
            .await;
            let card = ModLogCard::new(
                format!("🧹 Automod Soft Action · {}", hit.rule_name),
                Color::GOLD,
            )
            .field("Member", format!("<@{uid}> (`{uid}`)"))
            .field("Channel", format!("<#{}>", msg.channel_id.get()))
            .field("Match", &hit.matched_detail)
            .field(
                "Result",
                format!(
                    "{} · {}",
                    if deleted { "Deleted" } else { "Delete failed" },
                    if dm_ok { "DM sent" } else { "DMs closed" }
                ),
            )
            .block(
                "Message Excerpt",
                if snippet.is_empty() {
                    "[empty]"
                } else {
                    &snippet
                },
            );
            send_mod_log_v2(&ctx.http, state, guild_id, card).await;
            deleted
        }
        _ => {
            // `enforce` tier: delete message, record case, apply Discord action (fail-closed hierarchy), DM with escalation info
            let deleted = msg
                .delete(
                    &ctx.http,
                    Some(&format!("Automod (enforce): {}", hit.rule_name)),
                )
                .await
                .is_ok();
            let log_action = match hit.action.as_str() {
                "timeout" => "timeout",
                "kick" => "kick",
                "ban" => "ban",
                _ => "warn_yellow",
            };
            let audit_reason = format!("Automod [{}]: {}", hit.rule_name, hit.matched_detail);
            let case_id = db::moderation::record_case(
                &state.pool,
                gid,
                log_action,
                Some(uid),
                Some(msg.channel_id.get()),
                0,
                &audit_reason,
                &hit.track,
                db::moderation::default_severity_weight(log_action),
                hit.action_duration_minutes,
            )
            .await
            .ok();

            let applied_summary = if !bot_can_act_on_target && log_action != "warn_yellow" {
                "Message deleted & case logged (skipped Discord punishment due to role hierarchy)"
                    .to_string()
            } else {
                match log_action {
                    "timeout" => {
                        let mins = hit.action_duration_minutes.unwrap_or(10).clamp(1, 40_320);
                        let until = Utc::now() + chrono::Duration::minutes(mins);
                        if let Ok(ts) = Timestamp::from_unix_timestamp(until.timestamp()) {
                            match guild_id
                                .edit_member(
                                    &ctx.http,
                                    msg.author.id,
                                    EditMember::new()
                                        .disable_communication_until(ts)
                                        .audit_log_reason(&audit_reason),
                                )
                                .await
                            {
                                Ok(_) => {
                                    format!("Message deleted & timed out for {mins} minute(s)")
                                }
                                Err(err) => {
                                    warn!(user_id = uid, error = %err, "Automod timeout failed");
                                    "Message deleted & case logged (timeout API failed)".to_string()
                                }
                            }
                        } else {
                            "Message deleted & case logged".to_string()
                        }
                    }
                    "kick" => match guild_id
                        .kick(&ctx.http, msg.author.id, Some(&audit_reason))
                        .await
                    {
                        Ok(()) => "Message deleted & kicked from the server".to_string(),
                        Err(err) => {
                            warn!(user_id = uid, error = %err, "Automod kick failed");
                            "Message deleted & case logged (kick API failed)".to_string()
                        }
                    },
                    "ban" => match guild_id
                        .ban(&ctx.http, msg.author.id, 0, Some(&audit_reason))
                        .await
                    {
                        Ok(()) => "Message deleted & banned from the server".to_string(),
                        Err(err) => {
                            warn!(user_id = uid, error = %err, "Automod ban failed");
                            "Message deleted & case logged (ban API failed)".to_string()
                        }
                    },
                    _ => "Message deleted & formal warning recorded".to_string(),
                }
            };

            let escalation = automod::compute_escalation_preview(&state.pool, gid, uid, &hit.track)
                .await
                .ok();
            let privacy_url = resolve_dm_privacy_url(state, gid).await;
            let dm_ok = send_automod_dm(
                &ctx.http,
                msg.author.id,
                &guild_name,
                &hit,
                &applied_summary,
                escalation.as_ref(),
                privacy_url.as_deref(),
            )
            .await;

            let mut card = ModLogCard::new(
                format!("🚨 Automod Enforced · {}", hit.rule_name),
                Color::DARK_RED,
            )
            .field("Member", format!("<@{uid}> (`{uid}`)"))
            .field("Channel", format!("<#{}>", msg.channel_id.get()))
            .field("Match", &hit.matched_detail)
            .field("Action", &applied_summary)
            .field("DM Notice", if dm_ok { "Sent" } else { "DMs closed" });
            if let Some(cid) = case_id {
                card = card.field("Case", format!("#{cid}"));
            }
            if let Some(ref esc) = escalation {
                card = card.field(
                    "Advisory Escalation",
                    format!(
                        "{} score: {:.1} ({} infractions)",
                        esc.track, esc.score, esc.infraction_count
                    ),
                );
            }
            card = card.block(
                "Message Excerpt",
                if snippet.is_empty() {
                    "[empty]"
                } else {
                    &snippet
                },
            );
            send_mod_log_v2(&ctx.http, state, guild_id, card).await;
            deleted
        }
    }
}

/// Post a `#mod-log` join alert when a member joins while Raid Mode is active.
pub async fn on_member_join_raid_check(ctx: &serenity::Context, member: &Member, state: &AppState) {
    let gid = member.guild_id.get();
    if state.config.guild_id != Some(gid) {
        return;
    }
    let Ok(raid) = automod::get_raid_mode(&state.pool, gid).await else {
        return;
    };
    if !raid.active || !raid.alert_on_join {
        return;
    }
    let uid = member.user.id.get();
    let created_unix = member.user.id.created_at().unix_timestamp();
    let card = ModLogCard::new("🚨 Raid Mode Join Alert", Color::DARK_RED)
        .field("Member", format!("<@{uid}> (`{uid}`)"))
        .field(
            "Account Created",
            format!("<t:{created_unix}:f> (<t:{created_unix}:R>)"),
        )
        .field(
            "Raid Mode Expires",
            raid.expires_at
                .as_deref()
                .map(format_discord_ts)
                .unwrap_or_else(|| "Manual".to_string()),
        );
    send_mod_log_v2(&ctx.http, state, member.guild_id, card).await;
}

/// Toggle or check server emergency Raid Mode (`/raidmode on|off|status`).
#[poise::command(
    slash_command,
    guild_only,
    subcommands("on", "off", "status"),
    subcommand_required
)]
pub async fn raidmode(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Activate timed emergency Raid Mode with join alerts and auto-expiry.
#[poise::command(slash_command)]
pub async fn on(
    ctx: BotContext<'_>,
    #[description = "How many minutes Raid Mode should stay active (5–360, default: 30)"]
    #[min = 5]
    #[max = 360]
    duration_minutes: Option<i64>,
    #[description = "Why Raid Mode is being activated"]
    #[max_length = 300]
    reason: Option<String>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    if !is_staff_moderator(ctx).await {
        ctx.say("Only server moderators and administrators can control Raid Mode.")
            .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    let mins = duration_minutes.unwrap_or(30);
    let actor = ctx.author().id.get();

    let updated = match automod::activate_raid_mode(
        &state.pool,
        guild_id.get(),
        actor,
        mins,
        reason.as_deref(),
        0,
        true,
    )
    .await
    {
        Ok(r) => r,
        Err(err) => {
            ctx.say(format!("⚠️ {err}")).await?;
            return Ok(());
        }
    };

    let _ = db::moderation::record_action(
        &state.pool,
        guild_id.get(),
        "raid_mode_on",
        None,
        Some(ctx.channel_id().get()),
        actor,
        &format!(
            "Activated Raid Mode for {mins}m: {}",
            updated.reason.as_deref().unwrap_or("Emergency protection")
        ),
    )
    .await;

    let expires_label = updated
        .expires_at
        .as_deref()
        .map(format_discord_ts)
        .unwrap_or_else(|| "Unknown".to_string());
    let log_card = ModLogCard::new("🚨 Raid Mode ACTIVATED", Color::DARK_RED)
        .field("Activated By", format!("<@{actor}>"))
        .field("Auto-Expires", &expires_label)
        .field("Join Alerts", "Enabled")
        .block(
            "Reason",
            updated.reason.as_deref().unwrap_or("Emergency protection"),
        );
    send_mod_log_v2(ctx.http(), &state, guild_id, log_card).await;

    let card = container(
        Color::DARK_RED,
        vec![
            text("### 🚨 Raid Mode Activated"),
            divider(),
            text(safe_v2_text(
                &format!(
                    "Raid Mode is now **active** for **{mins} minutes** (auto-expires {expires_label}). New member joins will post alerts in `#mod-log`. Run `/raidmode off` anytime to end it early."
                ),
                1_200,
            )),
        ],
    );
    send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Deactivate Raid Mode early and return to normal operations.
#[poise::command(slash_command)]
pub async fn off(
    ctx: BotContext<'_>,
    #[description = "Optional reason for ending Raid Mode early"]
    #[max_length = 300]
    reason: Option<String>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    if !is_staff_moderator(ctx).await {
        ctx.say("Only server moderators and administrators can control Raid Mode.")
            .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    let actor = ctx.author().id.get();

    let _ = automod::deactivate_raid_mode(&state.pool, guild_id.get())
        .await
        .map_err(|e| anyhow::anyhow!(e))?;
    let note = reason.as_deref().unwrap_or("Deactivated manually by staff");
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id.get(),
        "raid_mode_off",
        None,
        Some(ctx.channel_id().get()),
        actor,
        note,
    )
    .await;

    let log_card = ModLogCard::new("✅ Raid Mode Deactivated", Color::DARK_GREEN)
        .field("Deactivated By", format!("<@{actor}>"))
        .block("Note", note);
    send_mod_log_v2(ctx.http(), &state, guild_id, log_card).await;

    ctx.say("✅ Raid Mode has been **deactivated**.").await?;
    Ok(())
}

/// Check whether Raid Mode is currently active and when it expires.
#[poise::command(slash_command)]
pub async fn status(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    if !is_staff_moderator(ctx).await {
        ctx.say("Only server moderators and administrators can check Raid Mode status.")
            .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    let raid = automod::get_raid_mode(&state.pool, guild_id.get())
        .await
        .map_err(|e| anyhow::anyhow!(e))?;

    let (color, headline, body) = if raid.active {
        let expires = raid
            .expires_at
            .as_deref()
            .map(format_discord_ts)
            .unwrap_or_else(|| "Manual".to_string());
        (
            Color::DARK_RED,
            "### 🚨 Raid Mode is ACTIVE",
            format!(
                "**Expires:** {expires}\n**Reason:** {}\n**Join Alerts:** {}",
                raid.reason.as_deref().unwrap_or("Emergency protection"),
                if raid.alert_on_join {
                    "Enabled"
                } else {
                    "Disabled"
                }
            ),
        )
    } else {
        (
            Color::DARK_GREEN,
            "### ✅ Raid Mode is Inactive",
            "Normal server operations. Run `/raidmode on` if an active raid occurs.".to_string(),
        )
    };
    let card = container(color, vec![text(headline), divider(), text(body)]);
    send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Background worker running every 30 seconds to auto-deactivate expired Raid Mode sessions.
pub fn spawn_raid_mode_expiry_task(state: AppState) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = interval.tick() => {
                    let Some(gid) = state.config.guild_id else {
                        continue;
                    };
                    let expired = match automod::expire_raid_mode_if_due(&state.pool, gid).await {
                        Ok(opt) => opt,
                        Err(err) => {
                            warn!(error = %err, "Raid mode expiry check failed");
                            continue;
                        }
                    };
                    let _ = db::jobs::record_run(&state.pool, JOB_RAID_MODE_EXPIRY).await;
                    let Some(prev) = expired else {
                        continue;
                    };
                    let _ = db::moderation::record_action(
                        &state.pool,
                        gid,
                        "raid_mode_off",
                        None,
                        None,
                        0,
                        "Raid Mode expired automatically",
                    )
                    .await;
                    if let Some(handle) = state.discord_handle().await {
                        let card = ModLogCard::new("⏳ Raid Mode Expired Automatically", Color::DARK_GREEN)
                            .block("Previous Reason", prev.reason.as_deref().unwrap_or("Emergency protection"));
                        send_mod_log_v2(&handle.http, &state, GuildId::new(gid), card).await;
                    }
                    info!(guild_id = gid, "Raid Mode expired automatically");
                }
            }
        }
    });
}

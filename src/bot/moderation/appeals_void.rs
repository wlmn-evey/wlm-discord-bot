use std::time::Duration;

use chrono::DateTime;
use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, EditMember, GuildId, Permissions, UserId};
use tracing::{info, warn};

use crate::bot::ui::{container, divider, safe_v2_text, send_v2_deferred, text};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::moderation_cases::{self, APPEAL_WINDOW_HOURS, ModCaseError};
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::auth::is_staff_moderator;
use super::ban_events::{clear_bot_ban_event, mark_bot_ban_event};
use super::mod_log::{
    ModLogCard, resolve_dm_privacy_url, send_appeal_resolution_dm_v2, send_mod_log_v2,
};
use super::removals_modals::member_has_guild_perm;

pub const JOB_TEMP_BAN_EXPIRY: &str = "temp_ban_expiry";
pub const JOB_APPEAL_TIMEOUT: &str = "appeal_timeout_sweep";

fn format_discord_ts(iso: &str) -> String {
    DateTime::parse_from_rfc3339(iso)
        .map(|dt| format!("<t:{}:f>", dt.timestamp()))
        .unwrap_or_else(|_| iso.to_string())
}

fn friendly_case_error(err: ModCaseError) -> String {
    match err {
        ModCaseError::Validation(m)
        | ModCaseError::NotFound(m)
        | ModCaseError::Forbidden(m)
        | ModCaseError::Conflict(m)
        | ModCaseError::RateLimited(m) => m,
        ModCaseError::Database(_) => {
            "Something went wrong talking to the database. Please try again in a moment."
                .to_string()
        }
    }
}

/// Best-effort reversal of an active Discord penalty (`ban`/`tempban` -> unban, `timeout` -> enable communication)
/// for a voided case or overturned appeal.
pub async fn reverse_case_discord_action(
    http: &serenity::Http,
    state: &AppState,
    guild_id: GuildId,
    action: &str,
    target_user_id: u64,
    audit_reason: &str,
) -> String {
    let target = UserId::new(target_user_id);
    match action {
        "ban" | "tempban" => {
            mark_bot_ban_event(state, guild_id.get(), target_user_id, false);
            match http.remove_ban(guild_id, target, Some(audit_reason)).await {
                Ok(()) => {
                    let _ = moderation_cases::mark_temp_ban_lifted(
                        &state.pool,
                        guild_id.get(),
                        target_user_id,
                        audit_reason,
                    )
                    .await;
                    "Unbanned in Discord".to_string()
                }
                Err(serenity::Error::Http(ref e))
                    if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
                {
                    clear_bot_ban_event(state, guild_id.get(), target_user_id, false);
                    let _ = moderation_cases::mark_temp_ban_lifted(
                        &state.pool,
                        guild_id.get(),
                        target_user_id,
                        audit_reason,
                    )
                    .await;
                    "User was already unbanned in Discord".to_string()
                }
                Err(err) => {
                    clear_bot_ban_event(state, guild_id.get(), target_user_id, false);
                    warn!(user_id = target_user_id, error = %err, "Failed to reverse ban in Discord");
                    "Could not unban automatically in Discord (check bot permissions)".to_string()
                }
            }
        }
        "timeout" => match guild_id
            .edit_member(
                http,
                target,
                EditMember::new()
                    .enable_communication()
                    .audit_log_reason(audit_reason),
            )
            .await
        {
            Ok(_) => "Timeout lifted in Discord".to_string(),
            Err(serenity::Error::Http(ref e))
                if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
            {
                "Member is no longer in the server".to_string()
            }
            Err(err) => {
                warn!(user_id = target_user_id, error = %err, "Failed to reverse timeout in Discord");
                "Could not lift timeout automatically in Discord (check bot permissions)"
                    .to_string()
            }
        },
        _ => "No active Discord penalty to reverse".to_string(),
    }
}

/// Submit or check the status of a moderation appeal.
#[poise::command(
    slash_command,
    guild_only,
    subcommands("submit", "status"),
    subcommand_required
)]
pub async fn appeal(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Submit an appeal for a moderation case on your account.
#[poise::command(slash_command)]
pub async fn submit(
    ctx: BotContext<'_>,
    #[description = "Case ID from your moderation notice or /warnings"]
    #[min = 1]
    case_id: i64,
    #[description = "Why you believe this action should be reviewed or reconsidered"]
    #[min_length = 10]
    #[max_length = 1500]
    reason: String,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    let uid = ctx.author().id.get();

    match moderation_cases::submit_appeal(&state.pool, guild_id.get(), case_id, uid, &reason).await
    {
        Ok(appeal) => {
            let deadline = format_discord_ts(&appeal.timeout_at);
            let card = container(
                Color::BLURPLE,
                vec![
                    text(format!("### 📩 Appeal #{} Submitted", appeal.id)),
                    divider(),
                    text(safe_v2_text(
                        &format!(
                            "**Case:** #{} (`{}`)\n**Status:** Pending review\n**Review Window:** {APPEAL_WINDOW_HOURS} hours (until {deadline})\n\nA different staff member (never the moderator who issued the original action) will review your appeal. Use `/appeal status` to check progress anytime.",
                            appeal.case_id, appeal.action
                        ),
                        1_500,
                    )),
                ],
            );
            send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;

            let log_card = ModLogCard::new(
                format!("📩 New Moderation Appeal #{}", appeal.id),
                Color::BLURPLE,
            )
            .field("Member", format!("<@{uid}> (`{uid}`)"))
            .field("Case", format!("#{} (`{}`)", appeal.case_id, appeal.action))
            .field(
                "Original Moderator",
                format!("<@{}>", appeal.original_moderator_id),
            )
            .field("Review Deadline", deadline)
            .block("Appeal Reason", &appeal.reason)
            .footer("Review in the Staff Dashboard → Flags & Moderation → Appeals");
            send_mod_log_v2(ctx.http(), &state, guild_id, log_card).await;
        }
        Err(err) => {
            ctx.say(format!("⚠️ {}", friendly_case_error(err))).await?;
        }
    }
    Ok(())
}

/// Check the status of your moderation appeals.
#[poise::command(slash_command)]
pub async fn status(
    ctx: BotContext<'_>,
    #[description = "Optional specific Case ID to look up"]
    #[min = 1]
    case_id: Option<i64>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    let uid = ctx.author().id.get();

    if let Some(cid) = case_id {
        let found = moderation_cases::get_appeal_by_case(&state.pool, guild_id.get(), cid)
            .await
            .map_err(|e| anyhow::anyhow!(e))?;
        let Some(a) = found.filter(|row| row.appellant_id == uid as i64) else {
            ctx.say(format!("You don't have an appeal on file for Case #{cid}."))
                .await?;
            return Ok(());
        };
        let decision = a
            .reviewer_reason
            .as_deref()
            .map(|r| format!("\n**Decision Note:** {r}"))
            .unwrap_or_default();
        let card = container(
            Color::BLURPLE,
            vec![
                text(format!("### 📋 Appeal #{} (Case #{})", a.id, a.case_id)),
                divider(),
                text(safe_v2_text(
                    &format!(
                        "**Action:** `{}`\n**Status:** `{}`\n**Submitted:** {}\n**Review Window Ends:** {}{decision}",
                        a.action,
                        a.status,
                        format_discord_ts(&a.created_at),
                        format_discord_ts(&a.timeout_at),
                    ),
                    1_500,
                )),
            ],
        );
        send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    let appeals = moderation_cases::list_user_appeals(&state.pool, guild_id.get(), uid)
        .await
        .map_err(|e| anyhow::anyhow!(e))?;
    if appeals.is_empty() {
        ctx.say("You haven't submitted any moderation appeals in this server yet.")
            .await?;
        return Ok(());
    }

    let lines = appeals
        .into_iter()
        .take(10)
        .map(|a| {
            let note = a
                .reviewer_reason
                .as_deref()
                .map(|r| format!(" — *{r}*"))
                .unwrap_or_default();
            format!(
                "• **Appeal #{}** (Case #{} · `{}`) — **{}**{}",
                a.id, a.case_id, a.action, a.status, note
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let card = container(
        Color::BLURPLE,
        vec![
            text("### 📋 Your Moderation Appeals"),
            divider(),
            text(safe_v2_text(&lines, 1_800)),
        ],
    );
    send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Void a moderation case while keeping its audit trail (optionally reversing ban or timeout).
#[poise::command(slash_command, guild_only)]
pub async fn modundo(
    ctx: BotContext<'_>,
    #[description = "Moderation Case ID to void"]
    #[min = 1]
    case_id: i64,
    #[description = "Why this case is being voided"]
    #[max_length = 450]
    reason: String,
    #[description = "Automatically reverse an active ban or timeout in Discord (default: true)"]
    reverse: Option<bool>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    if !is_staff_moderator(ctx).await {
        ctx.say("Only server moderators and administrators can void moderation cases.")
            .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    let actor_id = ctx.author().id.get();

    let voided =
        match moderation_cases::void_case(&state.pool, guild_id.get(), case_id, actor_id, &reason)
            .await
        {
            Ok(row) => row,
            Err(err) => {
                ctx.say(format!("⚠️ {}", friendly_case_error(err))).await?;
                return Ok(());
            }
        };

    let should_reverse = reverse.unwrap_or(true);
    let reversal_status = if !should_reverse {
        "Skipped (`reverse: false`)".to_string()
    } else if let Some(target_uid) = voided.target_user_id.and_then(from_db_id).map(|n| n.get()) {
        // Verify live Discord permission before reversing destructive Discord penalties
        let actor_member = ctx.author_member().await;
        let required_perm = match voided.action.as_str() {
            "ban" | "tempban" => Some(Permissions::BAN_MEMBERS),
            "timeout" => Some(Permissions::MODERATE_MEMBERS),
            _ => None,
        };
        let has_perm = match (required_perm, actor_member.as_deref()) {
            (None, _) => true,
            (Some(_), _) if state.config.bot_owner_ids.contains(&actor_id) => true,
            (Some(perm), Some(m)) => member_has_guild_perm(ctx.cache(), guild_id, m, perm),
            (Some(_), None) => false,
        };
        if !has_perm {
            "Case voided in DB, but you lack Discord permission to auto-reverse the active ban/timeout"
                .to_string()
        } else {
            reverse_case_discord_action(
                ctx.http(),
                &state,
                guild_id,
                &voided.action,
                target_uid,
                &format!("Case #{case_id} voided by staff: {reason}"),
            )
            .await
        }
    } else {
        "No target user on this case".to_string()
    };

    let mut log_card = ModLogCard::new(format!("↩️ Case #{case_id} Voided"), Color::TEAL)
        .field("Original Action", format!("`{}`", voided.action))
        .field("Voided By", format!("<@{actor_id}>"))
        .field("Discord Reversal", &reversal_status);
    if let Some(tid) = voided.target_user_id.and_then(from_db_id) {
        log_card = log_card.field("Target", format!("<@{}> (`{}`)", tid.get(), tid.get()));
    }
    log_card = log_card.block(
        "Void Reason",
        voided.void_reason.as_deref().unwrap_or(&reason),
    );
    send_mod_log_v2(ctx.http(), &state, guild_id, log_card).await;

    ctx.say(format!(
        "↩️ Voided Case **#{case_id}** (`{}`) · {reversal_status}.",
        voided.action
    ))
    .await?;
    Ok(())
}

/// Background worker running every 60s to automatically unban expired temporary bans.
pub fn spawn_temp_ban_expiry_task(state: AppState) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = interval.tick() => {
                    let Some(gid) = state.config.guild_id else {
                        continue;
                    };
                    let Some(handle) = state.discord_handle().await else {
                        continue;
                    };
                    let due = match moderation_cases::claim_due_temp_bans(&state.pool, gid).await {
                        Ok(rows) => rows,
                        Err(err) => {
                            warn!(error = %err, "Temp-ban expiry check failed");
                            continue;
                        }
                    };
                    let _ = db::jobs::record_run(&state.pool, JOB_TEMP_BAN_EXPIRY).await;
                    if due.is_empty() {
                        continue;
                    }
                    let guild_id = GuildId::new(gid);
                    for tb in due {
                        let Some(uid_nz) = from_db_id(tb.user_id) else {
                            continue;
                        };
                        let uid = UserId::new(uid_nz.get());
                        mark_bot_ban_event(&state, gid, uid.get(), false);
                        let outcome = match handle
                            .http
                            .remove_ban(guild_id, uid, Some("Temporary ban expired"))
                            .await
                        {
                            Ok(()) => "Unbanned automatically",
                            Err(serenity::Error::Http(ref e))
                                if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
                            {
                                clear_bot_ban_event(&state, gid, uid.get(), false);
                                "Already unbanned"
                            }
                            Err(err) => {
                                clear_bot_ban_event(&state, gid, uid.get(), false);
                                warn!(user_id = uid.get(), error = %err, "Failed to auto-unban expired temp ban");
                                "Auto-unban API call failed (check bot permissions)"
                            }
                        };
                        let _ = db::moderation::record_action(
                            &state.pool,
                            gid,
                            "unban",
                            Some(uid.get()),
                            None,
                            0,
                            &format!("Temporary ban #{} expired ({outcome})", tb.id),
                        )
                        .await;
                        let card = ModLogCard::new("⏳ Temporary Ban Expired", Color::DARK_GREEN)
                            .field("User", format!("<@{}> (`{}`)", uid.get(), uid.get()))
                            .field("Status", outcome)
                            .block("Original Ban Reason", &tb.reason);
                        send_mod_log_v2(&handle.http, &state, guild_id, card).await;
                        info!(user_id = uid.get(), temp_ban_id = tb.id, outcome, "Processed expired temp ban");
                    }
                }
            }
        }
    });
}

/// Background worker running every 15 minutes to auto-uphold pending appeals past their 72h deadline.
pub fn spawn_appeal_timeout_task(state: AppState) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(15 * 60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = interval.tick() => {
                    let Some(gid) = state.config.guild_id else {
                        continue;
                    };
                    let expired = match moderation_cases::expire_overdue_appeals(&state.pool, gid).await {
                        Ok(rows) => rows,
                        Err(err) => {
                            warn!(error = %err, "Appeal timeout sweep failed");
                            continue;
                        }
                    };
                    let _ = db::jobs::record_run(&state.pool, JOB_APPEAL_TIMEOUT).await;
                    if expired.is_empty() {
                        continue;
                    }
                    let Some(handle) = state.discord_handle().await else {
                        continue;
                    };
                    let guild_id = GuildId::new(gid);
                    let guild_name = handle
                        .cache
                        .guild(guild_id)
                        .map(|g| g.name.to_string())
                        .unwrap_or_else(|| "the server".to_string());
                    let privacy_url = resolve_dm_privacy_url(&state, gid).await;

                    for appeal in expired {
                        if let Some(uid_nz) = from_db_id(appeal.appellant_id) {
                            let _ = send_appeal_resolution_dm_v2(
                                &handle.http,
                                UserId::new(uid_nz.get()),
                                &guild_name,
                                appeal.id,
                                appeal.case_id,
                                &appeal.action,
                                "upheld",
                                appeal.reviewer_reason.as_deref().unwrap_or(
                                    "The 72-hour review window elapsed without a staff decision.",
                                ),
                                privacy_url.as_deref(),
                            )
                            .await;
                        }
                        let card = ModLogCard::new(
                            format!("⏰ Appeal #{} Auto-Upheld (72h Window Elapsed)", appeal.id),
                            Color::ORANGE,
                        )
                        .field("Case", format!("#{} (`{}`)", appeal.case_id, appeal.action))
                        .field("Member", format!("<@{}> (`{}`)", appeal.appellant_id, appeal.appellant_id));
                        send_mod_log_v2(&handle.http, &state, guild_id, card).await;
                    }
                }
            }
        }
    });
}

use std::time::Duration;

use chrono::DateTime;
use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, EditMember, GuildId, Permissions, UserId};
use tracing::{info, warn};

use crate::bot::ui::{container, divider, safe_v2_text, send_v2_deferred, text};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::moderation_cases::{self, APPEAL_WINDOW_HOURS, ModCaseError, ReversalEligibility};
use crate::serde_snowflake::{from_db_id, truncate_chars};
use crate::state::AppState;

use super::auth::{check_hierarchy, format_moderator_mention, is_staff_moderator};
use super::ban_events::{clear_bot_ban_event, mark_bot_ban_event};
use super::mod_log::{
    ModLogCard, resolve_dm_privacy_url, send_appeal_resolution_dm_v2, send_mod_log_v2,
};
use super::removals_modals::member_has_guild_perm;
use super::role_guard::top_role_rank;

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

fn parse_audit_reason_id(prefix: &str, audit_reason: &str) -> Option<i64> {
    let rest = audit_reason.strip_prefix(prefix)?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<i64>().ok()
}

/// Clamp a Discord `X-Audit-Log-Reason` header string so its URL percent-encoded byte length
/// never exceeds Discord's hard 512-byte limit (preventing HTTP 400 rejections).
pub(crate) fn clamp_audit_log_reason(raw: &str) -> String {
    const MAX_ENCODED_BYTES: usize = 512;
    let mut out = String::new();
    let mut encoded_len = 0usize;
    let mut prev_space = false;

    for ch in raw.trim().chars() {
        let normalized = if ch.is_control() { ' ' } else { ch };
        if normalized == ' ' {
            if prev_space {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        let mut buf = [0u8; 4];
        let bytes = normalized.encode_utf8(&mut buf).as_bytes();
        let char_encoded_len: usize = bytes
            .iter()
            .map(|&b| {
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                    1
                } else {
                    3
                }
            })
            .sum();
        if encoded_len + char_encoded_len > MAX_ENCODED_BYTES {
            break;
        }
        out.push(normalized);
        encoded_len += char_encoded_len;
    }

    out.trim_end().to_string()
}

/// Best-effort reversal of an active Discord penalty (`ban`/`tempban` -> unban, `timeout` -> enable communication)
/// for a voided case or overturned appeal. Verifies active-case eligibility so voiding an older
/// case never unbans or untimeouts a newer active penalty.
pub async fn reverse_case_discord_action(
    http: &serenity::Http,
    state: &AppState,
    guild_id: GuildId,
    action: &str,
    target_user_id: u64,
    audit_reason: &str,
) -> String {
    if !matches!(action, "ban" | "tempban" | "timeout") {
        return "No active Discord penalty to reverse".to_string();
    }

    let resolved_case_id = if let Some(cid) = parse_audit_reason_id("Case #", audit_reason) {
        Some(cid)
    } else if let Some(appeal_id) = parse_audit_reason_id("Appeal #", audit_reason) {
        match moderation_cases::get_appeal(&state.pool, guild_id.get(), appeal_id).await {
            Ok(Some(appeal)) => Some(appeal.case_id),
            Ok(None) => None,
            Err(err) => {
                warn!(
                    guild_id = guild_id.get(),
                    appeal_id,
                    error = %err,
                    "Failed to resolve case ID for appeal reversal; failing closed"
                );
                return "Skipped Discord reversal: couldn't verify active case state".to_string();
            }
        }
    } else {
        None
    };

    let Some(case_id) = resolved_case_id else {
        return "Skipped Discord reversal: could not identify case ID for active-case verification"
            .to_string();
    };

    reverse_case_discord_action_for_case(
        http,
        state,
        guild_id,
        case_id,
        action,
        target_user_id,
        audit_reason,
    )
    .await
}

/// Case-aware reversal of an active Discord penalty (`ban`/`tempban` -> unban, `timeout` -> enable communication).
/// Only reverses when `case_id` is the target's latest non-voided ban/timeout (and matches the
/// active `temp_bans.case_id` for `tempban`); otherwise skips Discord reversal and explains why.
pub async fn reverse_case_discord_action_for_case(
    http: &serenity::Http,
    state: &AppState,
    guild_id: GuildId,
    case_id: i64,
    action: &str,
    target_user_id: u64,
    audit_reason: &str,
) -> String {
    let active_temp_ban_id = match moderation_cases::check_case_reversal_eligibility(
        &state.pool,
        guild_id.get(),
        case_id,
        action,
        target_user_id,
    )
    .await
    {
        Ok(ReversalEligibility::Allowed { active_temp_ban_id }) => active_temp_ban_id,
        Ok(ReversalEligibility::Skip(reason)) => return reason,
        Err(err) => {
            warn!(
                guild_id = guild_id.get(),
                case_id,
                user_id = target_user_id,
                error = %err,
                "Failed to verify active case eligibility before Discord reversal; failing closed"
            );
            return "Skipped Discord reversal: couldn't verify active case state".to_string();
        }
    };

    let safe_audit_reason = clamp_audit_log_reason(audit_reason);
    let target = UserId::new(target_user_id);
    match action {
        "ban" | "tempban" => {
            mark_bot_ban_event(state, guild_id.get(), target_user_id, false);
            match http
                .remove_ban(guild_id, target, Some(safe_audit_reason.as_str()))
                .await
            {
                Ok(()) => {
                    if let Some(tb_id) = active_temp_ban_id
                        && let Err(err) = moderation_cases::mark_temp_ban_lifted_by_id(
                            &state.pool,
                            guild_id.get(),
                            tb_id,
                            &safe_audit_reason,
                        )
                        .await
                    {
                        warn!(
                            guild_id = guild_id.get(),
                            temp_ban_id = tb_id,
                            user_id = target_user_id,
                            error = %err,
                            "Failed to mark temp ban lifted after Discord unban reversal"
                        );
                    }
                    "Unbanned in Discord".to_string()
                }
                Err(serenity::Error::Http(ref e))
                    if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
                {
                    clear_bot_ban_event(state, guild_id.get(), target_user_id, false);
                    if let Some(tb_id) = active_temp_ban_id
                        && let Err(err) = moderation_cases::mark_temp_ban_lifted_by_id(
                            &state.pool,
                            guild_id.get(),
                            tb_id,
                            &safe_audit_reason,
                        )
                        .await
                    {
                        warn!(
                            guild_id = guild_id.get(),
                            temp_ban_id = tb_id,
                            user_id = target_user_id,
                            error = %err,
                            "Failed to mark already-unbanned temp ban lifted"
                        );
                    }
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
                    .audit_log_reason(&safe_audit_reason),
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

async fn autocomplete_appealable_cases<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    let Some(guild_id) = ctx.guild_id() else {
        return serenity::CreateAutocompleteResponse::new();
    };
    let uid = ctx.author().id.get();
    let cases = moderation_cases::list_user_unappealed_cases(&ctx.data().pool, guild_id.get(), uid)
        .await
        .unwrap_or_default();
    let needle = partial.trim().trim_start_matches('#').to_ascii_lowercase();
    let choices: Vec<serenity::AutocompleteChoice<'a>> = cases
        .into_iter()
        .filter(|c| {
            needle.is_empty()
                || c.id.to_string().contains(&needle)
                || c.action.to_ascii_lowercase().contains(&needle)
                || c.reason.to_ascii_lowercase().contains(&needle)
        })
        .take(25)
        .map(|c| {
            let label = truncate_chars(&format!("#{} · {} — {}", c.id, c.action, c.reason), 95);
            serenity::AutocompleteChoice::new(label, c.id as u64)
        })
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

async fn autocomplete_voidable_cases<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    let Some(guild_id) = ctx.guild_id() else {
        return serenity::CreateAutocompleteResponse::new();
    };
    if !is_staff_moderator(ctx).await {
        return serenity::CreateAutocompleteResponse::new();
    }
    let cases = moderation_cases::list_recent_voidable_cases(
        &ctx.data().pool,
        guild_id.get(),
        Some(partial),
        25,
    )
    .await
    .unwrap_or_default();
    let choices: Vec<serenity::AutocompleteChoice<'a>> = cases
        .into_iter()
        .take(25)
        .map(|c| {
            let target_part = c
                .target_user_id
                .map(|id| format!(" ({id})"))
                .unwrap_or_default();
            let label = truncate_chars(
                &format!("#{} · {}{target_part} — {}", c.id, c.action, c.reason),
                95,
            );
            serenity::AutocompleteChoice::new(label, c.id as u64)
        })
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

/// Submit an appeal for a moderation case on your account.
#[poise::command(slash_command)]
pub async fn submit(
    ctx: BotContext<'_>,
    #[description = "Pick one of your appealable moderation cases (or enter its Case #ID)"]
    #[autocomplete = "autocomplete_appealable_cases"]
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
                format_moderator_mention(appeal.original_moderator_id),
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
    #[autocomplete = "autocomplete_voidable_cases"]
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

    // Pre-fetch case and verify self-action, role hierarchy, issuing-mod rank, and reversal perms BEFORE mutating DB.
    let existing = match moderation_cases::get_case(&state.pool, guild_id.get(), case_id).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            ctx.say(format!("⚠️ Moderation case #{case_id} was not found."))
                .await?;
            return Ok(());
        }
        Err(err) => {
            ctx.say(format!("⚠️ {}", friendly_case_error(err))).await?;
            return Ok(());
        }
    };
    if !moderation_cases::is_voidable_action(&existing.action) {
        ctx.say(format!(
            "⚠️ Action `{}` is not a disciplinary moderation case and cannot be voided.",
            existing.action
        ))
        .await?;
        return Ok(());
    }
    if existing.voided_at.is_some() {
        ctx.say(format!("⚠️ Case #{case_id} has already been voided."))
            .await?;
        return Ok(());
    }

    let is_bot_owner = state.config.bot_owner_ids.contains(&actor_id);
    let is_guild_owner = ctx
        .cache()
        .guild(guild_id)
        .is_some_and(|g| g.owner_id.get() == actor_id);
    let is_owner = is_bot_owner || is_guild_owner;

    if existing.target_user_id == Some(actor_id as i64) && !is_owner {
        ctx.say("🚫 You can't void a moderation case targeting your own account. Ask another staff member or administrator to review it.")
            .await?;
        return Ok(());
    }

    let actor_member = ctx.author_member().await;
    if !is_owner {
        let Some(ref actor_m) = actor_member else {
            ctx.say("⚠️ Couldn't verify your server roles right now. Try again in a moment.")
                .await?;
            return Ok(());
        };
        if let Some(target_uid) = existing
            .target_user_id
            .and_then(from_db_id)
            .map(|n| n.get())
        {
            match guild_id.member(ctx.http(), UserId::new(target_uid)).await {
                Ok(target_member) => {
                    if let Err(msg) = check_hierarchy(ctx, guild_id, &target_member).await {
                        ctx.say(format!("🚫 {msg}")).await?;
                        return Ok(());
                    }
                }
                Err(serenity::Error::Http(ref http_err))
                    if http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
                {
                    // Target member genuinely left the server (HTTP 404).
                }
                Err(err) => {
                    warn!(
                        guild_id = guild_id.get(),
                        case_id,
                        target_uid,
                        error = %err,
                        "Failed to fetch target member during /modundo hierarchy check; failing closed"
                    );
                    ctx.say(
                        "⚠️ Couldn't verify the target member's current server roles right now. Try again in a moment.",
                    )
                    .await?;
                    return Ok(());
                }
            }
        }

        // Require Administrator or strictly higher role than the issuing moderator when voiding another staff member's case.
        if existing.moderator_id > 0 && existing.moderator_id != actor_id as i64 {
            let cached_info = ctx.cache().guild(guild_id).map(|g| {
                let actor_is_admin = g.member_permissions(actor_m).administrator();
                let orig_is_owner = existing.moderator_id == g.owner_id.get() as i64;
                let cached_orig = from_db_id(existing.moderator_id)
                    .and_then(|uid| g.members.get(&UserId::new(uid.get())).cloned());
                (actor_is_admin, orig_is_owner, cached_orig)
            });
            let Some((actor_is_admin, orig_is_owner, cached_orig)) = cached_info else {
                ctx.say("⚠️ Server role cache is temporarily unavailable. Try again in a moment.")
                    .await?;
                return Ok(());
            };
            if orig_is_owner {
                ctx.say(
                    "🚫 Only the server owner can void a moderation case issued by the server owner.",
                )
                .await?;
                return Ok(());
            }
            if !actor_is_admin {
                let Some(orig_uid) = from_db_id(existing.moderator_id) else {
                    ctx.say(
                        "⚠️ Couldn't verify the issuing moderator's role hierarchy. Ask an Administrator to review this case.",
                    )
                    .await?;
                    return Ok(());
                };
                let orig_member_opt = match cached_orig {
                    Some(m) => Some(m),
                    None => match guild_id
                        .member(ctx.http(), UserId::new(orig_uid.get()))
                        .await
                    {
                        Ok(m) => Some(m),
                        Err(serenity::Error::Http(ref http_err))
                            if http_err.status_code()
                                == Some(serenity::http::StatusCode::NOT_FOUND) =>
                        {
                            // Issuing moderator genuinely left the server (HTTP 404).
                            None
                        }
                        Err(err) => {
                            warn!(
                                guild_id = guild_id.get(),
                                case_id,
                                orig_mod_id = orig_uid.get(),
                                error = %err,
                                "Failed to fetch issuing moderator via REST during /modundo hierarchy check; failing closed"
                            );
                            ctx.say(
                                "⚠️ Couldn't verify the issuing moderator's current server roles right now. Try again in a moment.",
                            )
                            .await?;
                            return Ok(());
                        }
                    },
                };

                if let Some(ref orig_member) = orig_member_opt {
                    let mod_rank_check = ctx.cache().guild(guild_id).map(|g| {
                        if g.member_permissions(orig_member).administrator() {
                            return Err(
                                "Server Administrator permissions are required to void a case issued by an Administrator.",
                            );
                        }
                        let actor_rank = top_role_rank(&g, &actor_m.roles);
                        let orig_rank = top_role_rank(&g, &orig_member.roles);
                        if actor_rank <= orig_rank {
                            return Err(
                                "Only an Administrator or a moderator with a higher role than the issuing moderator can void this case.",
                            );
                        }
                        Ok(())
                    });
                    match mod_rank_check {
                        Some(Ok(())) => {}
                        Some(Err(msg)) => {
                            ctx.say(format!("🚫 {msg}")).await?;
                            return Ok(());
                        }
                        None => {
                            ctx.say(
                                "⚠️ Server role cache is temporarily unavailable. Try again in a moment.",
                            )
                            .await?;
                            return Ok(());
                        }
                    }
                }
            }
        }
    }

    let should_reverse = reverse.unwrap_or(true);
    let target_uid_opt = existing
        .target_user_id
        .and_then(from_db_id)
        .map(|n| n.get());
    let required_perm = if should_reverse && target_uid_opt.is_some() {
        match existing.action.as_str() {
            "ban" | "tempban" => Some(Permissions::BAN_MEMBERS),
            "timeout" => Some(Permissions::MODERATE_MEMBERS),
            _ => None,
        }
    } else {
        None
    };

    if let Some(perm) = required_perm {
        let has_perm = if is_owner {
            true
        } else {
            actor_member
                .as_deref()
                .is_some_and(|m| member_has_guild_perm(ctx.cache(), guild_id, m, perm))
        };
        if !has_perm {
            let perm_name = if perm == Permissions::BAN_MEMBERS {
                "Ban Members"
            } else {
                "Moderate Members"
            };
            ctx.say(format!(
                "🚫 You need Discord's **{perm_name}** permission to void and reverse this `{}` case. Re-run with `reverse: false` to void only the database record, or ask a staff member with {perm_name}.",
                existing.action
            ))
            .await?;
            return Ok(());
        }
    }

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

    let reversal_status = if !should_reverse {
        "Skipped (`reverse: false`)".to_string()
    } else if let Some(target_uid) = target_uid_opt {
        reverse_case_discord_action_for_case(
            ctx.http(),
            &state,
            guild_id,
            case_id,
            &voided.action,
            target_uid,
            &format!("Case #{case_id} voided by staff: {reason}"),
        )
        .await
    } else {
        "No target user on this case".to_string()
    };

    let mut audit = audit_entry(
        ctx,
        guild_id.get(),
        AuditCategory::Moderation,
        "moderation.case_voided",
        format!("Voided case #{case_id} (`{}`) via /modundo", voided.action),
    )
    .target(
        AuditTargetType::Case,
        case_id.to_string(),
        format!("Case #{case_id}"),
    )
    .details(serde_json::json!({
        "case_id": case_id,
        "original_action": voided.action,
        "reverse": should_reverse,
        "reversal_status": reversal_status,
        "reason": voided.void_reason.as_deref().unwrap_or(&reason),
    }));
    if let Some(tid) = voided.target_user_id.and_then(from_db_id) {
        audit = audit.target_user_ref(tid.get());
    }
    let _ = db::admin_audit::record(&state.pool, audit).await;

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
/// Never marks `lifted_at` until Discord confirms the unban (or 404 Already Unbanned),
/// scheduling exponential retry backoff on transient Discord errors.
pub fn spawn_temp_ban_expiry_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = interval.tick() => {
                    let Some(handle) = state.discord_handle().await else {
                        continue;
                    };
                    let active_guilds = state.active_guild_ids().await;
                    for gid in active_guilds {
                        if state.shutdown.is_cancelled() {
                            break;
                        }
                        let due = match moderation_cases::list_due_temp_bans(&state.pool, gid).await {
                            Ok(rows) => rows,
                            Err(err) => {
                                warn!(guild_id = gid, error = %err, "Temp-ban expiry check failed");
                                continue;
                            }
                        };
                        let _ = db::jobs::record_run(&state.pool, gid, JOB_TEMP_BAN_EXPIRY).await;
                        if due.is_empty() {
                            continue;
                        }
                        let guild_id = GuildId::new(gid);
                        for tb in due {
                            if state.shutdown.is_cancelled() {
                                break;
                            }
                            let Some(uid_nz) = from_db_id(tb.user_id) else {
                                continue;
                            };
                            let uid = UserId::new(uid_nz.get());
                            mark_bot_ban_event(&state, gid, uid.get(), false);
                            match handle
                                .http
                                .remove_ban(guild_id, uid, Some("Temporary ban expired"))
                                .await
                            {
                                Ok(()) => {
                                    let marked = match moderation_cases::mark_temp_ban_lifted_by_id(
                                        &state.pool,
                                        gid,
                                        tb.id,
                                        "Temporary ban expired automatically",
                                    )
                                    .await
                                    {
                                        Ok(flag) => flag,
                                        Err(err) => {
                                            warn!(
                                                guild_id = gid,
                                                user_id = uid.get(),
                                                temp_ban_id = tb.id,
                                                error = %err,
                                                "Failed to mark expired temp ban lifted in DB"
                                            );
                                            false
                                        }
                                    };
                                    if marked {
                                        let _ = db::moderation::record_action(
                                            &state.pool,
                                            gid,
                                            "unban",
                                            Some(uid.get()),
                                            None,
                                            0,
                                            &format!("Temporary ban #{} expired (Unbanned automatically)", tb.id),
                                        )
                                        .await;
                                        let card = ModLogCard::new("⏳ Temporary Ban Expired", Color::DARK_GREEN)
                                            .field("User", format!("<@{}> (`{}`)", uid.get(), uid.get()))
                                            .field("Status", "Unbanned automatically")
                                            .block("Original Ban Reason", &tb.reason);
                                        send_mod_log_v2(&handle.http, &state, guild_id, card).await;
                                        info!(guild_id = gid, user_id = uid.get(), temp_ban_id = tb.id, "Processed expired temp ban");
                                    }
                                }
                                Err(serenity::Error::Http(ref e))
                                    if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
                                {
                                    clear_bot_ban_event(&state, gid, uid.get(), false);
                                    let marked = match moderation_cases::mark_temp_ban_lifted_by_id(
                                        &state.pool,
                                        gid,
                                        tb.id,
                                        "Temporary ban expired (already unbanned in Discord)",
                                    )
                                    .await
                                    {
                                        Ok(flag) => flag,
                                        Err(err) => {
                                            warn!(
                                                guild_id = gid,
                                                user_id = uid.get(),
                                                temp_ban_id = tb.id,
                                                error = %err,
                                                "Failed to mark already-unbanned temp ban lifted in DB"
                                            );
                                            false
                                        }
                                    };
                                    if marked {
                                        let _ = db::moderation::record_action(
                                            &state.pool,
                                            gid,
                                            "unban",
                                            Some(uid.get()),
                                            None,
                                            0,
                                            &format!("Temporary ban #{} expired (Already unbanned)", tb.id),
                                        )
                                        .await;
                                        let card = ModLogCard::new("⏳ Temporary Ban Expired", Color::DARK_GREEN)
                                            .field("User", format!("<@{}> (`{}`)", uid.get(), uid.get()))
                                            .field("Status", "Already unbanned in Discord")
                                            .block("Original Ban Reason", &tb.reason);
                                        send_mod_log_v2(&handle.http, &state, guild_id, card).await;
                                        info!(guild_id = gid, user_id = uid.get(), temp_ban_id = tb.id, "Marked expired temp ban already unbanned");
                                    }
                                }
                                Err(err) => {
                                    clear_bot_ban_event(&state, gid, uid.get(), false);
                                    warn!(guild_id = gid, user_id = uid.get(), temp_ban_id = tb.id, error = %err, "Failed to auto-unban expired temp ban; scheduling retry");
                                    match moderation_cases::record_temp_ban_retry_failure(
                                        &state.pool,
                                        gid,
                                        tb.id,
                                    )
                                    .await
                                    {
                                        Ok(attempts) if attempts == 1 || attempts % 5 == 0 => {
                                            // Alert staff on first failure (and every 5th retry) in RED without logging a false "unban".
                                            let card = ModLogCard::new(
                                                "⚠️ Temporary Ban Auto-Unban Failed (Will Retry)",
                                                Color::RED,
                                            )
                                            .field("User", format!("<@{}> (`{}`)", uid.get(), uid.get()))
                                            .field(
                                                "Status",
                                                format!("Discord API error (attempt #{attempts}); scheduled automatic retry with backoff"),
                                            )
                                            .block("Original Ban Reason", &tb.reason);
                                            send_mod_log_v2(&handle.http, &state, guild_id, card).await;
                                        }
                                        Ok(_) => {}
                                        Err(db_err) => {
                                            warn!(
                                                guild_id = gid,
                                                user_id = uid.get(),
                                                temp_ban_id = tb.id,
                                                error = %db_err,
                                                "Failed to record temp-ban retry failure in DB; skipping RED #mod-log alert to avoid alert storms"
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    });
}

/// Background worker running every 15 minutes to auto-uphold pending appeals past their 72h deadline.
pub fn spawn_appeal_timeout_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        let mut interval = tokio::time::interval(Duration::from_secs(15 * 60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = interval.tick() => {
                    // Require an online Discord handle BEFORE expiring appeals so appellant DMs
                    // and #mod-log notices are never silently dropped during bot downtime.
                    let Some(handle) = state.discord_handle().await else {
                        continue;
                    };
                    let active_guilds = state.active_guild_ids().await;
                    for gid in active_guilds {
                        let expired = match moderation_cases::expire_overdue_appeals(&state.pool, gid).await {
                            Ok(rows) => rows,
                            Err(err) => {
                                warn!(guild_id = gid, error = %err, "Appeal timeout sweep failed");
                                continue;
                            }
                        };
                        let _ = db::jobs::record_run(&state.pool, gid, JOB_APPEAL_TIMEOUT).await;
                        if expired.is_empty() {
                            continue;
                        }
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
        }
    });
}

#[cfg(test)]
mod tests {
    use super::clamp_audit_log_reason;

    fn encoded_len(s: &str) -> usize {
        s.bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                    1
                } else {
                    3
                }
            })
            .sum()
    }

    #[test]
    fn clamp_audit_log_reason_enforces_discord_512_encoded_byte_limit() {
        let short = clamp_audit_log_reason("Case #42 voided by staff");
        assert_eq!(short, "Case #42 voided by staff");
        assert!(encoded_len(&short) <= 512);

        // Long ASCII with spaces (each space encodes to 3 bytes `%20`)
        let spaced = "word ".repeat(120);
        let clamped_spaced = clamp_audit_log_reason(&spaced);
        assert!(!clamped_spaced.is_empty());
        assert!(clamped_spaced.len() < spaced.len());
        assert!(
            encoded_len(&clamped_spaced) <= 512,
            "encoded length {} exceeded 512",
            encoded_len(&clamped_spaced)
        );

        // Multibyte emoji string (each 4-byte emoji encodes to 12 bytes)
        let emojis = "🍅".repeat(100);
        let clamped_emoji = clamp_audit_log_reason(&emojis);
        assert!(!clamped_emoji.is_empty());
        assert!(clamped_emoji.len() < emojis.len());
        assert!(
            encoded_len(&clamped_emoji) <= 512,
            "emoji encoded length {} exceeded 512",
            encoded_len(&clamped_emoji)
        );

        // Control characters / newlines stripped to single spaces
        let control = clamp_audit_log_reason("line1\r\nline2\t\x07line3");
        assert_eq!(control, "line1 line2 line3");
    }
}

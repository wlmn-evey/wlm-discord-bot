use std::time::Duration;

use chrono::DateTime;
use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, EditMember, GenericId, GuildId, Permissions, UserId};
use tracing::{info, warn};

use crate::bot::automod::humanize_mod_action;
use crate::bot::ui::{container, divider, safe_v2_text, send_v2_deferred, text};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditEntry, AuditTargetType};
use crate::db::moderation_cases::{self, APPEAL_WINDOW_HOURS, ModCaseError, ReversalEligibility};
use crate::serde_snowflake::{
    DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES, from_db_id, truncate_chars,
    truncate_discord_audit_reason,
};
use crate::state::AppState;

use super::auth::{check_hierarchy, format_moderator_mention, is_staff_moderator};
use super::ban_events::{clear_bot_ban_event, mark_bot_ban_event};
use super::mod_log::{
    ModLogCard, humanize_appeal_status, resolve_dm_privacy_url, send_appeal_resolution_dm_v2,
    send_mod_log_v2,
};
use super::removals_modals::member_has_guild_perm;
use super::role_guard::{RoleRank, top_role_rank};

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
            "Something went wrong on our end. Please try again in a moment.".to_string()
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
    truncate_discord_audit_reason(raw, DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModundoIssuerPresence {
    /// Issuing moderator is still in the guild.
    Present {
        is_admin: bool,
        top_role_rank: Option<RoleRank>,
    },
    /// Issuing moderator is no longer in the guild (Discord HTTP 404).
    Departed,
}

/// Pure authority check for `/modundo` when voiding a case issued by another staff member (`MOD-15`).
/// Protects Bot Owner and Server Owner original issuers, and fails closed to Administrator/Owner
/// whenever the original issuing moderator has left the guild (HTTP 404).
fn evaluate_modundo_issuer_authority(
    actor_is_bot_owner: bool,
    actor_is_guild_owner: bool,
    actor_is_admin: bool,
    actor_top_role_rank: Option<RoleRank>,
    issuer_is_bot_owner: bool,
    issuer_is_guild_owner: bool,
    issuer_presence: ModundoIssuerPresence,
) -> Result<(), &'static str> {
    if issuer_is_bot_owner && !actor_is_bot_owner {
        return Err("Only a bot owner can void a moderation case issued by a bot owner.");
    }
    if actor_is_bot_owner || actor_is_guild_owner {
        return Ok(());
    }
    if issuer_is_guild_owner {
        return Err("Only the server owner can void a moderation case issued by the server owner.");
    }
    if actor_is_admin {
        return Ok(());
    }
    match issuer_presence {
        ModundoIssuerPresence::Departed => Err(
            "The moderator who issued this case is no longer in the server. Ask an Administrator or server owner to review it.",
        ),
        ModundoIssuerPresence::Present { is_admin: true, .. } => Err(
            "Server Administrator permissions are required to void a case issued by an Administrator.",
        ),
        ModundoIssuerPresence::Present {
            is_admin: false,
            top_role_rank: orig_rank,
        } => {
            if actor_top_role_rank <= orig_rank {
                Err(
                    "Only an Administrator or a moderator with a higher role than the issuing moderator can void this case.",
                )
            } else {
                Ok(())
            }
        }
    }
}

/// A case-bound reason lets the expiry worker identify the current Discord ban even
/// after Discord has aged out its audit history.
pub(crate) fn ban_audit_reason(reason: &str, temp_case_id: Option<i64>) -> String {
    let reason = match temp_case_id {
        Some(id) => format!("[WLM temporary case {id}] {reason}"),
        None => reason.to_owned(),
    };
    truncate_discord_audit_reason(&reason, DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BanAuditEvent {
    is_ban_add: bool,
    created_unix: i64,
    actor_user_id: Option<u64>,
    reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TempBanAuditDisposition {
    /// No newer superseding ban was found; safe to proceed with auto-unban.
    ProceedUnban,
    AlreadyLifted,
    Inconclusive,
    /// A newer Discord ban occurred after this temporary ban (e.g. a native permanent re-ban);
    /// skip automatic unbanning so the newer penalty is never lifted prematurely (`MOD-19`).
    SupersededByNewerBan {
        actor_user_id: Option<u64>,
        reason: Option<String>,
    },
}

/// Evaluate recent Discord `MemberBanAdd` (22) and `MemberBanRemove` (23) audit log entries for
/// a target user to detect whether an expiring temporary ban was superseded by a newer ban (`MOD-19`).
fn evaluate_temp_ban_audit_events(
    tb_created_unix: i64,
    bot_user_id: u64,
    expected_reason: &str,
    events: &[BanAuditEvent],
) -> TempBanAuditDisposition {
    let Some(ban) = events
        .iter()
        .filter(|e| e.is_ban_add)
        .max_by_key(|e| e.created_unix)
    else {
        return TempBanAuditDisposition::Inconclusive;
    };
    // The live ban still exists. A removal at or after this audit entry means that
    // the entry cannot establish which ban currently applies.
    if events
        .iter()
        .any(|e| !e.is_ban_add && e.created_unix >= ban.created_unix)
    {
        return TempBanAuditDisposition::Inconclusive;
    }
    if ban.actor_user_id == Some(bot_user_id)
        && ban.reason.as_deref() == Some(expected_reason)
        && (ban.created_unix - tb_created_unix).abs() <= 15
        && events
            .iter()
            .filter(|e| e.is_ban_add && (e.created_unix - tb_created_unix).abs() <= 15)
            .count()
            == 1
        && !events
            .iter()
            .any(|e| !e.is_ban_add && e.created_unix >= tb_created_unix.saturating_sub(15))
    {
        return TempBanAuditDisposition::ProceedUnban;
    }
    if ban.created_unix > tb_created_unix
        && (ban.created_unix - tb_created_unix > 15
            || ban.actor_user_id.is_some_and(|uid| uid != bot_user_id)
            || ban.reason.as_deref().is_some_and(|r| r != expected_reason))
    {
        return TempBanAuditDisposition::SupersededByNewerBan {
            actor_user_id: ban.actor_user_id,
            reason: ban.reason.clone(),
        };
    }
    TempBanAuditDisposition::Inconclusive
}

/// Unmarked legacy bans require a second check against Discord's audit history.
fn identify_current_temp_ban(
    case_id: Option<i64>,
    reason: &str,
    current_reason: Option<&str>,
) -> Option<TempBanAuditDisposition> {
    if case_id.is_some() && current_reason == Some(ban_audit_reason(reason, case_id).as_str()) {
        return Some(TempBanAuditDisposition::ProceedUnban);
    }
    if case_id.is_none() && current_reason.is_some_and(|r| r.starts_with("[WLM temporary case ")) {
        return Some(TempBanAuditDisposition::Inconclusive);
    }
    if current_reason == Some(ban_audit_reason(reason, None).as_str()) {
        return None;
    }
    Some(TempBanAuditDisposition::SupersededByNewerBan {
        actor_user_id: None,
        reason: current_reason.map(str::to_owned),
    })
}

async fn check_temp_ban_audit_log_disposition(
    http: &serenity::Http,
    cache: &serenity::Cache,
    guild_id: GuildId,
    target_uid: UserId,
    timer: &moderation_cases::TempBanRow,
) -> TempBanAuditDisposition {
    let current = match http.get_ban(guild_id, target_uid).await {
        Ok(Some(ban)) => ban,
        Ok(None) => return TempBanAuditDisposition::AlreadyLifted,
        Err(_) => return TempBanAuditDisposition::Inconclusive,
    };
    if let Some(result) =
        identify_current_temp_ban(timer.case_id, &timer.reason, current.reason.as_deref())
    {
        return result;
    }
    let Ok(created_dt) = DateTime::parse_from_rfc3339(&timer.created_at) else {
        return TempBanAuditDisposition::Inconclusive;
    };
    let tb_created_unix = created_dt.timestamp();
    let bot_user_id = cache.current_user().id.get();
    let target_generic = GenericId::new(target_uid.get());
    let limit = ::serenity::nonmax::NonMaxU8::new(25);

    let mut events: Vec<BanAuditEvent> = Vec::new();
    for (action_num, is_ban_add) in [(22u16, true), (23u16, false)] {
        match http
            .get_audit_logs(guild_id, Some(action_num), None, None, None, limit)
            .await
        {
            Ok(logs) => {
                for entry in logs.entries.iter() {
                    if entry.target_id == Some(target_generic) {
                        events.push(BanAuditEvent {
                            is_ban_add,
                            created_unix: entry.id.created_at().unix_timestamp(),
                            actor_user_id: entry.user_id.map(|u| u.get()),
                            reason: entry.reason.as_ref().map(|r| r.to_string()),
                        });
                    }
                }
            }
            Err(err) => {
                warn!(
                    guild_id = guild_id.get(),
                    user_id = target_uid.get(),
                    action_type = action_num,
                    error = %err,
                    "Could not inspect Discord audit logs before temp-ban auto-unban"
                );
                return TempBanAuditDisposition::Inconclusive;
            }
        }
    }

    evaluate_temp_ban_audit_events(
        tb_created_unix,
        bot_user_id,
        &ban_audit_reason(&timer.reason, None),
        &events,
    )
}

/// Manual reversals must prove ownership too. A pending timer alone does not
/// establish that Discord accepted our ban. False means it is already gone.
pub(crate) async fn verify_temp_ban_lift(
    state: &AppState,
    guild_id: GuildId,
    target: UserId,
    timer_id: i64,
) -> Result<bool, &'static str> {
    let Some(handle) = state.discord_handle().await else {
        return Err("The Discord connection is unavailable.");
    };
    let read_current =
        || moderation_cases::get_active_temp_ban(&state.pool, guild_id.get(), target.get());
    let timer = read_current()
        .await
        .ok()
        .flatten()
        .filter(|row| row.id == timer_id)
        .ok_or("The active temporary ban changed. Refresh before retrying.")?;
    if timer.confirmation_pending {
        return Err(
            "The temporary ban is still being verified. Check the current ban in Discord before taking action.",
        );
    }
    let result =
        check_temp_ban_audit_log_disposition(&handle.http, &handle.cache, guild_id, target, &timer)
            .await;
    match result {
        TempBanAuditDisposition::ProceedUnban if matches!(read_current().await, Ok(Some(row)) if row.id == timer_id) => {
            Ok(true)
        }
        TempBanAuditDisposition::AlreadyLifted => Ok(false),
        _ => Err(
            "Could not match the live Discord ban to this case. Check the current ban and audit history before lifting it.",
        ),
    }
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
            if let Some(timer_id) = active_temp_ban_id {
                match verify_temp_ban_lift(state, guild_id, target, timer_id).await {
                    Err(message) => return message.into(),
                    Ok(false) => {
                        if let Err(err) = moderation_cases::mark_temp_ban_lifted_by_id(
                            &state.pool,
                            guild_id.get(),
                            timer_id,
                            &safe_audit_reason,
                        )
                        .await
                        {
                            warn!(guild_id=guild_id.get(), timer_id, error=%err, "Could not retire an absent temporary ban");
                        }
                        return "User was already unbanned in Discord".into();
                    }
                    Ok(true) => {}
                }
            }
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
                || humanize_mod_action(&c.action)
                    .to_ascii_lowercase()
                    .contains(&needle)
                || c.reason.to_ascii_lowercase().contains(&needle)
        })
        .take(25)
        .map(|c| {
            let action_label = humanize_mod_action(&c.action);
            let label = truncate_chars(&format!("#{} · {action_label}: {}", c.id, c.reason), 95);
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
            let action_label = humanize_mod_action(&c.action);
            let label = truncate_chars(
                &format!("#{} · {action_label}{target_part}: {}", c.id, c.reason),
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
            let action_label = humanize_mod_action(&appeal.action);
            let card = container(
                Color::BLURPLE,
                vec![
                    text(format!("### 📩 Appeal #{} Submitted", appeal.id)),
                    divider(),
                    text(safe_v2_text(
                        &format!(
                            "**Case:** #{} ({action_label})\n**Status:** Pending Review\n**Review Window:** {APPEAL_WINDOW_HOURS} hours (until {deadline})\n\nA different staff member (never the moderator who issued the original action) will review your appeal. Use `/appeal status` to check progress anytime.",
                            appeal.case_id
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
            .field("Case", format!("#{} ({action_label})", appeal.case_id))
            .field(
                "Original Moderator",
                format_moderator_mention(appeal.original_moderator_id),
            )
            .field("Review Deadline", deadline)
            .block("Appeal Reason", &appeal.reason)
            .footer("Review in the Staff Console → Flags & Moderation → Appeals");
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
        let action_label = humanize_mod_action(&a.action);
        let status_label = humanize_appeal_status(&a.status);
        let card = container(
            Color::BLURPLE,
            vec![
                text(format!("### 📋 Appeal #{} (Case #{})", a.id, a.case_id)),
                divider(),
                text(safe_v2_text(
                    &format!(
                        "**Action:** {action_label}\n**Status:** {status_label}\n**Submitted:** {}\n**Review Window Ends:** {}{decision}",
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
            let action_label = humanize_mod_action(&a.action);
            let status_label = humanize_appeal_status(&a.status);
            let note = a
                .reviewer_reason
                .as_deref()
                .map(|r| format!(" · *{r}*"))
                .unwrap_or_default();
            format!(
                "• **Appeal #{}** (Case #{} · {action_label}): **{status_label}**{note}",
                a.id, a.case_id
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
            "⚠️ {} is not a disciplinary moderation case and cannot be voided.",
            humanize_mod_action(&existing.action)
        ))
        .await?;
        return Ok(());
    }
    if existing.voided_at.is_some() {
        ctx.say(format!("⚠️ Case #{case_id} has already been voided."))
            .await?;
        return Ok(());
    }

    let is_bot_owner = state.config.is_bot_owner(actor_id);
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

    let existing_target_uid = existing
        .target_user_id
        .and_then(from_db_id)
        .map(|n| n.get());
    if let Some(target_uid) = existing_target_uid
        && state.config.is_bot_owner(target_uid)
        && !is_bot_owner
    {
        ctx.say("🚫 Only a bot owner can void a moderation case targeting a bot owner.")
            .await?;
        return Ok(());
    }

    let issuer_uid_opt = from_db_id(existing.moderator_id).map(|u| u.get());
    let issuer_is_bot_owner = issuer_uid_opt.is_some_and(|uid| state.config.is_bot_owner(uid));
    if existing.moderator_id > 0
        && existing.moderator_id != actor_id as i64
        && issuer_is_bot_owner
        && !is_bot_owner
    {
        ctx.say("🚫 Only a bot owner can void a moderation case issued by a bot owner.")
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
        if let Some(target_uid) = existing_target_uid {
            if ctx
                .cache()
                .guild(guild_id)
                .is_some_and(|g| g.owner_id.get() == target_uid)
            {
                ctx.say("🚫 Only the server owner can void a moderation case targeting the server owner.")
                    .await?;
                return Ok(());
            }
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
                let actor_rank = top_role_rank(&g, &actor_m.roles);
                let orig_is_owner = existing.moderator_id == g.owner_id.get() as i64;
                let cached_orig =
                    issuer_uid_opt.and_then(|uid| g.members.get(&UserId::new(uid)).cloned());
                (actor_is_admin, actor_rank, orig_is_owner, cached_orig)
            });
            let Some((actor_is_admin, actor_rank, orig_is_owner, cached_orig)) = cached_info else {
                ctx.say(
                    "⚠️ I'm still loading this server's role list. Please try again in a moment.",
                )
                .await?;
                return Ok(());
            };
            if let Err(msg) = evaluate_modundo_issuer_authority(
                is_bot_owner,
                is_guild_owner,
                actor_is_admin,
                actor_rank,
                issuer_is_bot_owner,
                orig_is_owner,
                ModundoIssuerPresence::Present {
                    is_admin: false,
                    top_role_rank: None,
                },
            ) && (orig_is_owner || issuer_is_bot_owner)
            {
                ctx.say(format!("🚫 {msg}")).await?;
                return Ok(());
            }
            if !actor_is_admin {
                let Some(orig_uid) = issuer_uid_opt else {
                    ctx.say(
                        "⚠️ Couldn't verify the issuing moderator's role hierarchy. Ask an Administrator to review this case.",
                    )
                    .await?;
                    return Ok(());
                };
                let orig_member_opt = match cached_orig {
                    Some(m) => Some(m),
                    None => match guild_id.member(ctx.http(), UserId::new(orig_uid)).await {
                        Ok(m) => Some(m),
                        Err(serenity::Error::Http(ref http_err))
                            if http_err.status_code()
                                == Some(serenity::http::StatusCode::NOT_FOUND) =>
                        {
                            // Issuing moderator left the server (HTTP 404); fail closed to Admin/Owner (`MOD-15`).
                            None
                        }
                        Err(err) => {
                            warn!(
                                guild_id = guild_id.get(),
                                case_id,
                                orig_mod_id = orig_uid,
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

                let authority_check = match orig_member_opt {
                    Some(ref orig_member) => ctx.cache().guild(guild_id).map(|g| {
                        let presence = ModundoIssuerPresence::Present {
                            is_admin: g.member_permissions(orig_member).administrator(),
                            top_role_rank: top_role_rank(&g, &orig_member.roles),
                        };
                        evaluate_modundo_issuer_authority(
                            is_bot_owner,
                            is_guild_owner,
                            actor_is_admin,
                            top_role_rank(&g, &actor_m.roles),
                            issuer_is_bot_owner,
                            orig_is_owner,
                            presence,
                        )
                    }),
                    None => Some(evaluate_modundo_issuer_authority(
                        is_bot_owner,
                        is_guild_owner,
                        actor_is_admin,
                        actor_rank,
                        issuer_is_bot_owner,
                        orig_is_owner,
                        ModundoIssuerPresence::Departed,
                    )),
                };
                match authority_check {
                    Some(Ok(())) => {}
                    Some(Err(msg)) => {
                        ctx.say(format!("🚫 {msg}")).await?;
                        return Ok(());
                    }
                    None => {
                        ctx.say(
                            "⚠️ I'm still loading this server's role list. Please try again in a moment.",
                        )
                        .await?;
                        return Ok(());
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
                "🚫 You need Discord's **{perm_name}** permission to void and reverse this {} case. Re-run with `reverse: false` to void only the record, or ask a staff member with {perm_name}.",
                humanize_mod_action(&existing.action)
            ))
            .await?;
            return Ok(());
        }
    }

    let outcome = match moderation_cases::void_case_with_outcome(
        &state.pool,
        guild_id.get(),
        case_id,
        actor_id,
        &reason,
    )
    .await
    {
        Ok(res) => res,
        Err(err) => {
            ctx.say(format!("⚠️ {}", friendly_case_error(err))).await?;
            return Ok(());
        }
    };
    let voided = outcome.case;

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

    // Notify the appellant whenever voiding this case automatically overturned an open appeal (`MOD-14`).
    let mut auto_overturned_appeal_dm: Option<(i64, bool)> = None;
    if let Some(ref appeal) = outcome.auto_overturned_appeal
        && let Some(appellant_uid) = from_db_id(appeal.appellant_id)
    {
        let guild_name = ctx
            .cache()
            .guild(guild_id)
            .map(|g| g.name.to_string())
            .unwrap_or_else(|| "the server".to_string());
        let privacy_url = resolve_dm_privacy_url(&state, guild_id.get()).await;
        let dm_note = appeal
            .reviewer_reason
            .as_deref()
            .unwrap_or("Underlying moderation case was voided by staff.");
        let dm_ok = send_appeal_resolution_dm_v2(
            ctx.http(),
            UserId::new(appellant_uid.get()),
            &guild_name,
            appeal.id,
            appeal.case_id,
            &appeal.action,
            "overturned",
            dm_note,
            privacy_url.as_deref(),
        )
        .await;
        auto_overturned_appeal_dm = Some((appeal.id, dm_ok));
    }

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
        "resolved_warning_id": outcome.resolved_warning_id,
        "auto_overturned_appeal_id": outcome.auto_overturned_appeal.as_ref().map(|a| a.id),
        "reason": voided.void_reason.as_deref().unwrap_or(&reason),
    }));
    if let Some(tid) = voided.target_user_id.and_then(from_db_id) {
        audit = audit.target_user_ref(tid.get());
    }
    let _ = db::admin_audit::record(&state.pool, audit).await;

    let voided_action_label = humanize_mod_action(&voided.action);
    let mut log_card = ModLogCard::new(format!("↩️ Case #{case_id} Voided"), Color::TEAL)
        .field("Original Action", voided_action_label.as_ref())
        .field("Voided By", format!("<@{actor_id}>"))
        .field("Discord Reversal", &reversal_status);
    if let Some(wid) = outcome.resolved_warning_id {
        log_card = log_card.field("Linked Warning", format!("#{wid} marked resolved"));
    }
    if let Some((appeal_id, dm_ok)) = auto_overturned_appeal_dm {
        log_card = log_card.field(
            "Linked Appeal",
            format!(
                "Appeal #{appeal_id} auto-overturned ({})",
                if dm_ok { "DM sent" } else { "DMs closed" }
            ),
        );
    }
    if let Some(tid) = voided.target_user_id.and_then(from_db_id) {
        log_card = log_card.field("Target", format!("<@{}> (`{}`)", tid.get(), tid.get()));
    }
    log_card = log_card.block(
        "Void Reason",
        voided.void_reason.as_deref().unwrap_or(&reason),
    );
    send_mod_log_v2(ctx.http(), &state, guild_id, log_card).await;

    let appeal_suffix = match auto_overturned_appeal_dm {
        Some((appeal_id, true)) => format!(" · Appeal #{appeal_id} auto-overturned (DM sent)"),
        Some((appeal_id, false)) => format!(" · Appeal #{appeal_id} auto-overturned (DMs closed)"),
        None => String::new(),
    };
    ctx.say(format!(
        "↩️ Voided Case **#{case_id}** ({voided_action_label}) · {reversal_status}{appeal_suffix}."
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
                        super::ban_events::reconcile_pending_temp_bans(&state, &handle.http, gid).await;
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
                            // Inspect Discord Audit Log before unbanning so an expiring temp-ban
                            // never accidentally lifts a newer native permanent ban (`MOD-19`).
                            let disposition = check_temp_ban_audit_log_disposition(
                                &handle.http, &handle.cache, guild_id, uid, &tb,
                            ).await;
                            let already_lifted = disposition == TempBanAuditDisposition::AlreadyLifted;
                            if disposition == TempBanAuditDisposition::Inconclusive {
                                let attempts = moderation_cases::record_temp_ban_retry_failure(&state.pool, gid, tb.id).await;
                                if matches!(attempts, Ok(n) if n == 1 || n % 5 == 0) {
                                    let card = ModLogCard::new("Temporary Ban Expiry Needs Verification", Color::GOLD)
                                        .field("User", format!("<@{}> (`{}`)", uid.get(), uid.get()))
                                        .field("Status", "Could not verify that the current ban matches this timer. The ban remains in place. Check the Discord ban and audit history before lifting it manually.");
                                    send_mod_log_v2(&handle.http, &state, guild_id, card).await;
                                }
                                continue;
                            }
                            if let TempBanAuditDisposition::SupersededByNewerBan {
                                actor_user_id, reason: newer_reason,
                            } = disposition {
                                let marked = match moderation_cases::mark_temp_ban_lifted_by_id(
                                    &state.pool,
                                    gid,
                                    tb.id,
                                    "Superseded by newer Discord ban (auto-unban skipped)",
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
                                            "Failed to mark superseded temp ban lifted in DB"
                                        );
                                        false
                                    }
                                };
                                if marked {
                                    let newer_actor_label = actor_user_id
                                        .map(|a| format!("<@{a}> (`{a}`)"))
                                        .unwrap_or_else(|| "Unknown staff".to_string());
                                    let _ = db::moderation::record_action(
                                        &state.pool,
                                        gid,
                                        "temp_ban_superseded",
                                        Some(uid.get()),
                                        None,
                                        0,
                                        &format!(
                                            "Temporary ban #{} expired but auto-unban was skipped due to a newer Discord ban",
                                            tb.id
                                        ),
                                    )
                                    .await;
                                    db::admin_audit::record(
                                        &state.pool,
                                        AuditEntry::new(
                                            gid,
                                            AuditCategory::Moderation,
                                            "moderation.temp_ban_superseded",
                                            format!(
                                                "Skipped auto-unban for expired temporary ban #{} due to newer Discord ban",
                                                tb.id
                                            ),
                                        )
                                        .system_actor()
                                        .target_member(uid.get(), format!("User {}", uid.get()))
                                        .details(serde_json::json!({
                                            "temp_ban_id": tb.id,
                                            "case_id": tb.case_id,
                                            "newer_ban_actor_id": actor_user_id.map(|a| a.to_string()),
                                            "newer_ban_reason": newer_reason,
                                        })),
                                    )
                                    .await;
                                    let mut card = ModLogCard::new(
                                        "⚠️ Temporary Ban Auto-Unban Skipped (Newer Ban Detected)",
                                        Color::ORANGE,
                                    )
                                    .field("User", format!("<@{}> (`{}`)", uid.get(), uid.get()))
                                    .field("Newer Ban By", newer_actor_label)
                                    .block(
                                        "Newer Ban Reason",
                                        newer_reason
                                            .as_deref()
                                            .unwrap_or("No reason provided in Discord Audit Log"),
                                    );
                                    card = card.block("Expired Temp-Ban Reason", &tb.reason);
                                    send_mod_log_v2(&handle.http, &state, guild_id, card).await;
                                    info!(
                                        guild_id = gid,
                                        user_id = uid.get(),
                                        temp_ban_id = tb.id,
                                        "Skipped auto-unban for superseded temp ban"
                                    );
                                }
                                continue;
                            }
                            let removal = if already_lifted {
                                Ok(false)
                            } else {
                                // The gateway may have retired or replaced the timer while
                                // we waited for Discord. Recheck before issuing the write.
                                if !matches!(moderation_cases::get_active_temp_ban(&state.pool, gid, uid.get()).await,
                                    Ok(Some(current)) if current.id == tb.id)
                                {
                                    continue;
                                }
                                mark_bot_ban_event(&state, gid, uid.get(), false);
                                match handle.http.remove_ban(guild_id, uid, Some("Temporary ban expired")).await {
                                    Ok(()) => Ok(true),
                                    Err(serenity::Error::Http(ref err)) if err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) => {
                                        clear_bot_ban_event(&state, gid, uid.get(), false);
                                        Ok(false)
                                    }
                                    Err(err) => Err(err),
                                }
                            };
                            match removal {
                                Ok(true) => {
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
                                        db::admin_audit::record(
                                            &state.pool,
                                            AuditEntry::new(
                                                gid,
                                                AuditCategory::Moderation,
                                                "moderation.temp_ban_expired",
                                                format!("Temporary ban #{} expired (unbanned automatically)", tb.id),
                                            )
                                            .system_actor()
                                            .target_member(uid.get(), format!("User {}", uid.get()))
                                            .details(serde_json::json!({
                                                "temp_ban_id": tb.id,
                                                "case_id": tb.case_id,
                                                "status": "unbanned",
                                            })),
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
                                Ok(false) => {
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
                                        db::admin_audit::record(
                                            &state.pool,
                                            AuditEntry::new(
                                                gid,
                                                AuditCategory::Moderation,
                                                "moderation.temp_ban_expired",
                                                format!("Temporary ban #{} expired (already unbanned in Discord)", tb.id),
                                            )
                                            .system_actor()
                                            .target_member(uid.get(), format!("User {}", uid.get()))
                                            .details(serde_json::json!({
                                                "temp_ban_id": tb.id,
                                                "case_id": tb.case_id,
                                                "status": "already_unbanned",
                                            })),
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
                            .field(
                                "Case",
                                format!(
                                    "#{} ({})",
                                    appeal.case_id,
                                    humanize_mod_action(&appeal.action)
                                ),
                            )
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
    use std::cmp::Reverse;

    use super::{
        BanAuditEvent, ModundoIssuerPresence, TempBanAuditDisposition, ban_audit_reason,
        clamp_audit_log_reason, evaluate_modundo_issuer_authority, evaluate_temp_ban_audit_events,
        identify_current_temp_ban,
    };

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

    #[test]
    fn modundo_protects_bot_owner_issuers_and_fails_closed_for_departed_issuers() {
        // Non-bot-owner Admin or Guild Owner cannot void a Bot Owner's case (`MOD-15`).
        assert!(
            evaluate_modundo_issuer_authority(
                false,
                false,
                true,
                Some((50, Reverse(1))),
                true,
                false,
                ModundoIssuerPresence::Departed,
            )
            .is_err()
        );
        assert!(
            evaluate_modundo_issuer_authority(
                false,
                true,
                true,
                Some((100, Reverse(1))),
                true,
                false,
                ModundoIssuerPresence::Departed,
            )
            .is_err()
        );
        // Bot Owner can void a Bot Owner's case.
        assert!(
            evaluate_modundo_issuer_authority(
                true,
                false,
                false,
                None,
                true,
                false,
                ModundoIssuerPresence::Departed,
            )
            .is_ok()
        );

        // Regular (non-Admin) moderator CANNOT void a case whose issuing moderator left (HTTP 404).
        assert!(
            evaluate_modundo_issuer_authority(
                false,
                false,
                false,
                Some((40, Reverse(10))),
                false,
                false,
                ModundoIssuerPresence::Departed,
            )
            .is_err()
        );
        // Administrator CAN void a departed moderator's case (when issuer wasn't Bot/Guild Owner).
        assert!(
            evaluate_modundo_issuer_authority(
                false,
                false,
                true,
                Some((40, Reverse(10))),
                false,
                false,
                ModundoIssuerPresence::Departed,
            )
            .is_ok()
        );
        // Strictly higher-ranked non-Admin mod can void a present lower-ranked non-Admin mod's case.
        assert!(
            evaluate_modundo_issuer_authority(
                false,
                false,
                false,
                Some((20, Reverse(10))),
                false,
                false,
                ModundoIssuerPresence::Present {
                    is_admin: false,
                    top_role_rank: Some((10, Reverse(20))),
                },
            )
            .is_ok()
        );
    }

    #[test]
    fn current_ban_must_match_its_expiring_case() {
        let reason = "Original moderation reason";
        let current = ban_audit_reason(reason, Some(42));
        assert_eq!(
            identify_current_temp_ban(Some(42), reason, Some(&current)),
            Some(TempBanAuditDisposition::ProceedUnban)
        );
        assert!(matches!(
            identify_current_temp_ban(Some(41), reason, Some(&current)),
            Some(TempBanAuditDisposition::SupersededByNewerBan { .. })
        ));
        assert_eq!(
            identify_current_temp_ban(None, reason, Some(&current)),
            Some(TempBanAuditDisposition::Inconclusive)
        );
        assert_eq!(
            identify_current_temp_ban(Some(42), reason, Some(reason)),
            None
        );
        assert!(matches!(
            identify_current_temp_ban(Some(42), reason, None),
            Some(TempBanAuditDisposition::SupersededByNewerBan { .. })
        ));
    }

    #[test]
    fn temp_ban_audit_reconciliation_skips_unban_when_newer_ban_exists() {
        let tb_created = 1_700_000_000i64;
        let bot_id = 999u64;

        // Only the original bot temp-ban entry exists -> proceed with auto-unban.
        assert_eq!(
            evaluate_temp_ban_audit_events(
                tb_created,
                bot_id,
                "Temp ban",
                &[BanAuditEvent {
                    is_ban_add: true,
                    created_unix: tb_created + 2,
                    actor_user_id: Some(bot_id),
                    reason: Some("Temp ban".to_string()),
                }],
            ),
            TempBanAuditDisposition::ProceedUnban
        );

        // User was unbanned and later permanently banned via native Discord UI -> skip auto-unban.
        assert_eq!(
            evaluate_temp_ban_audit_events(
                tb_created,
                bot_id,
                "Temp ban",
                &[
                    BanAuditEvent {
                        is_ban_add: true,
                        created_unix: tb_created,
                        actor_user_id: Some(bot_id),
                        reason: Some("Temp ban".to_string()),
                    },
                    BanAuditEvent {
                        is_ban_add: false,
                        created_unix: tb_created + 60,
                        actor_user_id: Some(555),
                        reason: None,
                    },
                    BanAuditEvent {
                        is_ban_add: true,
                        created_unix: tb_created + 120,
                        actor_user_id: Some(555),
                        reason: Some("Permanent ban for evasion".to_string()),
                    },
                ],
            ),
            TempBanAuditDisposition::SupersededByNewerBan {
                actor_user_id: Some(555),
                reason: Some("Permanent ban for evasion".to_string()),
            }
        );

        assert_eq!(
            evaluate_temp_ban_audit_events(tb_created, bot_id, "Temp ban", &[]),
            TempBanAuditDisposition::Inconclusive
        );

        // A current ban after the last observed unban cannot be attributed to the timer.
        assert_eq!(
            evaluate_temp_ban_audit_events(
                tb_created,
                bot_id,
                "Temp ban",
                &[
                    BanAuditEvent {
                        is_ban_add: true,
                        created_unix: tb_created + 120,
                        actor_user_id: Some(555),
                        reason: Some("Native ban".to_string()),
                    },
                    BanAuditEvent {
                        is_ban_add: false,
                        created_unix: tb_created + 240,
                        actor_user_id: Some(555),
                        reason: None,
                    },
                ],
            ),
            TempBanAuditDisposition::Inconclusive
        );
    }
}

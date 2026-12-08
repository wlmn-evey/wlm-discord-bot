use poise::serenity_prelude as serenity;
use serenity::Color;

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::warnings::WarningFilter;
use crate::serde_snowflake::{from_db_id, normalize_reason, truncate_chars};

use super::auth::{is_staff_moderator, resolve_live_member};
use super::flag_resolve_modal::{WarningAction, verify_actor_warning_action};
use super::mod_log::{ModLogCard, resolve_item_button, send_mod_log_v2};

async fn autocomplete_flags_by_state<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
    active_only: Option<bool>,
) -> serenity::CreateAutocompleteResponse<'a> {
    let Some(guild_id) = ctx.guild_id() else {
        return serenity::CreateAutocompleteResponse::new();
    };
    if !is_staff_moderator(ctx).await {
        return serenity::CreateAutocompleteResponse::new();
    }
    let trimmed = partial.trim();
    let stripped = trimmed.strip_prefix('#').unwrap_or(trimmed).trim();
    let exact_id = stripped.parse::<i64>().ok().filter(|&id| id > 0);
    let search = (!stripped.is_empty() && exact_id.is_none()).then_some(stripped);

    let mut rows = Vec::new();
    if let Some(id) = exact_id
        && let Ok(Some(exact)) =
            db::warnings::get_warning_by_id(&ctx.data().pool, guild_id.get(), id).await
        && active_only.is_none_or(|a| exact.is_active == a)
    {
        rows.push(exact);
    }

    let (recent, _) = db::warnings::list_warnings_filtered(
        &ctx.data().pool,
        guild_id.get(),
        &WarningFilter {
            active_only,
            search,
            limit: 50,
            offset: 0,
            ..Default::default()
        },
    )
    .await
    .unwrap_or_default();
    let needle = stripped.to_lowercase();
    for w in recent {
        if rows.iter().any(|existing| existing.id == w.id) {
            continue;
        }
        if needle.is_empty()
            || w.id.to_string().contains(&needle)
            || w.reason.to_lowercase().contains(&needle)
        {
            rows.push(w);
        }
    }
    let choices: Vec<serenity::AutocompleteChoice<'a>> = rows
        .into_iter()
        .take(25)
        .map(|w| {
            let label = truncate_chars(
                &format!("#{} [{}] {}", w.id, w.warning_type.to_uppercase(), w.reason),
                95,
            );
            serenity::AutocompleteChoice::new(label, w.id as u64)
        })
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

async fn autocomplete_active_flags<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    autocomplete_flags_by_state(ctx, partial, Some(true)).await
}

async fn autocomplete_resolved_flags<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    autocomplete_flags_by_state(ctx, partial, Some(false)).await
}

pub(super) async fn autocomplete_all_flags<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    autocomplete_flags_by_state(ctx, partial, None).await
}

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum FlagResolveOutcomeChoice {
    #[name = "Addressed"]
    Addressed,
    #[name = "False Alarm"]
    FalseAlarm,
    #[name = "Escalated"]
    Escalated,
}

impl FlagResolveOutcomeChoice {
    fn as_key(self) -> &'static str {
        match self {
            Self::Addressed => "addressed",
            Self::FalseAlarm => "false_alarm",
            Self::Escalated => "escalated",
        }
    }

    fn as_label(self) -> &'static str {
        match self {
            Self::Addressed => "Addressed",
            Self::FalseAlarm => "False Alarm",
            Self::Escalated => "Escalated",
        }
    }
}

/// Mark an active channel flag or warning as resolved.
#[poise::command(slash_command, guild_only, rename = "resolve-flag")]
pub async fn resolve_flag(
    ctx: BotContext<'_>,
    #[description = "ID of the active flag or warning"]
    #[min = 1]
    #[autocomplete = "autocomplete_active_flags"]
    id: i64,
    #[description = "Optional note on how it was handled"]
    #[max_length = 300]
    note: Option<String>,
    #[description = "Optional resolution outcome (Addressed, False Alarm, or Escalated)"]
    outcome: Option<FlagResolveOutcomeChoice>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can resolve flags or warnings.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let Some(existing) =
        db::warnings::get_warning_by_id(&ctx.data().pool, guild_id.get(), id).await?
    else {
        ctx.say(format!("Couldn't find a flag or warning with ID `#{id}`."))
            .await?;
        return Ok(());
    };
    let (kind, kind_lower) = if existing.user_id.is_some() {
        ("Warning", "warning")
    } else {
        ("Flag", "flag")
    };
    let Some(actor) = resolve_live_member(ctx, guild_id, ctx.author().id, None).await else {
        ctx.say("Couldn't verify your server roles right now.")
            .await?;
        return Ok(());
    };
    if let Err(msg) = verify_actor_warning_action(
        ctx.http(),
        ctx.cache(),
        &ctx.data(),
        guild_id,
        &actor,
        &existing,
        WarningAction::Resolve,
    )
    .await
    {
        ctx.say(msg).await?;
        return Ok(());
    }
    if !existing.is_active {
        ctx.say(format!("{kind} **#{id}** is already resolved."))
            .await?;
        return Ok(());
    }

    let outcome_key = outcome.map(FlagResolveOutcomeChoice::as_key);
    let outcome_label = outcome.map(FlagResolveOutcomeChoice::as_label);
    let raw_note = note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 300));
    let cleaned_note = match (outcome_label, raw_note) {
        (Some(lbl), Some(n)) => Some(truncate_chars(&format!("[{lbl}] {n}"), 300)),
        (Some(lbl), None) => Some(format!("[{lbl}]")),
        (None, Some(n)) => Some(n),
        (None, None) => None,
    };

    let resolved = db::warnings::resolve_warning_with_outcome(
        &ctx.data().pool,
        guild_id.get(),
        id,
        ctx.author().id.get(),
        cleaned_note.as_deref(),
        outcome_key,
    )
    .await?;

    if !resolved {
        ctx.say(format!("{kind} **#{id}** was already resolved."))
            .await?;
        return Ok(());
    }

    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = existing.channel_id.and_then(from_db_id).map(|n| n.get());
    let audit_reason = match &cleaned_note {
        Some(n) => format!("Resolved {kind_lower} #{id}: {n}"),
        None => format!("Resolved {kind_lower} #{id}"),
    };

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "flag_resolved",
        target_uid,
        target_cid,
        ctx.author().id.get(),
        &audit_reason,
    )
    .await?;
    let mut audit = crate::bot::audit_entry(
        ctx,
        guild_id.get(),
        db::admin_audit::AuditCategory::Moderation,
        "moderation.flag_resolved",
        format!("Resolved {kind_lower} #{id}"),
    )
    .target(
        db::admin_audit::AuditTargetType::Flag,
        id.to_string(),
        format!("{kind} #{id}"),
    )
    .details(serde_json::json!({
        "flag_id": id,
        "kind": kind_lower,
        "outcome": outcome_key,
        "has_note": cleaned_note.is_some(),
    }));
    if let Some(uid) = target_uid {
        audit = audit.target_user_ref(uid);
    }
    db::admin_audit::record(&ctx.data().pool, audit).await;

    crate::bot::flag_abuse::on_channel_flag_resolved(
        &ctx.data(),
        guild_id.get(),
        &existing,
        outcome_key,
    )
    .await;

    let mut log_card = ModLogCard::new(format!("✅ {kind} #{id} Resolved"), Color::DARK_GREEN)
        .field("Resolved By", format!("<@{}>", ctx.author().id.get()));
    if let Some(lbl) = outcome_label {
        log_card = log_card.field("Outcome", lbl);
    }
    if let Some(uid) = target_uid {
        log_card = log_card.field("Member", format!("<@{uid}>"));
    }
    if let Some(cid) = target_cid {
        log_card = log_card.field("Channel", format!("<#{cid}>"));
    }
    log_card = log_card.field("Original Reason", normalize_reason(&existing.reason, 400));
    if let Some(n) = &cleaned_note {
        log_card = log_card.block("Resolution Note", n);
    }
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;
    let resolver_name = super::auth::invoker_display_name(ctx).await;
    let synced_label = match outcome_label {
        Some(lbl) => format!("Resolved ({lbl}) by {resolver_name}"),
        None => format!("Resolved by {resolver_name}"),
    };
    super::flag_resolve_modal::sync_resolved_mod_log_button(ctx.http(), &existing, synced_label)
        .await;

    let reply_msg = match outcome_label {
        Some(lbl) => format!("✅ Marked {kind_lower} **#{id}** as resolved (**{lbl}**)."),
        None => format!("✅ Marked {kind_lower} **#{id}** as resolved."),
    };
    ctx.say(reply_msg).await?;
    Ok(())
}

/// Reopen a resolved channel flag or warning.
#[poise::command(slash_command, guild_only, rename = "reopen-flag")]
pub async fn reopen_flag(
    ctx: BotContext<'_>,
    #[description = "ID of the resolved flag or warning"]
    #[min = 1]
    #[autocomplete = "autocomplete_resolved_flags"]
    id: i64,
    #[description = "Why you're reopening it (optional)"]
    #[max_length = 300]
    reason: Option<String>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can reopen flags or warnings.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let Some(existing) =
        db::warnings::get_warning_by_id(&ctx.data().pool, guild_id.get(), id).await?
    else {
        ctx.say(format!("Couldn't find a flag or warning with ID `#{id}`."))
            .await?;
        return Ok(());
    };
    let (kind, kind_lower) = if existing.user_id.is_some() {
        ("Warning", "warning")
    } else {
        ("Flag", "flag")
    };
    let Some(actor) = resolve_live_member(ctx, guild_id, ctx.author().id, None).await else {
        ctx.say("Couldn't verify your server roles right now.")
            .await?;
        return Ok(());
    };
    if let Err(msg) = verify_actor_warning_action(
        ctx.http(),
        ctx.cache(),
        &ctx.data(),
        guild_id,
        &actor,
        &existing,
        WarningAction::Reopen,
    )
    .await
    {
        ctx.say(msg).await?;
        return Ok(());
    }
    if existing.is_active {
        ctx.say(format!("{kind} **#{id}** is already open."))
            .await?;
        return Ok(());
    }

    let reopened = db::warnings::reopen_warning(&ctx.data().pool, guild_id.get(), id).await?;
    if !reopened {
        ctx.say(format!("Couldn't reopen {kind_lower} **#{id}**."))
            .await?;
        return Ok(());
    }

    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = existing.channel_id.and_then(from_db_id).map(|n| n.get());
    let note = reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("Reopened {kind_lower} #{id}: {}", truncate_chars(s, 300)))
        .unwrap_or_else(|| format!("Reopened {kind_lower} #{id}"));

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "flag_reopened",
        target_uid,
        target_cid,
        ctx.author().id.get(),
        &note,
    )
    .await?;
    let mut audit = crate::bot::audit_entry(
        ctx,
        guild_id.get(),
        db::admin_audit::AuditCategory::Moderation,
        "moderation.flag_reopened",
        format!("Reopened {kind_lower} #{id}"),
    )
    .target(
        db::admin_audit::AuditTargetType::Flag,
        id.to_string(),
        format!("{kind} #{id}"),
    )
    .details(serde_json::json!({
        "flag_id": id,
        "kind": kind_lower,
        "has_reason": reason.as_deref().is_some_and(|s| !s.trim().is_empty()),
    }));
    if let Some(uid) = target_uid {
        audit = audit.target_user_ref(uid);
    }
    db::admin_audit::record(&ctx.data().pool, audit).await;

    let mut log_card = ModLogCard::new(format!("🔁 {kind} #{id} Reopened"), Color::ORANGE)
        .field("Reopened By", format!("<@{}>", ctx.author().id.get()));
    if let Some(uid) = target_uid {
        log_card = log_card.field("Member", format!("<@{uid}>"));
    }
    if let Some(cid) = target_cid {
        log_card = log_card.field("Channel", format!("<#{cid}>"));
    }
    log_card = log_card
        .field("Original Reason", normalize_reason(&existing.reason, 400))
        .block("Details", &note)
        .button(resolve_item_button(id, existing.user_id.is_some()));
    if let Some((ch_id, msg_id)) =
        send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await
    {
        let _ = db::warnings::set_warning_log_message(
            &ctx.data().pool,
            guild_id.get(),
            id,
            ch_id.get(),
            msg_id.get(),
        )
        .await;
    }

    ctx.say(format!("🔁 Reopened {kind_lower} **#{id}**."))
        .await?;
    Ok(())
}

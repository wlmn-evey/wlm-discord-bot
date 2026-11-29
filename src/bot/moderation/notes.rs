use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, CreateEmbed, CreateEmbedFooter, User};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::moderation::ModerationLogFilter;
use crate::serde_snowflake::{format_discord_timestamp, from_db_id, tail_chars, truncate_chars};

use super::auth::{invoker_display_name, is_staff_moderator};

/// Add a private staff note to any user's profile (including departed members).
#[poise::command(slash_command, guild_only)]
pub async fn note(
    ctx: BotContext<'_>,
    #[description = "User to annotate"] user: User,
    #[description = "Staff note content"]
    #[max_length = 450]
    text: String,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to add staff notes.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    let trimmed = text.trim();
    if trimmed.is_empty() {
        ctx.send(
            poise::CreateReply::default()
                .content("Staff note text cannot be blank.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    let safe_text = truncate_chars(trimmed, 450);
    let author_name = invoker_display_name(ctx).await;
    let target_name = ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&user.id)
                .map(|m| m.display_name().to_string())
        })
        .unwrap_or_else(|| user.display_name().to_string());

    let inserted = db::notes::add_note(
        &ctx.data().pool,
        guild_id.get(),
        user.id.get(),
        ctx.author().id.get(),
        &author_name,
        &safe_text,
    )
    .await?;

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "note",
        Some(user.id.get()),
        None,
        ctx.author().id.get(),
        &safe_text,
    )
    .await?;

    ctx.say(format!(
        "📝 Added staff note **#{}** to **{target_name}**.",
        inserted.id
    ))
    .await?;
    Ok(())
}

/// View private staff notes for any user (including departed members).
#[poise::command(slash_command, guild_only)]
pub async fn notes(
    ctx: BotContext<'_>,
    #[description = "User whose staff notes to inspect"] user: User,
    #[description = "Page number (10 notes per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to view staff notes.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let target_name = ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&user.id)
                .map(|m| m.display_name().to_string())
        })
        .unwrap_or_else(|| user.display_name().to_string());

    let page_num = page.unwrap_or(1).clamp(1, 100);
    let per_page = 10i64;
    let offset = (page_num - 1) * per_page;

    let rows = db::notes::list_notes(
        &ctx.data().pool,
        guild_id.get(),
        user.id.get(),
        per_page,
        offset,
    )
    .await?;
    let total = db::notes::count_notes(&ctx.data().pool, guild_id.get(), user.id.get()).await?;
    let total_pages = ((total + per_page - 1) / per_page).max(1);

    let legacy_notes = db::levels::get_user(&ctx.data().pool, user.id.get(), guild_id.get())
        .await?
        .map(|p| p.notes)
        .filter(|s| !s.trim().is_empty());

    let mut sections = Vec::new();
    if !rows.is_empty() {
        let formatted = rows
            .iter()
            .map(|n| {
                let ts = format_discord_timestamp(&n.created_at);
                format!(
                    "**#{}** ({ts} by <@{}>): {}",
                    n.id,
                    n.author_id,
                    truncate_chars(&n.content, 300)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        sections.push(formatted);
    }
    if page_num == 1
        && let Some(legacy) = legacy_notes
    {
        sections.push(format!("**Legacy Notes:**\n{}", tail_chars(&legacy, 1200)));
    }

    let description = if sections.is_empty() {
        format!("No staff notes recorded for **{target_name}**.")
    } else {
        truncate_chars(&sections.join("\n\n"), 3900)
    };

    let embed = CreateEmbed::new()
        .title(format!("Staff Notes: {target_name} ({total} total)"))
        .description(description)
        .color(Color::BLUE)
        .footer(CreateEmbedFooter::new(format!(
            "Page {page_num} of {total_pages} · Use /delnote <id> to remove a note"
        )));

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Delete a staff note by its numeric ID.
#[poise::command(slash_command, guild_only)]
pub async fn delnote(
    ctx: BotContext<'_>,
    #[description = "ID of the staff note to delete"] id: i64,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to delete staff notes.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let Some(deleted) = db::notes::delete_note(&ctx.data().pool, guild_id.get(), id).await? else {
        ctx.say(format!("No staff note found with ID `#{id}`."))
            .await?;
        return Ok(());
    };

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "note_deleted",
        from_db_id(deleted.user_id).map(|n| n.get()),
        None,
        ctx.author().id.get(),
        &format!("Deleted staff note #{id}"),
    )
    .await?;

    ctx.say(format!("🗑️ Deleted staff note **#{id}**.")).await?;
    Ok(())
}

async fn autocomplete_modlog_actions<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse {
    let Some(guild_id) = ctx.guild_id() else {
        return serenity::CreateAutocompleteResponse::new();
    };
    if !is_staff_moderator(ctx).await {
        return serenity::CreateAutocompleteResponse::new();
    }
    let actions = db::moderation::list_distinct_actions(&ctx.data().pool, guild_id.get())
        .await
        .unwrap_or_default();
    let needle = partial.trim().to_lowercase();
    let choices: Vec<serenity::AutocompleteChoice> = actions
        .into_iter()
        .filter(|a| needle.is_empty() || a.to_lowercase().contains(&needle))
        .take(25)
        .map(|a| serenity::AutocompleteChoice::new(a.clone(), a))
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

/// View combined moderation history (warnings, timeouts, kicks, bans, flags) in Discord.
#[poise::command(slash_command, guild_only)]
pub async fn modlogs(
    ctx: BotContext<'_>,
    #[description = "Optional user to filter history by"] user: Option<User>,
    #[description = "Optional action filter (e.g., warn_red, timeout, kick, ban, flag_red)"]
    #[autocomplete = "autocomplete_modlog_actions"]
    #[max_length = 40]
    action: Option<String>,
    #[description = "Page number (15 entries per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to view moderation logs.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let page_num = page.unwrap_or(1).clamp(1, 100);
    let per_page = 15i64;
    let offset = (page_num - 1) * per_page;

    let (rows, total) = db::moderation::list_actions_filtered(
        &ctx.data().pool,
        guild_id.get(),
        &ModerationLogFilter {
            action: action.as_deref(),
            target_user_id: user.as_ref().map(|u| u.id.get()),
            limit: per_page,
            offset,
            ..Default::default()
        },
    )
    .await?;
    let total_pages = ((total + per_page - 1) / per_page).max(1);

    let description = if rows.is_empty() {
        "No matching moderation logs found.".to_string()
    } else {
        let joined = rows
            .iter()
            .map(|r| {
                let ts = format_discord_timestamp(&r.created_at);
                let target = match (r.target_user_id, r.channel_id) {
                    (Some(uid), _) => format!(" <@{uid}>"),
                    (None, Some(cid)) => format!(" <#{cid}>"),
                    _ => String::new(),
                };
                format!(
                    "**`{}`**{target} · by <@{}> ({ts}) — {}",
                    r.action,
                    r.moderator_id,
                    truncate_chars(&r.reason, 130)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        truncate_chars(&joined, 3900)
    };

    let title = match &user {
        Some(u) => {
            let name = ctx
                .cache()
                .guild(guild_id)
                .and_then(|g| g.members.get(&u.id).map(|m| m.display_name().to_string()))
                .unwrap_or_else(|| u.display_name().to_string());
            format!("📋 Mod History: {name} ({total} total)")
        }
        None => format!("📋 Server Moderation Logs ({total} total)"),
    };

    let embed = CreateEmbed::new()
        .title(title)
        .description(description)
        .color(Color::DARK_BLUE)
        .footer(CreateEmbedFooter::new(format!(
            "Page {page_num} of {total_pages}"
        )));

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    Color, ComponentInteractionCollector, CreateAllowedMentions, CreateComponent, CreateEmbed,
    CreateEmbedFooter, GuildId, User,
};

use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, container, divider, edit_v2_deferred, pagination_row,
    revoked_access_card, safe_v2_text, send_v2_deferred, spawn_ephemeral_click_notice, text,
    update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::moderation::ModerationLogFilter;
use crate::serde_snowflake::{format_discord_timestamp, from_db_id, tail_chars, truncate_chars};
use tracing::warn;

use super::auth::{
    invoker_display_name, is_staff_moderator, member_is_staff_moderator, resolve_live_member,
};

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
) -> serenity::CreateAutocompleteResponse<'a> {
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
    let choices: Vec<serenity::AutocompleteChoice<'a>> = actions
        .into_iter()
        .filter(|a| needle.is_empty() || a.to_lowercase().contains(&needle))
        .take(25)
        .map(|a| serenity::AutocompleteChoice::new(a.clone(), a))
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

async fn render_modlogs_card<'a>(
    pool: &sqlx::SqlitePool,
    guild_id: GuildId,
    title_prefix: &str,
    target_user_id: Option<u64>,
    action: Option<&str>,
    page: i64,
    controls: Option<(&str, &str, &str)>,
) -> Result<(Vec<CreateComponent<'a>>, i64, i64), BotError> {
    let per_page = 12i64;
    let (_, total) = db::moderation::list_actions_filtered(
        pool,
        guild_id.get(),
        &ModerationLogFilter {
            action,
            target_user_id,
            limit: 1,
            offset: 0,
            ..Default::default()
        },
    )
    .await?;
    let total_pages = ((total + per_page - 1) / per_page).max(1);
    let current_page = page.clamp(1, total_pages);
    let offset = (current_page - 1) * per_page;

    let (rows, _) = db::moderation::list_actions_filtered(
        pool,
        guild_id.get(),
        &ModerationLogFilter {
            action,
            target_user_id,
            limit: per_page,
            offset,
            ..Default::default()
        },
    )
    .await?;

    let body = if rows.is_empty() {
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
        safe_v2_text(&joined, 3_400)
    };

    let mut children = vec![
        text(format!("## 📋 {title_prefix} ({total} total)")),
        divider(),
        text(body),
    ];

    if let Some((prev_id, ind_id, next_id)) = controls
        && total_pages > 1
    {
        children.push(divider());
        children.push(pagination_row(
            prev_id,
            ind_id,
            next_id,
            current_page,
            total_pages,
        ));
    } else {
        children.push(text(format!("-# Page {current_page} of {total_pages}")));
    }

    Ok((
        vec![container(Color::from_rgb(59, 130, 246), children)],
        current_page,
        total_pages,
    ))
}

/// View combined moderation history (warnings, timeouts, kicks, bans, flags) with live V2 pagination.
#[poise::command(slash_command, guild_only)]
pub async fn modlogs(
    ctx: BotContext<'_>,
    #[description = "Optional user to filter history by"] user: Option<User>,
    #[description = "Optional action filter (e.g., warn_red, timeout, kick, ban, flag_red)"]
    #[autocomplete = "autocomplete_modlog_actions"]
    #[max_length = 40]
    action: Option<String>,
    #[description = "Page number (12 entries per page)"]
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

    let title_prefix = match &user {
        Some(u) => {
            let name = ctx
                .cache()
                .guild(guild_id)
                .and_then(|g| g.members.get(&u.id).map(|m| m.display_name().to_string()))
                .unwrap_or_else(|| u.display_name().to_string());
            format!("Mod History: {name}")
        }
        None => "Server Moderation Logs".to_string(),
    };
    let target_uid = user.as_ref().map(|u| u.id.get());

    let inv_id = ctx.id();
    let prev_id = format!("modlogs_prev_{inv_id}");
    let ind_id = format!("modlogs_ind_{inv_id}");
    let next_id = format!("modlogs_next_{inv_id}");

    let state = ctx.data();
    let (components, mut current_page, mut total_pages) = render_modlogs_card(
        &state.pool,
        guild_id,
        &title_prefix,
        target_uid,
        action.as_deref(),
        page.unwrap_or(1).clamp(1, 100),
        Some((&prev_id, &ind_id, &next_id)),
    )
    .await?;

    send_v2_deferred(ctx, components, CreateAllowedMentions::new()).await?;
    if total_pages <= 1 {
        return Ok(());
    }

    let caller_id = ctx.author().id;
    let p_f = prev_id.clone();
    let n_f = next_id.clone();
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let cid = i.data.custom_id.as_str();
            cid == p_f || cid == n_f
        })
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let mut revoked = false;
    loop {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => None,
            res = tokio::time::timeout_at(deadline, stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break;
        };
        if comp.user.id != caller_id {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Only the moderator who ran `/modlogs` can change pages.",
            );
            continue;
        }
        let still_mod = comp.guild_id == Some(guild_id)
            && resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref())
                .await
                .is_some_and(|m| member_is_staff_moderator(ctx.cache(), guild_id, &m, &state));
        if !still_mod {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Your moderator permissions changed; please run `/modlogs` again.",
            );
            revoked = true;
            break;
        }
        if comp.data.custom_id.as_str() == prev_id {
            current_page = (current_page - 1).max(1);
        } else {
            current_page = (current_page + 1).min(total_pages);
        }
        match render_modlogs_card(
            &state.pool,
            guild_id,
            &title_prefix,
            target_uid,
            action.as_deref(),
            current_page,
            Some((&prev_id, &ind_id, &next_id)),
        )
        .await
        {
            Ok((updated, p, tp)) => {
                current_page = p;
                total_pages = tp;
                let _ =
                    update_v2_component(ctx.http(), &comp, updated, CreateAllowedMentions::new())
                        .await;
            }
            Err(err) => {
                warn!(error = %err, "Failed to render /modlogs page");
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Database error refreshing moderation logs; please try again.",
                );
            }
        }
    }

    let still_mod_on_exit = !revoked
        && ctx
            .cache()
            .guild(guild_id)
            .and_then(|g| g.members.get(&caller_id).cloned())
            .is_some_and(|m| member_is_staff_moderator(ctx.cache(), guild_id, &m, &state));

    if !still_mod_on_exit {
        edit_v2_deferred(
            ctx,
            revoked_access_card("Your moderator permissions changed; this view has been closed."),
            CreateAllowedMentions::new(),
        )
        .await;
    } else if let Ok((final_card, _, _)) = render_modlogs_card(
        &state.pool,
        guild_id,
        &title_prefix,
        target_uid,
        action.as_deref(),
        current_page,
        None,
    )
    .await
    {
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}

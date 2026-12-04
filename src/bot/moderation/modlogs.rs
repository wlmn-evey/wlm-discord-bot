use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    Color, ComponentInteractionCollector, ComponentInteractionDataKind, CreateAllowedMentions,
    CreateComponent, CreateSelectMenu, CreateSelectMenuKind, CreateSelectMenuOption,
    GenericChannelId, GuildId, Member, User, UserId,
};
use tracing::warn;

use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, container, divider, edit_v2_deferred, pagination_row,
    revoked_access_card, safe_v2_text, select_row, send_v2_deferred, spawn_ephemeral_click_notice,
    text, update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::moderation::ModerationLogFilter;
use crate::serde_snowflake::{format_discord_timestamp, from_db_id, truncate_chars};
use crate::state::AppState;

use super::auth::{
    cached_user_is_staff_moderator, can_actor_view_staff_notes_for, is_staff_moderator,
    member_is_staff_moderator, resolve_live_member,
};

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModLogCategory {
    All,
    Disciplinary,
    WarningsFlags,
    Removals,
    Channels,
    Notes,
    OnboardingAdmin,
}

impl ModLogCategory {
    fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Disciplinary => "disciplinary",
            Self::WarningsFlags => "warnings_flags",
            Self::Removals => "removals",
            Self::Channels => "channels",
            Self::Notes => "notes",
            Self::OnboardingAdmin => "onboarding_admin",
        }
    }

    fn from_key(key: &str) -> Self {
        match key {
            "disciplinary" => Self::Disciplinary,
            "warnings_flags" => Self::WarningsFlags,
            "removals" => Self::Removals,
            "channels" => Self::Channels,
            "notes" => Self::Notes,
            "onboarding_admin" => Self::OnboardingAdmin,
            _ => Self::All,
        }
    }

    fn db_category(self) -> Option<&'static str> {
        match self {
            Self::WarningsFlags => Some("warnings_flags"),
            Self::Removals => Some("removals"),
            Self::Channels => Some("channels"),
            Self::Notes => Some("notes"),
            Self::OnboardingAdmin => Some("onboarding_admin"),
            Self::All | Self::Disciplinary => None,
        }
    }
}

struct ModLogsQueryCtx {
    title_prefix: String,
    target_user_id: Option<u64>,
    moderator_id: Option<u64>,
    channel_id: Option<u64>,
    action: Option<String>,
    search: Option<String>,
}

struct ModLogsControls<'a> {
    cat_id: &'a str,
    prev_id: &'a str,
    ind_id: &'a str,
    next_id: &'a str,
}

const REDACTED_MODLOG_NOTE_REASON: &str = "[Private staff note hidden for your role level]";

fn can_actor_view_note_modlog(
    cache: &serenity::Cache,
    guild_id: GuildId,
    actor: Option<&Member>,
    target_user_id: Option<i64>,
    state: &AppState,
) -> bool {
    let Some(actor_member) = actor else {
        return false;
    };
    if let Some(tid) = target_user_id.and_then(from_db_id) {
        return can_actor_view_staff_notes_for(
            cache,
            guild_id,
            actor_member,
            UserId::new(tid.get()),
            state,
        );
    }
    if state
        .config
        .bot_owner_ids
        .contains(&actor_member.user.id.get())
    {
        return true;
    }
    cache.guild(guild_id).is_some_and(|guild| {
        guild.owner_id == actor_member.user.id
            || guild.member_permissions(actor_member).administrator()
    })
}

#[allow(clippy::too_many_arguments)]
async fn render_modlogs_card<'a>(
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    actor: Option<&Member>,
    q: &ModLogsQueryCtx,
    category: ModLogCategory,
    page: i64,
    controls: Option<ModLogsControls<'_>>,
) -> Result<(Vec<CreateComponent<'a>>, i64, i64), BotError> {
    let pool = &state.pool;
    let per_page = 12i64;
    let disciplinary_only = matches!(category, ModLogCategory::Disciplinary);
    let db_cat = category.db_category();

    let (_, mut total) = db::moderation::list_actions_filtered(
        pool,
        guild_id.get(),
        &ModerationLogFilter {
            action: q.action.as_deref(),
            category: db_cat,
            target_user_id: q.target_user_id,
            moderator_id: q.moderator_id,
            channel_id: q.channel_id,
            search: q.search.as_deref(),
            disciplinary_only,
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
            action: q.action.as_deref(),
            category: db_cat,
            target_user_id: q.target_user_id,
            moderator_id: q.moderator_id,
            channel_id: q.channel_id,
            search: q.search.as_deref(),
            disciplinary_only,
            limit: per_page,
            offset,
            ..Default::default()
        },
    )
    .await?;

    let search_needle = q.search.as_deref().map(str::to_lowercase);
    let mut rendered_lines = Vec::with_capacity(rows.len());
    let mut hidden_search_hits = 0i64;
    for r in &rows {
        let is_note = matches!(r.action.as_str(), "note" | "note_deleted");
        let hide_note =
            is_note && !can_actor_view_note_modlog(cache, guild_id, actor, r.target_user_id, state);
        if hide_note
            && let Some(ref needle) = search_needle
            && !r.action.to_lowercase().contains(needle)
        {
            hidden_search_hits += 1;
            continue;
        }
        let ts = format_discord_timestamp(&r.created_at);
        let target = match (r.target_user_id, r.channel_id) {
            (Some(uid), _) => format!(" <@{uid}>"),
            (None, Some(cid)) => format!(" <#{cid}>"),
            _ => String::new(),
        };
        let mod_actor = super::auth::format_moderator_mention(r.moderator_id);
        let void_badge = if r.voided_at.is_some() {
            " `[VOIDED]`"
        } else {
            ""
        };
        let reason_display = if hide_note {
            REDACTED_MODLOG_NOTE_REASON.to_string()
        } else {
            truncate_chars(&r.reason, 115)
        };
        rendered_lines.push(format!(
            "**#{}** **`{}`**{void_badge}{target} · by {mod_actor} ({ts}): {reason_display}",
            r.id, r.action,
        ));
    }
    total = (total - hidden_search_hits).max(0);

    let body = if rendered_lines.is_empty() {
        "No matching moderation logs found.".to_string()
    } else {
        safe_v2_text(&rendered_lines.join("\n"), 3_300)
    };

    let mut chips = Vec::new();
    if let Some(mid) = q.moderator_id {
        chips.push(format!("Mod: <@{mid}>"));
    }
    if let Some(cid) = q.channel_id {
        chips.push(format!("Channel: <#{cid}>"));
    }
    if let Some(ref act) = q.action {
        chips.push(format!("Action: `{act}`"));
    }
    if let Some(ref s) = q.search {
        chips.push(format!("Search: \"{}\"", truncate_chars(s, 30)));
    }
    let heading = if chips.is_empty() {
        format!("## 📋 {} ({total} total)", q.title_prefix)
    } else {
        format!(
            "## 📋 {} ({total} total)\n{}",
            q.title_prefix,
            chips.join(" · ")
        )
    };

    let mut children = vec![text(heading), divider(), text(body)];

    if let Some(ctrl) = controls {
        children.push(divider());
        let ck = category.key();
        let cat_opts = vec![
            CreateSelectMenuOption::new("📋 All Actions", "all").default_selection(ck == "all"),
            CreateSelectMenuOption::new("🛡️ Disciplinary Only", "disciplinary")
                .default_selection(ck == "disciplinary"),
            CreateSelectMenuOption::new("⚠️ Warnings & Flags", "warnings_flags")
                .default_selection(ck == "warnings_flags"),
            CreateSelectMenuOption::new("🔨 Timeouts, Kicks & Bans", "removals")
                .default_selection(ck == "removals"),
            CreateSelectMenuOption::new("🔒 Channel Locks, Slowmode & Purge", "channels")
                .default_selection(ck == "channels"),
            CreateSelectMenuOption::new("📝 Staff Notes", "notes").default_selection(ck == "notes"),
            CreateSelectMenuOption::new("⚙️ Onboarding & Admin", "onboarding_admin")
                .default_selection(ck == "onboarding_admin"),
        ];
        children.push(select_row(
            CreateSelectMenu::new(
                ctrl.cat_id.to_string(),
                CreateSelectMenuKind::String {
                    options: cat_opts.into(),
                },
            )
            .placeholder("Filter by category..."),
        ));
        if total_pages > 1 {
            children.push(pagination_row(
                ctrl.prev_id,
                ctrl.ind_id,
                ctrl.next_id,
                current_page,
                total_pages,
            ));
        }
        children.push(text(format!(
            "-# Page {current_page} of {total_pages} · Controls expire after 2m."
        )));
    } else {
        children.push(text(format!("-# Page {current_page} of {total_pages}")));
    }

    Ok((
        vec![container(Color::from_rgb(59, 130, 246), children)],
        current_page,
        total_pages,
    ))
}

/// Browse mod history with member, moderator, channel, search, and category filters.
#[poise::command(slash_command, guild_only)]
#[allow(clippy::too_many_arguments)]
pub async fn modlogs(
    ctx: BotContext<'_>,
    #[description = "Only show logs targeting this person (optional)"] user: Option<User>,
    #[description = "Only show actions taken by this moderator (optional)"] moderator: Option<User>,
    #[description = "Only show actions in this channel (optional)"] channel: Option<
        GenericChannelId,
    >,
    #[description = "Filter by exact action type (optional)"]
    #[autocomplete = "autocomplete_modlog_actions"]
    #[max_length = 40]
    action: Option<String>,
    #[description = "Search reason text (optional)"]
    #[max_length = 80]
    search: Option<String>,
    #[description = "Hide routine onboarding/admin events (default: false)"]
    disciplinary_only: Option<bool>,
    #[description = "Page number (12 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can view mod logs.")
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

    let mut q = ModLogsQueryCtx {
        title_prefix,
        target_user_id: user.as_ref().map(|u| u.id.get()),
        moderator_id: moderator.as_ref().map(|u| u.id.get()),
        channel_id: channel.map(|c| c.get()),
        action: action
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        search: search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    };

    let mut category = if disciplinary_only.unwrap_or(false) {
        ModLogCategory::Disciplinary
    } else {
        ModLogCategory::All
    };

    let inv_id = ctx.id();
    let cat_id = format!("modlogs_cat_{inv_id}");
    let prev_id = format!("modlogs_prev_{inv_id}");
    let ind_id = format!("modlogs_ind_{inv_id}");
    let next_id = format!("modlogs_next_{inv_id}");
    let make_ctrl = || ModLogsControls {
        cat_id: &cat_id,
        prev_id: &prev_id,
        ind_id: &ind_id,
        next_id: &next_id,
    };

    let state = ctx.data();
    let caller_id = ctx.author().id;
    let initial_actor = resolve_live_member(ctx, guild_id, caller_id, None).await;
    let (components, mut current_page, mut total_pages) = render_modlogs_card(
        ctx.cache(),
        &state,
        guild_id,
        initial_actor.as_ref(),
        &q,
        category,
        page.unwrap_or(1).clamp(1, 100),
        Some(make_ctrl()),
    )
    .await?;

    send_v2_deferred(ctx, components, CreateAllowedMentions::new()).await?;

    let ids = [cat_id.clone(), prev_id.clone(), next_id.clone()];
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| ids.iter().any(|id| id == i.data.custom_id.as_str()))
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
                "Only the moderator who ran `/modlogs` can use these controls.",
            );
            continue;
        }
        let gcfg = state.guild_config(guild_id.get()).await;
        let live_actor =
            resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref()).await;
        let Some(actor) = live_actor
            .filter(|_| comp.guild_id == Some(guild_id))
            .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state, &gcfg))
        else {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Your moderator permissions changed, so please run `/modlogs` again.",
            );
            revoked = true;
            break;
        };
        let cid = comp.data.custom_id.as_str();
        if cid == cat_id {
            if let ComponentInteractionDataKind::StringSelect { values } = &comp.data.kind
                && let Some(val) = values.first()
            {
                category = ModLogCategory::from_key(val);
                // Clear exact `action:` override when switching categories so the category filter takes effect.
                q.action = None;
                current_page = 1;
            }
        } else if cid == prev_id {
            current_page = (current_page - 1).max(1);
        } else if cid == next_id {
            current_page = (current_page + 1).min(total_pages);
        }
        match render_modlogs_card(
            ctx.cache(),
            &state,
            guild_id,
            Some(&actor),
            &q,
            category,
            current_page,
            Some(make_ctrl()),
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
                    "Couldn't refresh the logs right now. Try again in a moment.",
                );
            }
        }
    }

    let exit_gcfg = state.guild_config(guild_id.get()).await;
    let still_mod_on_exit = !revoked
        && cached_user_is_staff_moderator(ctx.cache(), guild_id, caller_id, &state, &exit_gcfg);

    let exit_actor = ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| g.members.get(&caller_id).cloned());
    if !still_mod_on_exit {
        edit_v2_deferred(
            ctx,
            revoked_access_card("Your moderator permissions changed, so this view was closed."),
            CreateAllowedMentions::new(),
        )
        .await;
    } else if let Ok((final_card, _, _)) = render_modlogs_card(
        ctx.cache(),
        &state,
        guild_id,
        exit_actor.as_ref(),
        &q,
        category,
        current_page,
        None,
    )
    .await
    {
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}

use std::time::Duration;

use chrono::Utc;
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, ChannelType, Color, ComponentInteraction, ComponentInteractionCollector,
    ComponentInteractionDataKind, CreateAllowedMentions, CreateComponent,
    CreateInteractionResponse, CreateInteractionResponseMessage, CreateSelectMenu,
    CreateSelectMenuKind, CreateSelectMenuOption, EditInteractionResponse, EditMessage, GuildId,
    MessageFlags, Permissions,
};
use tracing::{info, warn};

use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, container, disable_button_in_v2_components, divider, edit_v2_deferred,
    revoked_access_card, safe_v2_text, select_row, send_v2_deferred, spawn_ephemeral_click_notice,
    text,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::{format_discord_timestamp, from_db_id, truncate_chars};
use crate::state::AppState;

use super::auth::{
    cached_user_is_staff_moderator, is_staff_moderator, member_is_staff_moderator,
    resolve_live_member,
};
use super::channel_ops::{UnlockChannelError, unlock_channel_with_handle};

pub const BTN_UNLOCK_CHANNEL_PREFIX: &str = "unlock_channel_";

/// Autocomplete callback for `/unlock` listing currently locked channels and threads.
pub async fn autocomplete_locked_channels<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    let Some(guild_id) = ctx.guild_id() else {
        return serenity::CreateAutocompleteResponse::new();
    };
    let rows = db::channel_locks::list_locked_channels(&ctx.data().pool, guild_id.get())
        .await
        .unwrap_or_default();
    let needle = partial.trim().to_lowercase();
    let names: std::collections::HashMap<i64, String> = ctx
        .cache()
        .guild(guild_id)
        .map(|g| {
            let mut map = std::collections::HashMap::new();
            for c in g.viewable_channels.iter() {
                map.insert(c.id.get() as i64, format!("#{}", c.base.name));
            }
            for t in g.threads.iter() {
                map.insert(t.id.get() as i64, format!("🧵 {}", t.base.name));
            }
            map
        })
        .unwrap_or_default();

    let choices: Vec<serenity::AutocompleteChoice<'a>> = rows
        .into_iter()
        .filter_map(|r| {
            let id_str = r.channel_id.to_string();
            let ch_label = names
                .get(&r.channel_id)
                .cloned()
                .unwrap_or_else(|| format!("Channel {id_str}"));
            if !needle.is_empty()
                && !ch_label.to_lowercase().contains(&needle)
                && !id_str.contains(&needle)
            {
                return None;
            }
            let suffix = if r.is_thread { " · thread" } else { "" };
            let label = truncate_chars(&format!("{ch_label}{suffix} ({id_str})"), 95);
            Some(serenity::AutocompleteChoice::new(label, id_str))
        })
        .take(25)
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

async fn render_locks_card<'a>(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    select_id: Option<&str>,
) -> Result<(Vec<CreateComponent<'a>>, usize), BotError> {
    let rows = db::channel_locks::list_locked_channels(&ctx.data().pool, guild_id.get()).await?;
    let count = rows.len();

    let names: std::collections::HashMap<i64, String> = ctx
        .cache()
        .guild(guild_id)
        .map(|g| {
            let mut map = std::collections::HashMap::new();
            for c in g.viewable_channels.iter() {
                map.insert(c.id.get() as i64, format!("#{}", c.base.name));
            }
            for t in g.threads.iter() {
                map.insert(t.id.get() as i64, format!("🧵 {}", t.base.name));
            }
            map
        })
        .unwrap_or_default();

    let body = if rows.is_empty() {
        "✅ No channels or threads are currently locked with `/lock`.".to_string()
    } else {
        let lines = rows
            .iter()
            .map(|r| {
                let kind = if r.is_thread { "🧵" } else { "🔒" };
                let ts = format_discord_timestamp(&r.locked_at);
                let sched = r
                    .unlock_at
                    .as_deref()
                    .map(|u| format!(" · Auto-unlocks {}", format_discord_timestamp(u)))
                    .unwrap_or_default();
                format!(
                    "{kind} <#{}> · locked by <@{}> ({ts}){sched}",
                    r.channel_id, r.locked_by
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        safe_v2_text(&lines, 3_200)
    };

    let mut children = vec![
        text(format!("## 🔒 Locked Channels & Threads ({count})")),
        divider(),
        text(body),
    ];

    if let Some(sid) = select_id
        && !rows.is_empty()
    {
        let opts: Vec<CreateSelectMenuOption<'a>> = rows
            .iter()
            .take(25)
            .map(|r| {
                let name = names
                    .get(&r.channel_id)
                    .cloned()
                    .unwrap_or_else(|| format!("Channel {}", r.channel_id));
                CreateSelectMenuOption::new(truncate_chars(&name, 95), r.channel_id.to_string())
                    .description(if r.is_thread {
                        "Reopen this thread"
                    } else {
                        "Restore pre-lock permissions"
                    })
            })
            .collect();
        children.push(divider());
        children.push(select_row(
            CreateSelectMenu::new(
                sid.to_string(),
                CreateSelectMenuKind::String {
                    options: opts.into(),
                },
            )
            .placeholder("Pick a locked channel or thread to unlock..."),
        ));
        children.push(text(
            "-# Pick any channel above to unlock it immediately · Menu expires after 2m.",
        ));
    } else if count > 0 {
        children.push(text(
            "-# Run `/locks` again or `/unlock` to reopen a channel.",
        ));
    }

    let accent = if count > 0 {
        Color::ORANGE
    } else {
        Color::DARK_GREEN
    };
    Ok((vec![container(accent, children)], count))
}

/// View all channels and threads currently locked with /lock, and unlock them in one click.
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MANAGE_CHANNELS",
    default_member_permissions = "MANAGE_CHANNELS"
)]
pub async fn locks(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators or channel managers can view active channel locks.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let select_id = format!("locks_unlock_sel_{}", ctx.id());
    let (card, count) = render_locks_card(ctx, guild_id, Some(&select_id)).await?;
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    if count == 0 {
        return Ok(());
    }

    let caller_id = ctx.author().id;
    let state = ctx.data();
    let s_f = select_id.clone();
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| i.data.custom_id.as_str() == s_f)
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
                "Only the staff member who ran `/locks` can unlock from this menu.",
            );
            continue;
        }
        let live_actor =
            resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref()).await;
        let Some(actor) = live_actor
            .filter(|_| comp.guild_id == Some(guild_id))
            .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state))
        else {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Your permissions changed, so please run `/locks` again.",
            );
            revoked = true;
            break;
        };

        let target_cid = match &comp.data.kind {
            ComponentInteractionDataKind::StringSelect { values } => values
                .first()
                .and_then(|v| v.parse::<u64>().ok())
                .map(ChannelId::new),
            _ => None,
        };
        let Some(cid) = target_cid else {
            continue;
        };

        if let Err(msg) =
            check_member_unlock_perm(ctx.http(), ctx.cache(), guild_id, cid, &actor, &state).await
        {
            spawn_ephemeral_click_notice(ctx.serenity_context().http.clone(), comp, msg);
            continue;
        }

        if comp.defer_ephemeral(ctx.http()).await.is_err() {
            continue;
        }
        let reply = match unlock_channel_with_handle(
            ctx.http(),
            ctx.cache(),
            &state,
            guild_id,
            cid,
            actor.user.id.get(),
            format!("<@{}>", actor.user.id.get()),
            None,
            true,
        )
        .await
        {
            Ok(()) => format!("🔓 Unlocked <#{}> and restored its permissions.", cid.get()),
            Err(UnlockChannelError::NotLocked) => {
                format!("ℹ️ <#{}> is already unlocked.", cid.get())
            }
            Err(_) => {
                "Couldn't unlock that channel right now. Check my permissions there.".to_string()
            }
        };
        let _ = comp
            .edit_response(
                ctx.http(),
                EditInteractionResponse::new()
                    .content(reply)
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await;

        if let Ok((updated, remaining)) = render_locks_card(ctx, guild_id, Some(&select_id)).await {
            edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
            if remaining == 0 {
                break;
            }
        }
    }

    let still_mod =
        !revoked && cached_user_is_staff_moderator(ctx.cache(), guild_id, caller_id, &state);
    if !still_mod {
        edit_v2_deferred(
            ctx,
            revoked_access_card("Your moderator permissions changed, so this view was closed."),
            CreateAllowedMentions::new(),
        )
        .await;
    } else if let Ok((final_card, _)) = render_locks_card(ctx, guild_id, None).await {
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}

async fn check_member_unlock_perm(
    http: &serenity::Http,
    cache: &serenity::Cache,
    guild_id: GuildId,
    target_id: ChannelId,
    actor: &serenity::Member,
    state: &AppState,
) -> Result<(), &'static str> {
    if state.config.bot_owner_ids.contains(&actor.user.id.get()) {
        return Ok(());
    }
    let is_mod = member_is_staff_moderator(cache, guild_id, actor, state);
    let cached_result = cache.guild(guild_id).and_then(|guild| {
        if let Some(ch) = guild.viewable_channels.get(&target_id) {
            if !matches!(ch.base.kind, ChannelType::Text | ChannelType::News) {
                return Some(Err("Only text or announcement channels can be unlocked."));
            }
            let perms = guild.user_permissions_in(ch, actor);
            let ok = guild.owner_id == actor.user.id
                || perms.administrator()
                || (perms.contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_CHANNELS)
                    && (perms.contains(Permissions::MANAGE_ROLES) || is_mod));
            return Some(if ok {
                Ok(())
            } else {
                Err("You need Manage Channels and Manage Permissions (or a Moderator role) in that channel.")
            });
        }
        let th = guild.threads.iter().find(|t| t.id.get() == target_id.get())?;
        let Some(parent) = guild.viewable_channels.get(&th.parent_id) else {
            return Some(Err("Couldn't check permissions on that thread's channel."));
        };
        let perms = guild.user_permissions_in(parent, actor);
        let ok = guild.owner_id == actor.user.id
            || perms.administrator()
            || perms.contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_THREADS);
        Some(if ok {
            Ok(())
        } else {
            Err("You need Manage Threads permission in that channel to unlock it.")
        })
    });
    if let Some(res) = cached_result {
        return res;
    }

    match http.get_channel(target_id.widen()).await {
        Ok(serenity::Channel::GuildThread(th)) if th.base.guild_id == guild_id => cache
            .guild(guild_id)
            .and_then(|guild| {
                let parent = guild.viewable_channels.get(&th.parent_id)?;
                let perms = guild.user_permissions_in(parent, actor);
                let ok = guild.owner_id == actor.user.id
                    || perms.administrator()
                    || perms.contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_THREADS);
                Some(if ok {
                    Ok(())
                } else {
                    Err("You need Manage Threads permission in that channel to unlock it.")
                })
            })
            .unwrap_or(Err("Couldn't check permissions on that thread's channel.")),
        Err(serenity::Error::Http(ref e))
            if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
        {
            cache
                .guild(guild_id)
                .map(|g| {
                    if g.owner_id == actor.user.id || g.member_permissions(actor).administrator() {
                        Ok(())
                    } else {
                        Err("That channel was deleted. Ask an admin to clear its stale lock.")
                    }
                })
                .unwrap_or(Err("Couldn't verify your permissions right now."))
        }
        _ => Err("Couldn't access that channel or thread to check your permissions."),
    }
}

/// Handle persistent `unlock_channel_<channel_id>` button clicks on `#mod-log` lock cards.
pub async fn handle_unlock_channel_button(
    ctx: &serenity::Context,
    component: &ComponentInteraction,
    state: &AppState,
) {
    let Some(id_str) = component
        .data
        .custom_id
        .strip_prefix(BTN_UNLOCK_CHANNEL_PREFIX)
    else {
        return;
    };
    let Some(cid_raw) = id_str.parse::<u64>().ok().filter(|&v| v > 0) else {
        return;
    };
    let Some(guild_id_raw) = state.config.guild_id else {
        return;
    };
    let guild_id = GuildId::new(guild_id_raw);
    if component.guild_id != Some(guild_id) {
        let _ = component
            .create_response(
                &ctx.http,
                CreateInteractionResponse::Message(
                    CreateInteractionResponseMessage::new()
                        .content("This button only works in its home server.")
                        .ephemeral(true),
                ),
            )
            .await;
        return;
    }

    if component
        .create_response(
            &ctx.http,
            CreateInteractionResponse::Defer(
                CreateInteractionResponseMessage::new().ephemeral(true),
            ),
        )
        .await
        .is_err()
    {
        return;
    }

    let actor = match component.member.as_deref() {
        Some(m) if m.user.id == component.user.id => Some(m.clone()),
        _ => guild_id.member(&ctx.http, component.user.id).await.ok(),
    };
    let Some(actor) = actor else {
        let _ = component
            .edit_response(
                &ctx.http,
                EditInteractionResponse::new()
                    .content("Couldn't verify your server roles right now."),
            )
            .await;
        return;
    };

    let target_id = ChannelId::new(cid_raw);
    if let Err(msg) =
        check_member_unlock_perm(&ctx.http, &ctx.cache, guild_id, target_id, &actor, state).await
    {
        let _ = component
            .edit_response(&ctx.http, EditInteractionResponse::new().content(msg))
            .await;
        return;
    }

    let (reply, disable_label) = match unlock_channel_with_handle(
        &ctx.http,
        &ctx.cache,
        state,
        guild_id,
        target_id,
        actor.user.id.get(),
        format!("<@{}>", actor.user.id.get()),
        None,
        true,
    )
    .await
    {
        Ok(()) => (
            format!("🔓 Unlocked <#{cid_raw}> and restored its permissions."),
            Some(format!("Unlocked by {}", actor.display_name())),
        ),
        Err(UnlockChannelError::NotLocked) => (
            format!("ℹ️ <#{cid_raw}> is already unlocked."),
            Some("Already Unlocked".to_string()),
        ),
        Err(_) => (
            "Couldn't unlock that channel right now. Please check my permissions there."
                .to_string(),
            None,
        ),
    };

    let _ = component
        .edit_response(
            &ctx.http,
            EditInteractionResponse::new()
                .content(reply)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await;

    if let Some(label) = disable_label {
        let done_id = format!("{BTN_UNLOCK_CHANNEL_PREFIX}{cid_raw}_done");
        if let Some(updated) = disable_button_in_v2_components(
            &component.message.components,
            component.data.custom_id.as_str(),
            &done_id,
            &label,
            Some(Color::DARK_GREEN),
        ) {
            let _ = component
                .message
                .clone()
                .edit(
                    &ctx.http,
                    EditMessage::new()
                        .flags(MessageFlags::IS_COMPONENTS_V2)
                        .components(updated)
                        .allowed_mentions(CreateAllowedMentions::new()),
                )
                .await;
        }
    }
}

/// 60-second background sweeper that automatically unlocks any timed `/lock` channels or threads
/// once their `unlock_at` timestamp has elapsed.
pub fn spawn_auto_unlock_task(state: AppState) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(20)) => {}
        }

        loop {
            let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
            if let Ok(due) = db::channel_locks::list_due_auto_unlocks(&state.pool, &now_iso).await
                && !due.is_empty()
                && let Some(handle) = state.discord_handle().await
            {
                let bot_id = handle.cache.current_user().id.get();
                for (gid_raw, cid_raw) in due {
                    let (Some(gid), Some(cid)) = (from_db_id(gid_raw), from_db_id(cid_raw)) else {
                        continue;
                    };
                    match unlock_channel_with_handle(
                        &handle.http,
                        &handle.cache,
                        &state,
                        GuildId::new(gid.get()),
                        ChannelId::new(cid.get()),
                        bot_id,
                        "Auto-Unlock Timer".to_string(),
                        Some("Scheduled lock timer expired".to_string()),
                        true,
                    )
                    .await
                    {
                        Ok(()) => info!(channel_id = cid.get(), "Auto-unlocked timed channel lock"),
                        Err(UnlockChannelError::NotLocked) => {}
                        Err(err) => warn!(
                            channel_id = cid.get(),
                            error = ?err,
                            "Auto-unlock attempt failed; will retry on next tick"
                        ),
                    }
                }
            }

            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping channel auto-unlock sweeper");
                    break;
                }
                _ = interval.tick() => {}
            }
        }
    });
}

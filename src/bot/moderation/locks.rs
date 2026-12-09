use std::collections::{HashMap, HashSet};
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
use crate::bot::{BotContext, BotError, audit_entry_for_user};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditEntry, AuditTargetType};
use crate::db::guilds::ResolvedGuildConfig;
use crate::serde_snowflake::{format_discord_timestamp, from_db_id, truncate_chars};
use crate::state::AppState;

use super::auth::{member_is_staff_moderator, resolve_live_member};
use super::channel_ops::{
    UnlockChannelError, unlock_channel_with_handle, unlock_channel_with_token,
};
use super::mod_log::{ModLogCard, send_mod_log_v2};

pub const BTN_UNLOCK_CHANNEL_PREFIX: &str = "unlock_channel_";

fn member_can_view_locks(
    cache: &serenity::Cache,
    guild_id: GuildId,
    member: &serenity::Member,
    state: &AppState,
    gcfg: &ResolvedGuildConfig,
) -> bool {
    if member_is_staff_moderator(cache, guild_id, member, state, gcfg) {
        return true;
    }
    cache
        .guild(guild_id)
        .map(|g| {
            let perms = g.member_permissions(member);
            g.owner_id == member.user.id
                || perms.administrator()
                || perms.contains(Permissions::MANAGE_CHANNELS)
        })
        .unwrap_or(false)
}

fn actor_can_view_locked_channel(
    cache: &serenity::Cache,
    guild_id: GuildId,
    actor: &serenity::Member,
    channel_id_raw: i64,
    is_thread: bool,
    state: &AppState,
) -> bool {
    if state.config.bot_owner_ids.contains(&actor.user.id.get()) {
        return true;
    }
    let Some(cid_nz) = from_db_id(channel_id_raw) else {
        return false;
    };
    let cid = ChannelId::new(cid_nz.get());
    cache
        .guild(guild_id)
        .map(|g| {
            if g.owner_id == actor.user.id || g.member_permissions(actor).administrator() {
                return true;
            }
            if is_thread {
                if let Some(th) = g.threads.iter().find(|t| t.id.get() == cid.get())
                    && let Some(parent) = g.viewable_channels.get(&th.parent_id)
                {
                    return g
                        .user_permissions_in(parent, actor)
                        .contains(Permissions::VIEW_CHANNEL);
                }
                return false;
            }
            g.viewable_channels.get(&cid).is_some_and(|ch| {
                g.user_permissions_in(ch, actor)
                    .contains(Permissions::VIEW_CHANNEL)
            })
        })
        .unwrap_or(false)
}

/// Autocomplete callback for `/unlock` listing currently locked channels and threads.
pub async fn autocomplete_locked_channels<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    let Some(guild_id) = ctx.guild_id() else {
        return serenity::CreateAutocompleteResponse::new();
    };
    let Some(actor) = ctx.author_member().await else {
        return serenity::CreateAutocompleteResponse::new();
    };
    let state = ctx.data();
    let gcfg = state.guild_config(guild_id.get()).await;
    if !member_can_view_locks(ctx.cache(), guild_id, &actor, &state, &gcfg) {
        return serenity::CreateAutocompleteResponse::new();
    }
    let rows = db::channel_locks::list_locked_channels(&state.pool, guild_id.get())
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
        .filter(|r| {
            actor_can_view_locked_channel(
                ctx.cache(),
                guild_id,
                &actor,
                r.channel_id,
                r.is_thread,
                &state,
            )
        })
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
    actor: &serenity::Member,
    select_id: Option<&str>,
) -> Result<(Vec<CreateComponent<'a>>, usize), BotError> {
    let state = ctx.data();
    let rows: Vec<_> = db::channel_locks::list_locked_channels(&state.pool, guild_id.get())
        .await?
        .into_iter()
        .filter(|r| {
            actor_can_view_locked_channel(
                ctx.cache(),
                guild_id,
                actor,
                r.channel_id,
                r.is_thread,
                &state,
            )
        })
        .collect();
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

    let heading_glyph = if count > 0 { "🔒" } else { "✅" };
    let mut children = vec![
        text(format!(
            "## {heading_glyph} Locked Channels & Threads ({count})"
        )),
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
#[poise::command(slash_command, guild_only)]
pub async fn locks(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let state = ctx.data();
    let gcfg = state.guild_config(guild_id.get()).await;
    let Some(initial_actor) = resolve_live_member(ctx, guild_id, ctx.author().id, None).await
    else {
        ctx.say("Couldn't verify your permissions right now.")
            .await?;
        return Ok(());
    };
    if !member_can_view_locks(ctx.cache(), guild_id, &initial_actor, &state, &gcfg) {
        ctx.say("Only moderators or channel managers can view active channel locks.")
            .await?;
        return Ok(());
    }

    let select_id = format!("locks_unlock_sel_{}", ctx.id());
    let (card, count) = render_locks_card(ctx, guild_id, &initial_actor, Some(&select_id)).await?;
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    if count == 0 {
        return Ok(());
    }

    let caller_id = ctx.author().id;
    let s_f = select_id.clone();
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| i.data.custom_id.as_str() == s_f)
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let mut last_actor = initial_actor;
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
        if comp.guild_id != Some(guild_id) {
            continue;
        }
        // Defer immediately before any live member/channel REST lookups so Discord never times out.
        if comp.defer_ephemeral(ctx.http()).await.is_err() {
            continue;
        }
        let gcfg = state.guild_config(guild_id.get()).await;
        let live_actor =
            resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref()).await;
        let Some(actor) =
            live_actor.filter(|m| member_can_view_locks(ctx.cache(), guild_id, m, &state, &gcfg))
        else {
            let _ = comp
                .edit_response(
                    ctx.http(),
                    EditInteractionResponse::new()
                        .content("Your permissions changed, so please run `/locks` again."),
                )
                .await;
            revoked = true;
            break;
        };
        last_actor = actor.clone();

        let target_cid = match &comp.data.kind {
            ComponentInteractionDataKind::StringSelect { values } => values
                .first()
                .and_then(|v| v.parse::<u64>().ok())
                .map(ChannelId::new),
            _ => None,
        };
        let Some(cid) = target_cid else {
            let _ = comp
                .edit_response(
                    ctx.http(),
                    EditInteractionResponse::new().content("Couldn't identify that channel."),
                )
                .await;
            continue;
        };

        if let Err(msg) =
            check_member_unlock_perm(ctx.http(), ctx.cache(), guild_id, cid, &actor, &state).await
        {
            let _ = comp
                .edit_response(ctx.http(), EditInteractionResponse::new().content(msg))
                .await;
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
            Ok(()) => {
                db::admin_audit::record(
                    &state.pool,
                    audit_entry_for_user(
                        &actor.user,
                        guild_id.get(),
                        AuditCategory::Moderation,
                        "moderation.channel_unlocked",
                        format!("Unlocked channel <#{}> via /locks", cid.get()),
                    )
                    .target(
                        AuditTargetType::Channel,
                        cid.get().to_string(),
                        format!("#{}", cid.get()),
                    )
                    .details(serde_json::json!({
                        "channel_id": cid.get().to_string(),
                        "via": "locks_select",
                    })),
                )
                .await;
                format!("🔓 Unlocked <#{}> and restored its permissions.", cid.get())
            }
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

        if let Ok((updated, remaining)) =
            render_locks_card(ctx, guild_id, &actor, Some(&select_id)).await
        {
            edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
            if remaining == 0 {
                break;
            }
        }
    }

    let exit_gcfg = state.guild_config(guild_id.get()).await;
    let still_allowed = !revoked
        && ctx
            .cache()
            .guild(guild_id)
            .and_then(|g| g.members.get(&caller_id).cloned())
            .is_some_and(|m| member_can_view_locks(ctx.cache(), guild_id, &m, &state, &exit_gcfg));
    if !still_allowed {
        edit_v2_deferred(
            ctx,
            revoked_access_card("Your permissions changed, so this view was closed."),
            CreateAllowedMentions::new(),
        )
        .await;
    } else if let Ok((final_card, _)) = render_locks_card(ctx, guild_id, &last_actor, None).await {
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
    let gcfg = state.guild_config(guild_id.get()).await;
    let is_mod = member_is_staff_moderator(cache, guild_id, actor, state, &gcfg);
    let eval_channel = |guild: &serenity::Guild, ch: &serenity::GuildChannel| {
        if !matches!(ch.base.kind, ChannelType::Text | ChannelType::News) {
            return Err("Only text or announcement channels can be unlocked.");
        }
        let perms = guild.user_permissions_in(ch, actor);
        let ok = guild.owner_id == actor.user.id
            || perms.administrator()
            || (perms.contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_CHANNELS)
                && (perms.contains(Permissions::MANAGE_ROLES) || is_mod));
        if ok {
            Ok(())
        } else {
            Err(
                "You need Manage Channels and Manage Permissions (or a Moderator role) in that channel.",
            )
        }
    };

    let cached_result = cache.guild(guild_id).and_then(|guild| {
        if let Some(ch) = guild.viewable_channels.get(&target_id) {
            return Some(eval_channel(&guild, ch));
        }
        let th = guild
            .threads
            .iter()
            .find(|t| t.id.get() == target_id.get())?;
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
        Ok(serenity::Channel::GuildViewable(ch)) if ch.base.guild_id == guild_id => cache
            .guild(guild_id)
            .map(|guild| eval_channel(&guild, &ch))
            .unwrap_or(Err("Couldn't verify your permissions right now.")),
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

/// Handle persistent `unlock_channel_<channel_id>_<token>` (and legacy `unlock_channel_<channel_id>`)
/// button clicks on `#mod-log` lock cards.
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
    let (cid_part, button_token) = match id_str.split_once('_') {
        Some((cid, tok)) if !tok.is_empty() && tok != "done" => (cid, Some(tok)),
        None => (id_str, None),
        _ => return,
    };
    let Some(cid_raw) = cid_part.parse::<u64>().ok().filter(|&v| v > 0) else {
        return;
    };
    let Some(guild_id) = component.guild_id else {
        let _ = component
            .create_response(
                &ctx.http,
                CreateInteractionResponse::Message(
                    CreateInteractionResponseMessage::new()
                        .content("This button only works inside a server.")
                        .ephemeral(true),
                ),
            )
            .await;
        return;
    };
    if !state.is_guild_allowed(guild_id.get()) {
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

    // Verify this button belongs to the *current* active lock instance (preventing stale buttons
    // from an earlier lock from unlocking a newer lock on the same channel).
    let snapshots =
        match db::channel_locks::get_lock_snapshots(&state.pool, guild_id.get(), cid_raw).await {
            Ok(rows) => rows,
            Err(_) => {
                let _ = component
                    .edit_response(
                        &ctx.http,
                        EditInteractionResponse::new()
                            .content("Couldn't check that lock right now. Try again in a moment."),
                    )
                    .await;
                return;
            }
        };

    let (reply, disable_label) = if snapshots.is_empty() {
        (
            format!("ℹ️ <#{cid_raw}> is already unlocked."),
            Some("Already Unlocked".to_string()),
        )
    } else {
        let active_token = snapshots.first().and_then(|s| s.lock_token.as_deref());
        if active_token != button_token {
            (
                format!(
                    "ℹ️ This button is from an earlier lock on <#{cid_raw}>. Use the latest `#mod-log` card or `/unlock` to unlock the current lock."
                ),
                Some("Expired Lock Button".to_string()),
            )
        } else {
            match unlock_channel_with_token(
                &ctx.http,
                &ctx.cache,
                state,
                guild_id,
                target_id,
                actor.user.id.get(),
                format!("<@{}>", actor.user.id.get()),
                None,
                true,
                button_token,
                Some(component.message.id.get()),
            )
            .await
            {
                Ok(()) => {
                    db::admin_audit::record(
                        &state.pool,
                        audit_entry_for_user(
                            &actor.user,
                            guild_id.get(),
                            AuditCategory::Moderation,
                            "moderation.channel_unlocked",
                            format!("Unlocked channel <#{cid_raw}> via #mod-log button"),
                        )
                        .target(
                            AuditTargetType::Channel,
                            cid_raw.to_string(),
                            format!("#{cid_raw}"),
                        )
                        .details(serde_json::json!({
                            "channel_id": cid_raw.to_string(),
                            "via": "mod_log_button",
                        })),
                    )
                    .await;
                    (
                        format!("🔓 Unlocked <#{cid_raw}> and restored its permissions."),
                        Some(format!("Unlocked by {}", actor.display_name())),
                    )
                }
                Err(UnlockChannelError::NotLocked) => (
                    format!("ℹ️ <#{cid_raw}> is already unlocked."),
                    Some("Already Unlocked".to_string()),
                ),
                Err(_) => (
                    "Couldn't unlock that channel right now. Please check my permissions there."
                        .to_string(),
                    None,
                ),
            }
        }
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

#[derive(Debug, Clone, Copy)]
struct AutoUnlockFailureState {
    consecutive_failures: u32,
    next_retry_at: tokio::time::Instant,
    staff_alerted: bool,
}

/// Exponential backoff schedule for repeated auto-unlock failures (e.g. HTTP 403 missing permissions):
/// 1m -> 2m -> 4m -> 8m -> 16m -> 32m -> capped at 60m.
pub(crate) fn compute_auto_unlock_backoff(consecutive_failures: u32) -> Duration {
    let shift = consecutive_failures.saturating_sub(1).min(6);
    let secs = 60u64.saturating_mul(1u64 << shift).min(3_600);
    Duration::from_secs(secs)
}

/// 60-second background sweeper that automatically unlocks any timed `/lock` channels or threads
/// once their `unlock_at` timestamp has elapsed.
pub fn spawn_auto_unlock_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(20)) => {}
        }

        let mut interval = tokio::time::interval(Duration::from_secs(60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        interval.tick().await;

        let mut failure_backoff: HashMap<(u64, u64), AutoUnlockFailureState> = HashMap::new();

        loop {
            let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
            if let Some(handle) = state.discord_handle().await {
                let active_guilds = state.active_guild_ids().await;
                if !active_guilds.is_empty() {
                    match db::channel_locks::list_due_auto_unlocks(&state.pool, &now_iso).await {
                        Ok(due) if !due.is_empty() => {
                            let due_keys: HashSet<(u64, u64)> = due
                                .iter()
                                .filter_map(|&(g, c)| {
                                    Some((from_db_id(g)?.get(), from_db_id(c)?.get()))
                                })
                                .collect();
                            failure_backoff.retain(|k, _| due_keys.contains(k));

                            let bot_id = handle.cache.current_user().id.get();
                            for gid in active_guilds {
                                if state.shutdown.is_cancelled() {
                                    break;
                                }
                                for &(_, cid_raw) in due.iter().filter(|&&(g, _)| g == gid as i64) {
                                    if state.shutdown.is_cancelled() {
                                        break;
                                    }
                                    let Some(cid) = from_db_id(cid_raw) else {
                                        continue;
                                    };
                                    let key = (gid, cid.get());
                                    let now = tokio::time::Instant::now();
                                    if let Some(st) = failure_backoff.get(&key)
                                        && now < st.next_retry_at
                                    {
                                        continue;
                                    }

                                    match unlock_channel_with_handle(
                                        &handle.http,
                                        &handle.cache,
                                        &state,
                                        GuildId::new(gid),
                                        ChannelId::new(cid.get()),
                                        bot_id,
                                        "Auto-Unlock Timer".to_string(),
                                        Some("Scheduled lock timer expired".to_string()),
                                        true,
                                    )
                                    .await
                                    {
                                        Ok(()) => {
                                            failure_backoff.remove(&key);
                                            db::admin_audit::record(
                                                &state.pool,
                                                AuditEntry::new(
                                                    gid,
                                                    AuditCategory::Moderation,
                                                    "moderation.channel_unlocked",
                                                    format!(
                                                        "Auto-unlocked channel <#{}> after scheduled lock timer expired",
                                                        cid.get()
                                                    ),
                                                )
                                                .system_actor()
                                                .target(
                                                    AuditTargetType::Channel,
                                                    cid.get().to_string(),
                                                    format!("#{}", cid.get()),
                                                )
                                                .details(serde_json::json!({
                                                    "channel_id": cid.get().to_string(),
                                                    "via": "auto_unlock_timer",
                                                })),
                                            )
                                            .await;
                                            info!(
                                                guild_id = gid,
                                                channel_id = cid.get(),
                                                "Auto-unlocked timed channel lock"
                                            );
                                        }
                                        Err(UnlockChannelError::NotLocked) => {
                                            failure_backoff.remove(&key);
                                        }
                                        Err(err) => {
                                            let prev = failure_backoff.get(&key).copied();
                                            let consecutive = prev.map_or(1, |s| {
                                                s.consecutive_failures.saturating_add(1)
                                            });
                                            let backoff = compute_auto_unlock_backoff(consecutive);
                                            let mut staff_alerted =
                                                prev.is_some_and(|s| s.staff_alerted);
                                            warn!(
                                                guild_id = gid,
                                                channel_id = cid.get(),
                                                consecutive_failures = consecutive,
                                                retry_in_secs = backoff.as_secs(),
                                                error = ?err,
                                                "Auto-unlock attempt failed; backing off before retry"
                                            );
                                            if matches!(
                                                err,
                                                UnlockChannelError::DiscordRestoreFailed
                                            ) && consecutive >= 3
                                                && !staff_alerted
                                            {
                                                staff_alerted = true;
                                                let card = ModLogCard::new(
                                                    "⚠️ Scheduled Auto-Unlock Failed",
                                                    Color::ORANGE,
                                                )
                                                .summary(
                                                    "Repeated attempts to restore permissions after a timed `/lock` failed (likely missing Manage Roles / Manage Channels / Manage Threads permissions). Please run `/unlock` manually or restore bot permissions.",
                                                )
                                                .field("Channel", format!("<#{}>", cid.get()))
                                                .field("Attempts", consecutive.to_string());
                                                send_mod_log_v2(
                                                    &handle.http,
                                                    &state,
                                                    GuildId::new(gid),
                                                    card,
                                                )
                                                .await;
                                            }
                                            failure_backoff.insert(
                                                key,
                                                AutoUnlockFailureState {
                                                    consecutive_failures: consecutive,
                                                    next_retry_at: tokio::time::Instant::now()
                                                        + backoff,
                                                    staff_alerted,
                                                },
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        Ok(_) => {
                            failure_backoff.clear();
                        }
                        Err(err) => {
                            warn!(error = %err, "Failed to query due channel auto-unlocks");
                        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_unlock_backoff_grows_exponentially_and_caps_at_one_hour() {
        assert_eq!(compute_auto_unlock_backoff(1), Duration::from_secs(60));
        assert_eq!(compute_auto_unlock_backoff(2), Duration::from_secs(120));
        assert_eq!(compute_auto_unlock_backoff(3), Duration::from_secs(240));
        assert_eq!(compute_auto_unlock_backoff(6), Duration::from_secs(1920));
        assert_eq!(compute_auto_unlock_backoff(7), Duration::from_secs(3600));
        assert_eq!(compute_auto_unlock_backoff(20), Duration::from_secs(3600));
    }
}

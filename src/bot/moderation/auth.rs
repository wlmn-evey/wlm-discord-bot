use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelId, CreateActionRow, CreateAllowedMentions, CreateButton, CreateComponent,
    CreateEmbed, CreateMessage, GuildId, Member, Permissions, RoleId, UserId,
};
use tracing::warn;

use crate::bot::BotContext;
use crate::db;
use crate::state::AppState;

pub const BTN_RESOLVE_FLAG_PREFIX: &str = "resolve_flag_";

/// Resolve the **live** guild `Member` for an interaction (preferring the fresh `Member` payload
/// attached by Discord to the component/modal interaction, then live Serenity guild cache, then
/// Discord REST) instead of Poise's frozen initial slash-command `ctx.author_member()` snapshot.
pub async fn resolve_live_member(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    user_id: UserId,
    interaction_member: Option<&Member>,
) -> Option<Member> {
    if let Some(m) = interaction_member
        && m.user.id == user_id
    {
        return Some(m.clone());
    }
    if let Some(cached) = ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| g.members.get(&user_id).cloned())
    {
        return Some(cached);
    }
    guild_id.member(ctx.http(), user_id).await.ok()
}

/// True only when `member` currently holds Discord `MODERATE_MEMBERS`, `ADMINISTRATOR`,
/// or is the guild owner (matches `/timeout` authorization strictly; fails closed on cache miss).
pub fn member_can_timeout(cache: &serenity::Cache, guild_id: GuildId, member: &Member) -> bool {
    cache
        .guild(guild_id)
        .map(|g| {
            let perms = g.member_permissions(member);
            g.owner_id == member.user.id
                || perms.administrator()
                || perms.contains(Permissions::MODERATE_MEMBERS)
        })
        .unwrap_or(false)
}

/// Check whether a guild member is a configured moderator, Guild Owner, Administrator,
/// or holds Discord's `MODERATE_MEMBERS` permission.
pub fn member_is_staff_moderator(
    cache: &serenity::Cache,
    guild_id: GuildId,
    member: &Member,
    state: &AppState,
) -> bool {
    if state.config.bot_owner_ids.contains(&member.user.id.get()) {
        return true;
    }

    let has_discord_mod = cache
        .guild(guild_id)
        .map(|g| {
            let perms = g.member_permissions(member);
            g.owner_id == member.user.id
                || perms.administrator()
                || perms.contains(Permissions::MODERATE_MEMBERS)
        })
        .unwrap_or(false);
    if has_discord_mod {
        return true;
    }

    let allowed = &state.config.flag_moderator_role_ids;
    member.roles.iter().any(|r| allowed.contains(&r.get()))
}

/// Check whether the invoking user is a configured moderator or server administrator.
pub async fn is_staff_moderator(ctx: BotContext<'_>) -> bool {
    let Some(guild_id) = ctx.guild_id() else {
        return false;
    };
    let Some(member) = ctx.author_member().await else {
        return false;
    };
    member_is_staff_moderator(ctx.cache(), guild_id, &member, &ctx.data())
}

/// Resolve the invoker's server nickname (falling back to global display name).
pub async fn invoker_display_name(ctx: BotContext<'_>) -> String {
    ctx.author_member()
        .await
        .map(|m| m.display_name().to_string())
        .unwrap_or_else(|| ctx.author().display_name().to_string())
}

/// Persistent one-click `"Resolve Flag"` / `"Resolve Warning"` action row for mod-log embeds.
pub fn resolve_item_button_row<'a>(id: i64, is_warning: bool) -> CreateComponent<'a> {
    let kind = if is_warning { "Warning" } else { "Flag" };
    CreateComponent::ActionRow(CreateActionRow::Buttons(
        vec![
            CreateButton::new(format!("{BTN_RESOLVE_FLAG_PREFIX}{id}"))
                .label(format!("Resolve {kind} #{id}"))
                .style(ButtonStyle::Success),
        ]
        .into(),
    ))
}

/// Persistent one-click `"Resolve Flag"` action row for channel flag mod-log and alert embeds.
pub fn resolve_flag_button_row<'a>(flag_id: i64) -> CreateComponent<'a> {
    resolve_item_button_row(flag_id, false)
}

/// Persistent one-click `"Resolve Warning"` action row for member warning mod-log embeds.
pub fn resolve_warning_button_row<'a>(warn_id: i64) -> CreateComponent<'a> {
    resolve_item_button_row(warn_id, true)
}

/// Pure cached role-hierarchy check shared by Discord slash commands and Dashboard API endpoints.
pub(crate) fn check_member_hierarchy_in_guild(
    guild: &serenity::Guild,
    actor_id: UserId,
    target: &Member,
    bot_owner_ids: &std::collections::HashSet<u64>,
) -> Result<(), &'static str> {
    if target.user.id == actor_id {
        return Err("You can't moderate yourself.");
    }
    if target.user.bot() {
        return Err("You can't moderate a bot.");
    }
    if target.user.id == guild.owner_id {
        return Err("You can't moderate the server owner.");
    }

    // Match Discord's exact role-hierarchy tie-breaker: higher `position` wins; on equal
    // `position` (common for freshly created roles), lower `RoleId` (older role) ranks higher.
    let top_rank = |roles: &[RoleId]| -> (i16, std::cmp::Reverse<u64>) {
        roles
            .iter()
            .filter_map(|r| {
                guild
                    .roles
                    .get(r)
                    .map(|role| (role.position, std::cmp::Reverse(role.id.get())))
            })
            .max()
            .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)))
    };

    let target_rank = top_rank(&target.roles);
    let actor_is_owner = actor_id == guild.owner_id || bot_owner_ids.contains(&actor_id.get());
    if !actor_is_owner {
        let Some(actor_member) = guild.members.get(&actor_id) else {
            return Err("Couldn't check your server roles right now.");
        };
        if top_rank(&actor_member.roles) <= target_rank {
            return Err("You can't moderate someone with an equal or higher role.");
        }
    }

    Ok(())
}

/// Verify hierarchy safety for an explicit live `actor` member against `target`.
/// Fails CLOSED if guild cache metadata is temporarily unavailable.
pub(crate) fn check_hierarchy_for_actor(
    cache: &serenity::Cache,
    bot_id: UserId,
    guild_id: GuildId,
    actor: &Member,
    target: &Member,
) -> Result<(), &'static str> {
    if target.user.id == actor.user.id {
        return Err("You can't moderate yourself.");
    }
    if target.user.id == bot_id {
        return Err("You can't moderate this bot.");
    }
    if target.user.bot() {
        return Err("You can't moderate a bot.");
    }

    let check = cache.guild(guild_id).map(|guild| {
        if target.user.id == guild.owner_id {
            return Err("You can't moderate the server owner.");
        }

        // Match Discord's exact role-hierarchy tie-breaker: higher `position` wins; on equal
        // `position` (common for freshly created roles), lower `RoleId` (older role) ranks higher.
        let top_rank = |roles: &[RoleId]| -> (i16, std::cmp::Reverse<u64>) {
            roles
                .iter()
                .filter_map(|r| {
                    guild
                        .roles
                        .get(r)
                        .map(|role| (role.position, std::cmp::Reverse(role.id.get())))
                })
                .max()
                .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)))
        };

        let target_rank = top_rank(&target.roles);

        if actor.user.id != guild.owner_id {
            let actor_rank = top_rank(&actor.roles);
            if actor_rank <= target_rank {
                return Err("You can't moderate someone with an equal or higher role.");
            }
        }

        let bot_rank = guild
            .members
            .get(&bot_id)
            .map(|bm| top_rank(&bm.roles))
            .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)));
        if bot_rank <= target_rank {
            return Err("My highest role needs to be above theirs to do that.");
        }

        Ok(())
    });

    // Fail CLOSED if the guild is not cached.
    check.unwrap_or(Err(
        "Couldn't check server roles right now. Try again in a moment.",
    ))
}

/// Verify hierarchy safety before taking action against a target member.
/// Fails CLOSED if guild cache metadata is temporarily unavailable.
pub(crate) async fn check_hierarchy(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    target: &Member,
) -> Result<(), &'static str> {
    let Some(invoker) = ctx.author_member().await else {
        return Err("Couldn't check your server roles right now.");
    };
    check_hierarchy_for_actor(
        ctx.cache(),
        ctx.framework().bot_id(),
        guild_id,
        &invoker,
        target,
    )
}

/// Resolve effective `mod_log_channel_id` respecting DB overrides and explicit admin clearing.
pub async fn resolve_mod_log_channel(state: &AppState, guild_id: GuildId) -> Option<ChannelId> {
    let settings = db::settings::get_guild_settings(&state.pool, guild_id.get())
        .await
        .ok()
        .flatten();
    let id = match &settings {
        Some(s) => s.resolve_opt_u64(
            s.mod_log_channel_id,
            "mod_log_channel_id",
            state.config.mod_log_channel_id,
        ),
        None => state.config.mod_log_channel_id,
    };
    id.and_then(std::num::NonZeroU64::new)
        .map(|nz| ChannelId::new(nz.get()))
}

/// Post an audit embed to the guild's configured `mod_log_channel_id` (if valid & set).
pub async fn send_mod_log(
    http: &serenity::Http,
    state: &AppState,
    guild_id: GuildId,
    embed: CreateEmbed<'_>,
) {
    send_mod_log_with_components(http, state, guild_id, embed, vec![]).await;
}

/// Post an audit embed with optional interactive components (e.g., Resolve Flag button) to `#mod-log`.
pub async fn send_mod_log_with_components<'a>(
    http: &serenity::Http,
    state: &AppState,
    guild_id: GuildId,
    embed: CreateEmbed<'a>,
    components: Vec<CreateComponent<'a>>,
) {
    if let Some(ch_id) = resolve_mod_log_channel(state, guild_id).await {
        let mut msg = CreateMessage::new()
            .embed(embed)
            .allowed_mentions(CreateAllowedMentions::new());
        if !components.is_empty() {
            msg = msg.components(components);
        }
        if let Err(err) = ch_id.widen().send_message(http, msg).await {
            warn!(channel_id = ch_id.get(), error = %err, "Failed to post to mod log channel");
        }
    }
}

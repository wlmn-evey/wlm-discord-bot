use poise::serenity_prelude as serenity;
use serenity::{ChannelId, GuildId, Member, Permissions, RoleId, UserId};

use crate::bot::BotContext;
use crate::config::AppConfig;
use crate::db::guilds::ResolvedGuildConfig;
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::role_guard::top_role_rank;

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
        && m.guild_id == guild_id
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

/// Pure check against an already-borrowed `&serenity::Guild` (safe to call while holding a
/// cache guard, avoiding nested DashMap reads).
pub fn guild_member_is_staff_moderator(
    guild: &serenity::Guild,
    member: &Member,
    config: &AppConfig,
    gcfg: &ResolvedGuildConfig,
) -> bool {
    if config.bot_owner_ids.contains(&member.user.id.get()) {
        return true;
    }

    let perms = guild.member_permissions(member);
    if guild.owner_id == member.user.id
        || perms.administrator()
        || perms.contains(Permissions::MODERATE_MEMBERS)
    {
        return true;
    }

    member
        .roles
        .iter()
        .any(|r| gcfg.flag_moderator_role_ids.contains(&r.get()))
}

/// Check whether a user ID still holds staff moderator permissions using live guild cache,
/// short-circuiting `bot_owner_ids` so bot owners aren't false-revoked on member cache miss.
pub fn cached_user_is_staff_moderator(
    cache: &serenity::Cache,
    guild_id: GuildId,
    user_id: UserId,
    state: &AppState,
    gcfg: &ResolvedGuildConfig,
) -> bool {
    if state.config.bot_owner_ids.contains(&user_id.get()) {
        return true;
    }
    cache
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&user_id)
                .map(|m| guild_member_is_staff_moderator(&g, m, &state.config, gcfg))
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
    gcfg: &ResolvedGuildConfig,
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

    member
        .roles
        .iter()
        .any(|r| gcfg.flag_moderator_role_ids.contains(&r.get()))
}

/// Check whether the invoking user is a configured moderator or server administrator.
pub async fn is_staff_moderator(ctx: BotContext<'_>) -> bool {
    let Some(guild_id) = ctx.guild_id() else {
        return false;
    };
    let Some(member) = ctx.author_member().await else {
        return false;
    };
    let state = ctx.data();
    let gcfg = state.guild_config(guild_id.get()).await;
    member_is_staff_moderator(ctx.cache(), guild_id, &member, &state, &gcfg)
}

/// Resolve the invoker's server nickname (falling back to global display name).
pub async fn invoker_display_name(ctx: BotContext<'_>) -> String {
    ctx.author_member()
        .await
        .map(|m| m.display_name().to_string())
        .unwrap_or_else(|| ctx.author().display_name().to_string())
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

/// Whether someone may accept an appeal about a penalty that `issuer_id` gave, in full or in part.
/// Moderators can for each other's penalties, but only admins for an admin's, and nobody else for
/// an owner's. What the bot did by itself is nobody's decision. `issuer` is `None` if they aren't in
/// the server anymore, which mustn't leave an appeal stuck. That nobody decides about their own
/// penalty is checked apart from this.
pub(crate) fn check_may_accept_appeal(
    guild: &serenity::Guild,
    actor_id: UserId,
    issuer_id: i64,
    issuer: Option<&Member>,
    bot_owner_ids: &std::collections::HashSet<u64>,
) -> Result<(), &'static str> {
    let Some(issuer_id) = from_db_id(issuer_id).map(|id| UserId::new(id.get())) else {
        return Ok(());
    };
    if is_owner(guild, actor_id, bot_owner_ids) || actor_id == issuer_id {
        return Ok(());
    }
    if issuer_id == guild.owner_id {
        return Err("The server owner gave this penalty, so only they can take it back.");
    }
    if bot_owner_ids.contains(&issuer_id.get()) {
        return Err(
            "A bot owner gave this penalty, so only the server owner or a bot owner can take it back.",
        );
    }
    let is_admin = |member: &Member| guild.member_permissions(member).administrator();
    if issuer.is_some_and(is_admin) && !guild.members.get(&actor_id).is_some_and(is_admin) {
        return Err("An admin gave this penalty, so only an admin can take it back.");
    }
    Ok(())
}

/// Whether someone may void a case that `issuer_id` gave. Without an appeal, moderators can't undo
/// each other's decisions: it takes a higher role, or an owner if the moderator has left.
pub(crate) fn check_may_void(
    guild: &serenity::Guild,
    actor_id: UserId,
    issuer_id: i64,
    issuer: Option<&Member>,
    bot_owner_ids: &std::collections::HashSet<u64>,
) -> Result<(), &'static str> {
    check_may_accept_appeal(guild, actor_id, issuer_id, issuer, bot_owner_ids)?;
    let by_the_bot = from_db_id(issuer_id).is_none();
    let is_own = issuer_id == actor_id.get() as i64;
    if by_the_bot || is_own || is_owner(guild, actor_id, bot_owner_ids) {
        return Ok(());
    }
    let Some(issuer) = issuer else {
        return Err(
            "The moderator who gave this penalty isn't in the server anymore, so only the server owner can void the case.",
        );
    };
    let Some(actor) = guild.members.get(&actor_id) else {
        return Err("Could not verify your live server roles right now.");
    };
    if guild.member_permissions(actor).administrator()
        || top_role_rank(guild, &actor.roles) > top_role_rank(guild, &issuer.roles)
    {
        return Ok(());
    }
    Err(
        "Only an admin, or someone with a higher role than the moderator who gave this penalty, can void the case.",
    )
}

fn is_owner(
    guild: &serenity::Guild,
    user_id: UserId,
    bot_owner_ids: &std::collections::HashSet<u64>,
) -> bool {
    user_id == guild.owner_id || bot_owner_ids.contains(&user_id.get())
}

/// Whether someone may have the bot lift a penalty on Discord. That takes the permission that
/// Discord would ask of them.
pub(crate) fn check_may_lift(
    guild: &serenity::Guild,
    actor_id: UserId,
    action: &str,
    bot_owner_ids: &std::collections::HashSet<u64>,
) -> Result<(), &'static str> {
    let (permission, missing) = match action {
        "ban" | "tempban" => (
            Permissions::BAN_MEMBERS,
            "Discord's Ban Members or Administrator permission is required to reverse a ban.",
        ),
        "timeout" => (
            Permissions::MODERATE_MEMBERS,
            "Discord's Moderate Members or Administrator permission is required to reverse a timeout.",
        ),
        _ => return Ok(()),
    };
    if actor_id == guild.owner_id || bot_owner_ids.contains(&actor_id.get()) {
        return Ok(());
    }
    let Some(actor) = guild.members.get(&actor_id) else {
        return Err("Could not verify your live server permissions right now.");
    };
    let permissions = guild.member_permissions(actor);
    if permissions.administrator() || permissions.contains(permission) {
        Ok(())
    } else {
        Err(missing)
    }
}

/// Pure cached role-hierarchy check verifying BOTH actor-vs-target AND bot-vs-target hierarchy
/// (matching `check_hierarchy_for_actor`).
pub(crate) fn check_member_hierarchy_in_guild_with_bot(
    guild: &serenity::Guild,
    bot_id: UserId,
    actor_id: UserId,
    target: &Member,
    bot_owner_ids: &std::collections::HashSet<u64>,
) -> Result<(), &'static str> {
    if target.user.id == bot_id {
        return Err("You can't moderate this bot.");
    }
    check_member_hierarchy_in_guild(guild, actor_id, target, bot_owner_ids)?;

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
    let bot_rank = guild
        .members
        .get(&bot_id)
        .map(|bm| top_rank(&bm.roles))
        .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)));
    if bot_rank <= target_rank {
        return Err("The bot's highest role must be above this member's roles to do that.");
    }

    Ok(())
}

/// Format a moderation actor ID cleanly, avoiding broken `<@0>` mentions for native/system events.
pub fn format_moderator_mention(moderator_id: i64) -> String {
    if moderator_id <= 0 {
        "Unknown / System".to_string()
    } else {
        format!("<@{moderator_id}>")
    }
}

fn guild_top_role_rank(guild: &serenity::Guild, roles: &[RoleId]) -> (i16, std::cmp::Reverse<u64>) {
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
}

/// Check whether `actor` may add or delete staff notes about `target_user_id`.
/// Blocks self-notes and notes on equal/higher-ranked staff (guild/bot owners exempt).
/// Fails closed if `target_user_id` is not present in the guild member cache.
pub(crate) fn can_actor_manage_staff_notes_for(
    cache: &serenity::Cache,
    guild_id: GuildId,
    actor: &Member,
    target_user_id: UserId,
    state: &AppState,
) -> Result<(), &'static str> {
    if state.config.bot_owner_ids.contains(&actor.user.id.get()) {
        return Ok(());
    }
    let Some(guild) = cache.guild(guild_id) else {
        if target_user_id == actor.user.id {
            return Err("You can't add or delete staff notes on yourself.");
        }
        return Err("Couldn't verify role hierarchy right now. Try again in a moment.");
    };
    if guild.owner_id == actor.user.id {
        return Ok(());
    }
    if target_user_id == actor.user.id {
        return Err("You can't add or delete staff notes on yourself.");
    }
    if target_user_id == guild.owner_id {
        return Err("You can't add or delete staff notes on the server owner.");
    }
    let Some(target_member) = guild.members.get(&target_user_id) else {
        return Err(
            "Couldn't verify that member's server roles right now (they may not be cached or may have left).",
        );
    };
    if guild_top_role_rank(&guild, &actor.roles)
        <= guild_top_role_rank(&guild, &target_member.roles)
    {
        return Err("You can't add or delete staff notes on someone with an equal or higher role.");
    }
    Ok(())
}

/// Check whether `actor` may view staff notes about `target_user_id`.
/// Owners and Administrators can view all notes; non-admin moderators cannot view notes
/// about themselves, equal/higher-ranked staff, or uncached members (fail-closed).
pub(crate) fn can_actor_view_staff_notes_for(
    cache: &serenity::Cache,
    guild_id: GuildId,
    actor: &Member,
    target_user_id: UserId,
    state: &AppState,
) -> bool {
    if state.config.bot_owner_ids.contains(&actor.user.id.get()) {
        return true;
    }
    let Some(guild) = cache.guild(guild_id) else {
        return false;
    };
    if guild.owner_id == actor.user.id || guild.member_permissions(actor).administrator() {
        return true;
    }
    if target_user_id == actor.user.id || target_user_id == guild.owner_id {
        return false;
    }
    let Some(target_member) = guild.members.get(&target_user_id) else {
        return false;
    };
    guild_top_role_rank(&guild, &actor.roles) > guild_top_role_rank(&guild, &target_member.roles)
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

/// Resolve effective `mod_log_channel_id` for a guild via `ResolvedGuildConfig`
/// (respecting DB overrides, explicit admin clearing, and never bleeding `.env` IDs into other guilds).
pub async fn resolve_mod_log_channel(state: &AppState, guild_id: GuildId) -> Option<ChannelId> {
    let gcfg = state.guild_config(guild_id.get()).await;
    gcfg.mod_log_channel_id
        .and_then(std::num::NonZeroU64::new)
        .map(|nz| ChannelId::new(nz.get()))
}

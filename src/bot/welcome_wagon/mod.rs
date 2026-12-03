mod commands;
mod newmembers;
mod newmembers_actions;
mod newmembers_render;
mod tasks;

use poise::serenity_prelude as serenity;
use serenity::{GuildId, Member, Message, MessageType, RoleId};
use tracing::warn;

use crate::bot::BotContext;
use crate::db;
use crate::db::guilds::ResolvedGuildConfig;
use crate::state::AppState;

pub use commands::{
    build_batch_graduation_celebration_v2, build_graduation_celebration_v2, graduate, ungraduate,
};
pub use newmembers::newmembers;
pub use newmembers_actions::handle_suggest_quick_grad_interaction;
pub use tasks::{
    SuggestReportError, run_suggest_graduates_once, spawn_graduation_queue_task,
    spawn_suggest_graduates_task,
};

/// Track message activity for all non-bot, non-system messages outside the waiting room.
pub async fn on_message(message: &Message, state: &AppState) {
    if message.author.bot() {
        return;
    }
    if !matches!(
        message.kind,
        MessageType::Regular | MessageType::InlineReply
    ) {
        return;
    }
    let Some(guild_id) = message.guild_id else {
        return;
    };
    let gid = guild_id.get();
    if !state.is_guild_allowed(gid) {
        return;
    }
    let gcfg = state.guild_config(gid).await;
    if gcfg.approval_waiting_room_channel_id == Some(message.channel_id.get()) {
        return;
    }

    if let Err(err) =
        db::activity::increment_message_count(&state.pool, gid, message.author.id.get()).await
    {
        warn!(guild_id = gid, user_id = message.author.id.get(), error = %err, "Failed to increment activity message count");
    }
}

/// Check whether an explicit live `Member` holds Welcome Wagon, Administrator, or Bot Owner access
/// using an already-resolved per-guild configuration.
pub fn member_has_welcome_wagon_permission_with_config(
    cache: &serenity::Cache,
    guild_id: GuildId,
    member: &Member,
    state: &AppState,
    gcfg: &ResolvedGuildConfig,
) -> bool {
    if state.config.bot_owner_ids.contains(&member.user.id.get()) {
        return true;
    }
    let is_admin = cache
        .guild(guild_id)
        .map(|g| g.owner_id == member.user.id || g.member_permissions(member).administrator())
        .unwrap_or(false);
    if is_admin {
        return true;
    }
    gcfg.welcome_wagon_role_id
        .is_some_and(|role_id| member.roles.contains(&RoleId::new(role_id)))
}

/// Check whether an explicit live `Member` holds Welcome Wagon, Administrator, or Bot Owner access.
/// Uses the cached per-guild configuration when warm (never leaking `.env` IDs into other guilds).
pub fn member_has_welcome_wagon_permission(
    cache: &serenity::Cache,
    guild_id: GuildId,
    member: &Member,
    state: &AppState,
) -> bool {
    if state.config.bot_owner_ids.contains(&member.user.id.get()) {
        return true;
    }
    let is_admin = cache
        .guild(guild_id)
        .map(|g| g.owner_id == member.user.id || g.member_permissions(member).administrator())
        .unwrap_or(false);
    if is_admin {
        return true;
    }
    let gid = guild_id.get();
    let role_id = if let Some(entry) = state.guild_config_cache.get(&gid) {
        entry.1.welcome_wagon_role_id
    } else if state.config.guild_id == Some(gid) {
        state.config.welcome_wagon_role_id
    } else {
        None
    };
    role_id.is_some_and(|rid| member.roles.contains(&RoleId::new(rid)))
}

pub async fn has_welcome_wagon_permission(ctx: BotContext<'_>) -> bool {
    if ctx
        .data()
        .config
        .bot_owner_ids
        .contains(&ctx.author().id.get())
    {
        return true;
    }
    let Some(guild_id) = ctx.guild_id() else {
        return false;
    };
    let Some(member) = ctx.author_member().await else {
        return false;
    };
    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    member_has_welcome_wagon_permission_with_config(
        ctx.cache(),
        guild_id,
        &member,
        &ctx.data(),
        &gcfg,
    )
}

pub fn chunk_lines(lines: &[String], max_chars: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();

    for line in lines {
        let needed = if current.is_empty() {
            line.len()
        } else {
            current.len() + 1 + line.len()
        };
        if needed > max_chars && !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(line);
    }

    if !current.is_empty() {
        chunks.push(current);
    }

    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_long_member_lists_under_discord_limit() {
        let lines: Vec<String> = (0..100)
            .map(|i| format!("**Member {i:03}**: 42 messages"))
            .collect();
        let chunks = chunk_lines(&lines, 300);
        assert!(chunks.len() > 1);
        for chunk in chunks {
            assert!(chunk.len() <= 300);
        }
    }
}

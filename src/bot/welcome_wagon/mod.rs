pub mod checkins;
mod commands;
mod newmembers;
mod newmembers_actions;
mod newmembers_render;
mod queue;
mod tasks;

use std::sync::LazyLock;

use dashmap::DashSet;
use poise::serenity_prelude as serenity;
use serenity::{GuildId, Member, Message, MessageType, RoleId};
use tracing::warn;

use crate::bot::BotContext;
use crate::db;
use crate::db::guilds::ResolvedGuildConfig;
use crate::state::AppState;

pub use checkins::{
    FallingOffSweepResult, JOB_CHECKIN_DMS, JOB_FALLING_OFF, build_falling_off_shadow_event,
    build_welcome_checkin_dm_shadow_event, handle_checkin_interaction,
    post_welcome_escalation_card, run_checkin_dm_tick_for_guild, run_falling_off_sweep_once,
    spawn_checkin_dm_task, spawn_falling_off_task,
};
pub use commands::{
    build_batch_graduation_celebration_v2, build_graduation_celebration_v2, graduate, ungraduate,
};
pub use newmembers::newmembers;
pub use newmembers_actions::handle_suggest_quick_grad_interaction;
pub(crate) use newmembers_actions::{submit_queue_action, submit_quick_graduate};
pub(crate) use queue::add_unlisted_newcomers;
pub use tasks::{
    SuggestReportError, build_welcome_graduation_shadow_event, run_suggest_graduates_once,
    spawn_graduation_queue_task, spawn_suggest_graduates_task,
};

static GRADUATIONS_IN_FLIGHT: LazyLock<DashSet<(u64, u64)>> = LazyLock::new(DashSet::new);

/// RAII in-flight graduation lock keyed by `(guild_id, user_id)` so concurrent double-clicks
/// across `/graduate`, `/newmembers`, `/dossier`, dashboard API, and queue workers cannot
/// duplicate celebration cards, congrats DMs, or audit logs (`CHAOS-12`).
#[derive(Debug)]
pub struct GraduationInFlightGuard {
    key: (u64, u64),
}

impl GraduationInFlightGuard {
    pub fn try_acquire(guild_id: u64, user_id: u64) -> Option<Self> {
        let key = (guild_id, user_id);
        GRADUATIONS_IN_FLIGHT.insert(key).then_some(Self { key })
    }
}

impl Drop for GraduationInFlightGuard {
    fn drop(&mut self) {
        GRADUATIONS_IN_FLIGHT.remove(&self.key);
    }
}

/// Pure, unit-testable authority and role-hierarchy gate for Welcome Wagon `/graduate`,
/// `/ungraduate`, `/newmembers` Quick Graduate, and `/dossier` Graduate actions (`COMM-16`).
#[allow(clippy::too_many_arguments)]
pub fn check_welcome_wagon_target_authority_attrs(
    actor_id: u64,
    target_id: u64,
    target_is_bot: bool,
    target_is_guild_owner: bool,
    target_is_staff_or_admin: bool,
    actor_is_admin_or_owner: bool,
    allow_admin_on_staff: bool,
    bot_rank: (i16, std::cmp::Reverse<u64>),
    nit_rank: Option<(i16, std::cmp::Reverse<u64>)>,
    actor_outranks_target: Result<(), &'static str>,
) -> Result<(), &'static str> {
    if target_is_bot {
        return Err("Bots cannot be placed in or graduated from New In Town.");
    }
    if actor_id == target_id {
        return Err("You cannot modify your own New In Town status.");
    }
    if target_is_guild_owner {
        return Err("You cannot change New In Town status for the server owner.");
    }
    if target_is_staff_or_admin {
        if !allow_admin_on_staff {
            return Err("Staff members cannot be returned to the New In Town program.");
        }
        if !actor_is_admin_or_owner {
            return Err("Only admins can graduate staff members from New In Town.");
        }
    }
    if let Some(nr) = nit_rank
        && bot_rank <= nr
    {
        return Err("The bot's highest role must be above the New In Town role.");
    }
    actor_outranks_target
}

/// Live Discord guild check enforcing non-bot, non-self, non-owner, staff, and role-hierarchy
/// constraints across `/graduate`, `/ungraduate`, `/newmembers`, and `/dossier` (`COMM-16`).
#[allow(clippy::too_many_arguments)]
pub fn verify_discord_welcome_wagon_target_authority(
    cache: &serenity::Cache,
    state: &AppState,
    gcfg: &ResolvedGuildConfig,
    guild_id: GuildId,
    nit_role_id: RoleId,
    actor: &Member,
    target: &Member,
    allow_admin_on_staff: bool,
) -> Result<(), &'static str> {
    if target.user.bot() {
        return Err("Bots cannot be placed in or graduated from New In Town.");
    }
    if actor.user.id == target.user.id {
        return Err("You cannot modify your own New In Town status.");
    }

    let bot_id = cache.current_user().id;
    let is_bot_owner = state.config.bot_owner_ids.contains(&actor.user.id.get());
    let target_is_staff =
        crate::bot::moderation::member_is_staff_moderator(cache, guild_id, target, state, gcfg)
            || member_has_welcome_wagon_permission_with_config(
                cache, guild_id, target, state, gcfg,
            );

    let Some(guild) = cache.guild(guild_id) else {
        return Err("Server role cache is temporarily unavailable. Please try again in a moment.");
    };
    let target_is_guild_owner = target.user.id == guild.owner_id;
    let target_is_staff_or_admin =
        target_is_staff || guild.member_permissions(target).administrator();
    let actor_is_admin_or_owner = is_bot_owner
        || actor.user.id == guild.owner_id
        || guild.member_permissions(actor).administrator();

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
    let bot_rank = guild
        .members
        .get(&bot_id)
        .map(|bm| top_rank(&bm.roles))
        .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)));
    let nit_rank = guild
        .roles
        .get(&nit_role_id)
        .map(|r| (r.position, std::cmp::Reverse(r.id.get())));
    let actor_outranks_target = crate::bot::moderation::check_member_hierarchy_in_guild(
        &guild,
        actor.user.id,
        target,
        &state.config.bot_owner_ids,
    );

    check_welcome_wagon_target_authority_attrs(
        actor.user.id.get(),
        target.user.id.get(),
        target.user.bot(),
        target_is_guild_owner,
        target_is_staff_or_admin,
        actor_is_admin_or_owner,
        allow_admin_on_staff,
        bot_rank,
        nit_rank,
        actor_outranks_target,
    )
}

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
    if state
        .is_privacy_restricted(gid, message.author.id.get(), "xp_tracking")
        .await
    {
        return;
    }

    if let Err(err) =
        db::activity::increment_message_count(&state.pool, gid, message.author.id.get()).await
    {
        warn!(guild_id = gid, user_id = message.author.id.get(), error = %err, "Failed to increment activity message count");
        return;
    }

    // Clear any falling-off flag immediately when a New In Town newcomer speaks up (`COMM-10`).
    // Checking the live New In Town role first avoids extra DB queries for veteran chatters.
    let maybe_newcomer = match (gcfg.welcome_new_in_town_role_id, message.member.as_ref()) {
        (Some(nit_id), Some(m)) => m.roles.iter().any(|r| r.get() == nit_id),
        (Some(_), None) => true,
        (None, _) => false,
    };
    if maybe_newcomer {
        let _ = db::onboarding::welcome_queue::clear_falling_off_flag_for_user(
            &state.pool,
            gid,
            message.author.id.get(),
        )
        .await;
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

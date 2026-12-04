use std::time::Duration;

use chrono::{DateTime, Utc};
use poise::serenity_prelude as serenity;
use serenity::{Color, EditRole, Guild, GuildId, Permissions, Role, RoleId, UserId};
use tracing::{info, warn};

use crate::bot::busy::send_ephemeral_with_share;
use crate::bot::ui::{button_row, container, divider, safe_v2_text, text};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::guilds::ResolvedGuildConfig;
use crate::db::tomato::SPLATTED_DURATION_SECS;
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::ensure_configured_guild;

pub const DEFAULT_SPLATTED_ROLE_NAME: &str = "🍅 Splatted";

/// Check whether `role_id` is `@everyone` or one of this guild's configured staff / onboarding
/// system roles that must never be used as a temporary cosmetic `🍅 Splatted` badge.
pub fn is_reserved_splatted_role(guild_id: u64, role_id: u64, gcfg: &ResolvedGuildConfig) -> bool {
    role_id == guild_id || gcfg.is_system_role(role_id)
}

async fn guild_supporter_role_id(state: &AppState, guild_id: GuildId) -> Option<u64> {
    let env_fallback = if state.config.guild_id == Some(guild_id.get()) {
        state.config.supporter_role_id
    } else {
        None
    };
    db::donations::get_settings(&state.pool, guild_id.get(), "", env_fallback)
        .await
        .ok()
        .and_then(|s| s.supporter_role_id)
        .and_then(from_db_id)
        .map(|nz| nz.get())
        .or(env_fallback)
}

fn dangerous_splatted_permissions() -> Permissions {
    Permissions::ADMINISTRATOR
        | Permissions::MANAGE_GUILD
        | Permissions::MANAGE_ROLES
        | Permissions::MANAGE_CHANNELS
        | Permissions::KICK_MEMBERS
        | Permissions::BAN_MEMBERS
        | Permissions::MODERATE_MEMBERS
        | Permissions::MANAGE_MESSAGES
        | Permissions::MENTION_EVERYONE
        | Permissions::MANAGE_WEBHOOKS
        | Permissions::VIEW_AUDIT_LOG
        | Permissions::MANAGE_THREADS
        | Permissions::MANAGE_NICKNAMES
        | Permissions::MUTE_MEMBERS
        | Permissions::DEAFEN_MEMBERS
        | Permissions::MOVE_MEMBERS
        | Permissions::MANAGE_EVENTS
        | Permissions::MANAGE_GUILD_EXPRESSIONS
}

/// Pure cosmetic-role safety validator used by both live Discord checks and unit tests.
pub fn validate_cosmetic_splatted_role_attrs(
    guild_id: u64,
    role_id: u64,
    managed: bool,
    permissions: Permissions,
    role_position: i16,
    bot_top_rank: Option<(i16, std::cmp::Reverse<u64>)>,
    gcfg: &ResolvedGuildConfig,
) -> Result<(), &'static str> {
    if role_id == guild_id || managed {
        return Err("Pick a regular cosmetic server role (not @everyone or an integration role).");
    }
    if is_reserved_splatted_role(guild_id, role_id, gcfg) {
        return Err(
            "That role is used for server staff or onboarding access. Pick a separate cosmetic role for Splatted.",
        );
    }
    if permissions.intersects(dangerous_splatted_permissions()) {
        return Err(
            "For safety, the Splatted role can't have moderation, admin, or management permissions. Pick a cosmetic role with no special permissions.",
        );
    }
    let Some(bot_top) = bot_top_rank else {
        return Err(
            "My highest role needs to sit above the Splatted role so I can add and remove it.",
        );
    };
    let target_rank = (role_position, std::cmp::Reverse(role_id));
    if bot_top <= target_rank {
        return Err(
            "My highest role needs to sit above the Splatted role so I can add and remove it.",
        );
    }
    Ok(())
}

/// Verify a Discord role is safe to use as a temporary cosmetic `🍅 Splatted` badge:
/// must not be `@everyone`, must not be managed/integration-owned, must not be a configured
/// staff or onboarding role, must carry zero privileged permissions, and must sit strictly
/// below the bot's highest role.
pub fn validate_cosmetic_splatted_role(
    guild: &Guild,
    bot_id: UserId,
    role: &Role,
    gcfg: &ResolvedGuildConfig,
) -> Result<(), &'static str> {
    let bot_top_rank = guild.members.get(&bot_id).and_then(|bm| {
        bm.roles
            .iter()
            .filter_map(|r| {
                guild
                    .roles
                    .get(r)
                    .map(|rl| (rl.position, std::cmp::Reverse(rl.id.get())))
            })
            .max()
    });
    validate_cosmetic_splatted_role_attrs(
        guild.id.get(),
        role.id.get(),
        role.managed(),
        role.permissions,
        role.position,
        bot_top_rank,
        gcfg,
    )
}

fn staff_hierarchy_ceiling_permissions() -> Permissions {
    Permissions::ADMINISTRATOR
        | Permissions::MANAGE_GUILD
        | Permissions::MANAGE_ROLES
        | Permissions::KICK_MEMBERS
        | Permissions::BAN_MEMBERS
        | Permissions::MODERATE_MEMBERS
        | Permissions::MANAGE_NICKNAMES
}

/// Minimal guild role metadata needed to compute a safe Discord hierarchy position for `🍅 Splatted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuildRoleRankInfo {
    pub id: u64,
    pub position: i16,
    pub permissions: Permissions,
    pub color: u32,
}

/// Compute a higher safe Discord role position for the cosmetic `🍅 Splatted` role so its tomato-red
/// color briefly overrides other cosmetic roles, while staying strictly below the bot's highest role
/// and every staff/moderation hierarchy role.
///
/// Returns `Some(target_position)` only when moving the role strictly higher is safe and needed.
/// When `only_if_shadowed_by_colored` is `true`, skips repositioning if `🍅 Splatted` already
/// outranks every colored (`color != 0`) non-staff role below the staff/bot ceiling.
pub fn compute_target_splatted_role_position(
    guild_id: u64,
    splatted_role_id: u64,
    bot_top_pos: Option<i16>,
    roles: &[GuildRoleRankInfo],
    gcfg: &ResolvedGuildConfig,
    only_if_shadowed_by_colored: bool,
) -> Option<i16> {
    let bot_top_pos = bot_top_pos?;
    let splatted = roles.iter().find(|r| r.id == splatted_role_id)?;

    let staff_perms = staff_hierarchy_ceiling_permissions();
    let mut ceiling_pos = bot_top_pos;
    for r in roles {
        if r.id == guild_id || r.id == splatted_role_id || r.position <= 0 {
            continue;
        }
        let is_staff_ceiling = r.permissions.intersects(staff_perms)
            || gcfg.flag_moderator_role_ids.contains(&r.id)
            || gcfg.welcome_wagon_role_id == Some(r.id);
        if is_staff_ceiling {
            ceiling_pos = ceiling_pos.min(r.position);
        }
    }

    let max_safe_pos = ceiling_pos.saturating_sub(1);
    if max_safe_pos < 1 || splatted.position >= max_safe_pos {
        return None;
    }

    let splatted_rank = (splatted.position, std::cmp::Reverse(splatted.id));
    let highest_other_below_ceiling = roles
        .iter()
        .filter(|r| {
            r.id != guild_id
                && r.id != splatted_role_id
                && r.position > 0
                && r.position < ceiling_pos
        })
        .map(|r| (r.position, std::cmp::Reverse(r.id)))
        .max()?;

    if only_if_shadowed_by_colored {
        let highest_colored_below_ceiling = roles
            .iter()
            .filter(|r| {
                r.id != guild_id
                    && r.id != splatted_role_id
                    && r.position > 0
                    && r.position < ceiling_pos
                    && r.color != 0
            })
            .map(|r| (r.position, std::cmp::Reverse(r.id)))
            .max()?;
        if splatted_rank > highest_colored_below_ceiling {
            return None;
        }
    } else if splatted_rank > highest_other_below_ceiling {
        return None;
    }

    let target_pos = highest_other_below_ceiling
        .0
        .saturating_add(1)
        .min(max_safe_pos);
    if target_pos <= splatted.position {
        return None;
    }
    Some(target_pos)
}

/// Caller MUST already hold `state.splatted_role_lock_for(guild_id.get())`.
/// Raises the bot-managed `🍅 Splatted` role above other cosmetic roles (strictly below the bot and
/// staff/moderation roles) so its color temporarily overrides other cosmetic roles.
async fn ensure_splatted_role_priority_locked(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    role_id: RoleId,
    only_if_shadowed_by_colored: bool,
) {
    let gid = guild_id.get();
    let rid = role_id.get();
    let priority_key = (gid, rid);
    let bot_id = cache.current_user().id;
    let Some(bot_role_ids) = cache.guild(guild_id).and_then(|g| {
        g.members
            .get(&bot_id)
            .map(|bm| bm.roles.iter().copied().collect::<Vec<_>>())
    }) else {
        return;
    };

    let live_roles = match guild_id.roles(http).await {
        Ok(r) => r,
        Err(err) => {
            warn!(
                guild_id = gid,
                role_id = rid,
                error = %err,
                "Could not fetch guild roles to verify 🍅 Splatted role priority"
            );
            return;
        }
    };

    let bot_top_rank = bot_role_ids
        .iter()
        .filter_map(|r_id| {
            live_roles
                .get(r_id)
                .map(|r| (r.position, std::cmp::Reverse(r.id.get())))
        })
        .max();

    let Some(role) = live_roles.get(&role_id) else {
        return;
    };
    if guild_supporter_role_id(state, guild_id).await == Some(rid) {
        state.splatted_role_priority_checked.insert(priority_key);
        return;
    }
    if !role.name.eq_ignore_ascii_case(DEFAULT_SPLATTED_ROLE_NAME) {
        state.splatted_role_priority_checked.insert(priority_key);
        return;
    }
    let gcfg = state.guild_config(gid).await;
    if validate_cosmetic_splatted_role_attrs(
        gid,
        role.id.get(),
        role.managed(),
        role.permissions,
        role.position,
        bot_top_rank,
        &gcfg,
    )
    .is_err()
    {
        state.splatted_role_priority_checked.insert(priority_key);
        return;
    }

    let rank_infos: Vec<GuildRoleRankInfo> = live_roles
        .iter()
        .map(|r| GuildRoleRankInfo {
            id: r.id.get(),
            position: r.position,
            permissions: r.permissions,
            color: r.colour.0,
        })
        .collect();

    if let Some(target_pos) = compute_target_splatted_role_position(
        gid,
        rid,
        bot_top_rank.map(|(pos, _)| pos),
        &rank_infos,
        &gcfg,
        only_if_shadowed_by_colored,
    ) {
        let old_pos = role.position;
        match guild_id
            .edit_role_positions(
                http,
                [(role_id, target_pos)],
                Some("Position temporary 🍅 Splatted cosmetic role above other cosmetic roles."),
            )
            .await
        {
            Ok(_) => {
                info!(
                    guild_id = gid,
                    role_id = rid,
                    old_position = old_pos,
                    new_position = target_pos,
                    "Raised cosmetic 🍅 Splatted role priority above other cosmetic roles"
                );
            }
            Err(err) => {
                warn!(
                    guild_id = gid,
                    role_id = rid,
                    old_position = old_pos,
                    target_position = target_pos,
                    error = %err,
                    "Could not raise 🍅 Splatted role priority (check Manage Roles permission and role hierarchy)"
                );
            }
        }
    }

    state.splatted_role_priority_checked.insert(priority_key);
}

/// One-time check per boot for an already-saved default `🍅 Splatted` role so existing servers
/// whose role was created at the bottom automatically lift it above other colored cosmetic roles.
async fn ensure_saved_default_splatted_role_priority(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    role_id: RoleId,
) {
    let priority_key = (guild_id.get(), role_id.get());
    if state.splatted_role_priority_checked.contains(&priority_key) {
        return;
    }
    let bot_id = cache.current_user().id;
    let cached_is_default = match cache.guild(guild_id) {
        None => return,
        Some(g) => {
            if !g.members.contains_key(&bot_id) {
                return;
            }
            match g.roles.get(&role_id) {
                None => return,
                Some(r) => r.name.eq_ignore_ascii_case(DEFAULT_SPLATTED_ROLE_NAME),
            }
        }
    };
    if !cached_is_default {
        state.splatted_role_priority_checked.insert(priority_key);
        return;
    }

    let lock = state.splatted_role_lock_for(guild_id.get());
    let _guard = lock.lock().await;
    if state.splatted_role_priority_checked.contains(&priority_key) {
        return;
    }
    ensure_splatted_role_priority_locked(http, cache, state, guild_id, role_id, true).await;
}

enum SavedRoleState {
    Valid(RoleId),
    InvalidExisting(&'static str),
    Deleted,
    CacheNotReady,
}

enum DefaultRoleScan {
    FoundSafe(RoleId),
    FoundUnsafe {
        role_id: RoleId,
        reason: &'static str,
    },
    NotFound,
    CacheNotReady,
}

fn inspect_saved_splatted_role(
    cache: &serenity::Cache,
    guild_id: GuildId,
    role_id: RoleId,
    gcfg: &ResolvedGuildConfig,
) -> SavedRoleState {
    let bot_id = cache.current_user().id;
    let Some(guild) = cache.guild(guild_id) else {
        return SavedRoleState::CacheNotReady;
    };
    if !guild.members.contains_key(&bot_id) {
        return SavedRoleState::CacheNotReady;
    }
    match guild.roles.get(&role_id) {
        None => SavedRoleState::Deleted,
        Some(role) => match validate_cosmetic_splatted_role(&guild, bot_id, role, gcfg) {
            Ok(()) => SavedRoleState::Valid(role_id),
            Err(reason) => SavedRoleState::InvalidExisting(reason),
        },
    }
}

fn inspect_default_named_splatted_role(
    cache: &serenity::Cache,
    guild_id: GuildId,
    gcfg: &ResolvedGuildConfig,
) -> DefaultRoleScan {
    let bot_id = cache.current_user().id;
    let Some(guild) = cache.guild(guild_id) else {
        return DefaultRoleScan::CacheNotReady;
    };
    if !guild.members.contains_key(&bot_id) {
        return DefaultRoleScan::CacheNotReady;
    }
    let mut first_unsafe: Option<(RoleId, &'static str)> = None;
    for role in guild.roles.iter() {
        if role.name.eq_ignore_ascii_case(DEFAULT_SPLATTED_ROLE_NAME) {
            match validate_cosmetic_splatted_role(&guild, bot_id, role, gcfg) {
                Ok(()) => return DefaultRoleScan::FoundSafe(role.id),
                Err(reason) => {
                    first_unsafe.get_or_insert((role.id, reason));
                }
            }
        }
    }
    match first_unsafe {
        Some((role_id, reason)) => DefaultRoleScan::FoundUnsafe { role_id, reason },
        None => DefaultRoleScan::NotFound,
    }
}

/// Resolve the configured cosmetic `🍅 Splatted` role, or auto-find / auto-create it once if
/// never configured or if a previously saved role was deleted in Discord (respecting explicit
/// admin clearing in `cleared_fields`).
/// Fails closed (returns `None`) on transient DB errors or an unready guild/bot cache so
/// duplicate roles are never created.
async fn resolve_or_create_splatted_role(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
) -> Option<RoleId> {
    let gid = guild_id.get();
    let gcfg = state.guild_config(gid).await;
    if !gcfg.tomato_splatted_role_enabled || gcfg.tomato_splatted_role_disabled {
        return None;
    }
    let settings = match db::settings::get_guild_settings(&state.pool, gid).await {
        Ok(s) => s,
        Err(err) => {
            warn!(guild_id = gid, error = %err, "Failed to read guild settings for 🍅 Splatted role; skipping");
            return None;
        }
    };
    let supporter_rid = guild_supporter_role_id(state, guild_id).await;
    if let Some(ref s) = settings {
        if s.is_field_cleared("tomato_splatted_role_id")
            || (!s.tomato_splatted_role_enabled && s.tomato_splatted_role_id.is_none())
        {
            return None;
        }
        if let Some(raw) = s.tomato_splatted_role_id.and_then(from_db_id) {
            if supporter_rid == Some(raw.get()) {
                warn!(
                    guild_id = gid,
                    role_id = raw.get(),
                    "Configured 🍅 Splatted role matches Supporter role; refusing to assign"
                );
                return None;
            }
            let rid = RoleId::new(raw.get());
            match inspect_saved_splatted_role(cache, guild_id, rid, &gcfg) {
                SavedRoleState::Valid(valid_id) => {
                    ensure_saved_default_splatted_role_priority(
                        http, cache, state, guild_id, valid_id,
                    )
                    .await;
                    return Some(valid_id);
                }
                SavedRoleState::InvalidExisting(reason) => {
                    warn!(
                        guild_id = gid,
                        role_id = rid.get(),
                        reason,
                        "Configured 🍅 Splatted role is no longer assignable; skipping"
                    );
                    return None;
                }
                SavedRoleState::CacheNotReady => return None,
                SavedRoleState::Deleted => {
                    // Fall through under lock to cleanly recover by re-binding or recreating once.
                }
            }
        }
    }

    // Serialize one-time auto-find / auto-creation so simultaneous splats never create duplicate roles.
    let lock = state.splatted_role_lock_for(gid);
    let _guard = lock.lock().await;

    // Re-check DB under lock in case another task just created/saved or disabled it.
    let fresh_gcfg = state.guild_config(gid).await;
    if !fresh_gcfg.tomato_splatted_role_enabled || fresh_gcfg.tomato_splatted_role_disabled {
        return None;
    }
    let fresh_settings = match db::settings::get_guild_settings(&state.pool, gid).await {
        Ok(s) => s,
        Err(err) => {
            warn!(guild_id = gid, error = %err, "Failed to re-read guild settings under splatted_role_lock");
            return None;
        }
    };
    if let Some(s) = fresh_settings {
        if s.is_field_cleared("tomato_splatted_role_id")
            || (!s.tomato_splatted_role_enabled && s.tomato_splatted_role_id.is_none())
        {
            return None;
        }
        if let Some(raw) = s.tomato_splatted_role_id.and_then(from_db_id) {
            if supporter_rid == Some(raw.get()) {
                warn!(
                    guild_id = gid,
                    role_id = raw.get(),
                    "Configured 🍅 Splatted role matches Supporter role; refusing to assign"
                );
                return None;
            }
            let rid = RoleId::new(raw.get());
            match inspect_saved_splatted_role(cache, guild_id, rid, &gcfg) {
                SavedRoleState::Valid(valid_id) => {
                    if !state
                        .splatted_role_priority_checked
                        .contains(&(gid, valid_id.get()))
                    {
                        ensure_splatted_role_priority_locked(
                            http, cache, state, guild_id, valid_id, true,
                        )
                        .await;
                    }
                    return Some(valid_id);
                }
                SavedRoleState::InvalidExisting(reason) => {
                    warn!(
                        guild_id = gid,
                        role_id = rid.get(),
                        reason,
                        "Configured 🍅 Splatted role is no longer assignable; skipping"
                    );
                    return None;
                }
                SavedRoleState::CacheNotReady => return None,
                SavedRoleState::Deleted => {
                    info!(
                        guild_id = gid,
                        old_role_id = rid.get(),
                        "Previously saved 🍅 Splatted role was deleted in Discord; recovering"
                    );
                }
            }
        }
    }

    // Check if a `🍅 Splatted` role already exists in the guild cache (requiring bot member cached).
    match inspect_default_named_splatted_role(cache, guild_id, &gcfg) {
        DefaultRoleScan::FoundSafe(rid) => {
            if supporter_rid == Some(rid.get()) {
                warn!(
                    guild_id = gid,
                    role_id = rid.get(),
                    "Existing 🍅 Splatted role matches Supporter role; skipping"
                );
                return None;
            }
            let _ =
                db::settings::set_tomato_splatted_role_id(&state.pool, gid, Some(rid.get()), false)
                    .await;
            state.invalidate_guild_config(gid);
            ensure_splatted_role_priority_locked(http, cache, state, guild_id, rid, false).await;
            return Some(rid);
        }
        DefaultRoleScan::FoundUnsafe { role_id, reason } => {
            warn!(
                guild_id = gid,
                role_id = role_id.get(),
                reason,
                "Found existing 🍅 Splatted role but it is not safe/assignable; skipping auto-create to avoid duplicates"
            );
            return None;
        }
        DefaultRoleScan::CacheNotReady => {
            warn!(
                guild_id = gid,
                "Guild or bot member not cached yet; deferring 🍅 Splatted role lookup/creation"
            );
            return None;
        }
        DefaultRoleScan::NotFound => {}
    }

    // Otherwise auto-create a safe, non-hoisted cosmetic `🍅 Splatted` role once.
    match guild_id
        .create_role(
            http,
            EditRole::new()
                .name(DEFAULT_SPLATTED_ROLE_NAME)
                .colour(Color::from_rgb(239, 68, 68))
                .permissions(Permissions::empty())
                .hoist(false)
                .mentionable(false),
        )
        .await
    {
        Ok(role) => {
            info!(
                guild_id = gid,
                role_id = role.id.get(),
                "Auto-created cosmetic 🍅 Splatted role for Tomato Game"
            );
            let _ = db::settings::set_tomato_splatted_role_id(
                &state.pool,
                gid,
                Some(role.id.get()),
                false,
            )
            .await;
            state.invalidate_guild_config(gid);
            ensure_splatted_role_priority_locked(http, cache, state, guild_id, role.id, false)
                .await;
            Some(role.id)
        }
        Err(err) => {
            warn!(
                guild_id = gid,
                error = %err,
                "Could not auto-create 🍅 Splatted role (check Manage Roles permission)"
            );
            None
        }
    }
}

/// Mark a member as visibly `🍅 SPLATTED` for 30 minutes and assign the cosmetic `🍅 Splatted` role.
/// Returns `Ok(Some(until_unix))` if marked, `Ok(None)` if the member is in Basil-Only / Opted Out
/// mode, or `Err(sqlx::Error)` on database failure.
pub(crate) async fn apply_splatted_status(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    user_id: UserId,
) -> Result<Option<i64>, sqlx::Error> {
    let gid = guild_id.get();
    let scope_key = state.tomato_scope_key(gid).await;
    let until = Utc::now() + chrono::Duration::seconds(SPLATTED_DURATION_SECS);
    let until_iso = until.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let marked =
        db::tomato::mark_user_splatted(&state.pool, &scope_key, gid, user_id.get(), &until_iso)
            .await?;
    if !marked {
        return Ok(None);
    }

    if let Some(role_id) = resolve_or_create_splatted_role(http, cache, state, guild_id).await {
        let already_has = cache.guild(guild_id).is_some_and(|g| {
            g.members
                .get(&user_id)
                .is_some_and(|m| m.roles.contains(&role_id))
        });
        if !already_has
            && let Err(err) = http
                .add_member_role(
                    guild_id,
                    user_id,
                    role_id,
                    Some("Splatted in the Tomato Game (temporary 30m role)."),
                )
                .await
        {
            warn!(
                guild_id = gid,
                user_id = user_id.get(),
                role_id = role_id.get(),
                error = %err,
                "Could not add 🍅 Splatted role to member"
            );
        }
    }

    Ok(Some(until.timestamp()))
}

enum RemoveCheck {
    Proceed,
    Done,
    RetryLater,
}

#[allow(clippy::too_many_arguments)]
async fn remove_role_if_safe(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    role_id: RoleId,
    user_id: UserId,
    check_cached_member_has_role: bool,
    audit_reason: &str,
) -> bool {
    if guild_supporter_role_id(state, guild_id).await == Some(role_id.get()) {
        return true;
    }
    let gcfg = state.guild_config(guild_id.get()).await;
    let bot_id = cache.current_user().id;
    let check = match cache.guild(guild_id) {
        None => RemoveCheck::RetryLater,
        Some(g) => {
            if !g.members.contains_key(&bot_id) {
                RemoveCheck::RetryLater
            } else {
                match g.roles.get(&role_id) {
                    None => RemoveCheck::Done,
                    Some(role) => {
                        let invalid_role =
                            validate_cosmetic_splatted_role(&g, bot_id, role, &gcfg).is_err();
                        let already_removed = check_cached_member_has_role
                            && g.members
                                .get(&user_id)
                                .is_some_and(|m| !m.roles.contains(&role_id));
                        if invalid_role || already_removed {
                            RemoveCheck::Done
                        } else {
                            RemoveCheck::Proceed
                        }
                    }
                }
            }
        }
    };
    match check {
        RemoveCheck::Done => return true,
        RemoveCheck::RetryLater => return false,
        RemoveCheck::Proceed => {}
    }

    match http
        .remove_member_role(guild_id, user_id, role_id, Some(audit_reason))
        .await
    {
        Ok(()) => true,
        Err(serenity::Error::Http(ref http_err)) if matches!(http_err.status_code(), Some(s) if s.as_u16() == 404 || s.as_u16() == 403) =>
        {
            warn!(
                user_id = user_id.get(),
                role_id = role_id.get(),
                error = %http_err,
                "Permanent error removing 🍅 Splatted role; clearing DB record"
            );
            true
        }
        Err(err) => {
            warn!(
                user_id = user_id.get(),
                role_id = role_id.get(),
                error = %err,
                "Transient error removing 🍅 Splatted role; will retry"
            );
            false
        }
    }
}

/// Remove the configured cosmetic `🍅 Splatted` role from a member (never auto-creates).
/// Returns `true` if cleared cleanly (or role/member no longer exists), or `false` on transient
/// cache/DB/Discord failure so the background sweeper retries on its next tick.
pub(super) async fn clear_splatted_role(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    user_id: UserId,
    check_cached_member_has_role: bool,
) -> bool {
    let settings = match db::settings::get_guild_settings(&state.pool, guild_id.get()).await {
        Ok(Some(s)) => s,
        Ok(None) => return true,
        Err(err) => {
            warn!(
                error = %err,
                "Failed to read guild settings while clearing 🍅 Splatted role; will retry"
            );
            return false;
        }
    };
    let Some(raw) = settings.tomato_splatted_role_id.and_then(from_db_id) else {
        return true;
    };
    remove_role_if_safe(
        http,
        cache,
        state,
        guild_id,
        RoleId::new(raw.get()),
        user_id,
        check_cached_member_has_role,
        "Tomato splat wiped clean or expired.",
    )
    .await
}

/// Remove the member's `🍅 Splatted` role after an interactive wipe or opt-out.
/// If removal hits a transient Discord or cache error, queues an already-expired sentinel in
/// PostgreSQL so the 60-second background sweeper retries until the role is cleanly removed.
pub(crate) async fn clear_splatted_role_or_queue_retry(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    user_id: UserId,
) {
    if !clear_splatted_role(http, cache, state, guild_id, user_id, false).await
        && let Err(err) =
            db::tomato::mark_splatted_retry_pending(&state.pool, guild_id.get(), user_id.get())
                .await
    {
        warn!(
            guild_id = guild_id.get(),
            user_id = user_id.get(),
            error = %err,
            "Failed to queue splatted role removal retry"
        );
    }
}

/// Best-effort background cleanup when an admin disables or changes the configured `🍅 Splatted`
/// role in the dashboard, removing the previous cosmetic role from any currently tracked wearers.
pub fn spawn_old_splatted_role_cleanup(state: AppState, guild_id: GuildId, old_role_id: RoleId) {
    tokio::spawn(async move {
        let Some(handle) = state.discord_handle().await else {
            return;
        };
        let gid = guild_id.get();
        let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let mut user_ids = std::collections::HashSet::new();
        if let Ok(active) = db::tomato::list_active_splatted_users(&state.pool, gid, &now_iso).await
        {
            user_ids.extend(active.into_iter().map(|(uid, _)| uid));
        }
        if let Ok(expired) =
            db::tomato::list_expired_splatted_users(&state.pool, gid, &now_iso).await
        {
            user_ids.extend(expired);
        }
        for uid in user_ids {
            if state.shutdown.is_cancelled() {
                break;
            }
            let _ = remove_role_if_safe(
                &handle.http,
                &handle.cache,
                &state,
                guild_id,
                old_role_id,
                UserId::new(uid),
                true,
                "Previous Tomato Splatted role changed or disabled in dashboard.",
            )
            .await;
        }
    });
}

/// Background sweeper that removes expired `🍅 Splatted` roles every 60 seconds (survives restarts).
pub fn spawn_splatted_cleanup_task(state: AppState) {
    tokio::spawn(async move {
        let start = tokio::time::Instant::now() + Duration::from_secs(15);
        let mut interval = tokio::time::interval_at(start, Duration::from_secs(60));
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping Tomato Game splatted role sweeper");
                    break;
                }
                _ = interval.tick() => {
                    ensure_configured_splatted_role_priority_once(&state).await;
                    sweep_expired_splatted_once(&state).await;
                }
            }
        }
    });
}

async fn ensure_configured_splatted_role_priority_once(state: &AppState) {
    let Some(handle) = state.discord_handle().await else {
        return;
    };
    for guild_id_raw in state.active_guild_ids().await {
        if state.shutdown.is_cancelled() {
            break;
        }
        let gcfg = state.guild_config(guild_id_raw).await;
        if !gcfg.tomato_splatted_role_enabled || gcfg.tomato_splatted_role_disabled {
            continue;
        }
        let Ok(Some(settings)) = db::settings::get_guild_settings(&state.pool, guild_id_raw).await
        else {
            continue;
        };
        if settings.is_field_cleared("tomato_splatted_role_id") {
            continue;
        }
        let Some(raw) = settings.tomato_splatted_role_id.and_then(from_db_id) else {
            continue;
        };
        if state
            .splatted_role_priority_checked
            .contains(&(guild_id_raw, raw.get()))
        {
            continue;
        }
        ensure_saved_default_splatted_role_priority(
            &handle.http,
            &handle.cache,
            state,
            GuildId::new(guild_id_raw),
            RoleId::new(raw.get()),
        )
        .await;
    }
}

async fn sweep_expired_splatted_once(state: &AppState) {
    let Some(handle) = state.discord_handle().await else {
        return;
    };
    for guild_id_raw in state.active_guild_ids().await {
        if state.shutdown.is_cancelled() {
            break;
        }
        let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let expired = match db::tomato::list_expired_splatted_users(
            &state.pool,
            guild_id_raw,
            &now_iso,
        )
        .await
        {
            Ok(list) if !list.is_empty() => list,
            Ok(_) => continue,
            Err(err) => {
                warn!(
                    guild_id = guild_id_raw,
                    error = %err,
                    "Failed to query expired splatted members"
                );
                continue;
            }
        };
        let guild_id = GuildId::new(guild_id_raw);
        for uid in expired {
            if state.shutdown.is_cancelled() {
                break;
            }
            let check_now = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
            match db::tomato::has_expired_splat(&state.pool, guild_id_raw, uid, &check_now).await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(err) => {
                    warn!(
                        guild_id = guild_id_raw,
                        user_id = uid,
                        error = %err,
                        "Failed to re-check splat expiry before sweep"
                    );
                    continue;
                }
            }
            if clear_splatted_role(
                &handle.http,
                &handle.cache,
                state,
                guild_id,
                UserId::new(uid),
                true,
            )
            .await
            {
                let clear_now = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
                let _ = db::tomato::clear_expired_user_splatted(
                    &state.pool,
                    guild_id_raw,
                    uid,
                    &clear_now,
                )
                .await;
            }
        }
    }
}

/// See who is currently 🍅 SPLATTED and ready to be wiped clean with `/basil`!
#[poise::command(slash_command, guild_only)]
pub async fn splatted(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let now = Utc::now();
    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let rows = db::tomato::list_active_splatted_users(&ctx.data().pool, gid, &now_iso).await?;

    let member_names = ctx
        .guild_id()
        .and_then(|gid| {
            ctx.cache().guild(gid).map(|g| {
                g.members
                    .iter()
                    .map(|m| (m.user.id.get(), m.display_name().to_string()))
                    .collect::<std::collections::HashMap<u64, String>>()
            })
        })
        .unwrap_or_default();

    let (accent, body) = if rows.is_empty() {
        (
            Color::from_rgb(34, 197, 94),
            "✨ Everyone in the server is squeaky clean right now! Toss a `/tomato` to kick off a food fight.".to_string(),
        )
    } else {
        let lines = rows
            .iter()
            .filter_map(|(uid, ts)| {
                let until = DateTime::parse_from_rfc3339(ts).ok()?.timestamp();
                let label = member_names
                    .get(uid)
                    .map(|n| format!("**{n}** (<@{uid}>)"))
                    .unwrap_or_else(|| format!("<@{uid}>"));
                Some(format!("🍅 {label} · fades <t:{until}:R>"))
            })
            .collect::<Vec<_>>()
            .join("\n");
        (Color::RED, safe_v2_text(&lines, 3_200))
    };

    let count = rows.len();
    let heading = if count == 0 {
        "## 🍅 Currently Splatted".to_string()
    } else {
        let member_word = if count == 1 { "member" } else { "members" };
        format!("## 🍅 Currently Splatted ({count} {member_word})")
    };

    send_ephemeral_with_share(ctx, "Share List", |share_btn, shared_by| {
        let mut children = vec![
            text(heading.clone()),
            divider(),
            text(body.clone()),
            text("-# Use `/basil @member` to wipe someone clean for a +5 coin cleanup hero bonus!"),
        ];
        if let Some(footer) = shared_by {
            children.push(text(footer.to_string()));
        }
        if let Some(btn) = share_btn {
            children.push(divider());
            children.push(button_row(vec![btn]));
        }
        vec![container(accent, children)]
    })
    .await?;
    Ok(())
}

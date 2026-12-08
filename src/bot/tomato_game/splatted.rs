use std::sync::{Arc, LazyLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use dashmap::DashMap;
use poise::serenity_prelude as serenity;
use serenity::{Color, EditRole, Guild, GuildId, Permissions, Role, RoleId, UserId};
use tokio::sync::Mutex;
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

/// Match an existing cosmetic Splatted role using normalized, emoji-stripped wording
/// (e.g. `"🍅 Splatted"`, `"Splatted"`, `"🍅Splatted"`, `"splatted"`) so servers that already
/// have a Splatted role reuse it cleanly instead of getting a duplicate.
pub fn is_splatted_role_name_match(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.eq_ignore_ascii_case(DEFAULT_SPLATTED_ROLE_NAME) {
        return true;
    }
    let words: Vec<String> = trimmed
        .split(|c: char| !c.is_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .map(|tok| tok.to_ascii_lowercase())
        .collect();
    matches!(words.as_slice(), [w] if w == "splatted")
}

/// Pure opt-in guard deciding whether the bot is allowed to auto-create (and position) a
/// `🍅 Splatted` role for a guild: requires BOTH `tomato_enabled` AND `tomato_splatted_role_enabled`
/// (not disabled/cleared) AND auto mode (`saved_role_id.is_none()`).
pub fn can_auto_create_splatted_role(
    gcfg: &ResolvedGuildConfig,
    saved_role_id: Option<u64>,
    field_cleared: bool,
) -> bool {
    gcfg.tomato_enabled
        && gcfg.tomato_splatted_role_enabled
        && !gcfg.tomato_splatted_role_disabled
        && saved_role_id.is_none()
        && !field_cleared
}

/// Check whether `role_id` is `@everyone` or one of this guild's configured staff / onboarding
/// system roles that must never be used as a temporary cosmetic `🍅 Splatted` badge.
pub fn is_reserved_splatted_role(guild_id: u64, role_id: u64, gcfg: &ResolvedGuildConfig) -> bool {
    role_id == guild_id || gcfg.is_system_role(role_id)
}

type SplattedUserLockMap = DashMap<(u64, u64), Arc<Mutex<()>>>;

/// Module-private per-`(guild_id, user_id)` async lock serializing `apply_splatted_status`,
/// `clear_splatted_role_or_queue_retry`, and `sweep_expired_splatted_once` so the background
/// sweeper can never strip a freshly applied `🍅 Splatted` role via a TOCTOU race.
static SPLATTED_USER_LOCKS: LazyLock<SplattedUserLockMap> = LazyLock::new(DashMap::new);

pub(crate) fn splatted_user_lock(guild_id: u64, user_id: u64) -> Arc<Mutex<()>> {
    if SPLATTED_USER_LOCKS.len() > 2_000 {
        SPLATTED_USER_LOCKS.retain(|_, lock| Arc::strong_count(lock) > 1);
    }
    SPLATTED_USER_LOCKS
        .entry((guild_id, user_id))
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

async fn has_active_unexpired_splat(pool: &sqlx::PgPool, guild_id: u64, user_id: u64) -> bool {
    let now = Utc::now();
    db::tomato::get_user_splatted_until(pool, guild_id, user_id)
        .await
        .ok()
        .flatten()
        .and_then(|raw| DateTime::parse_from_rfc3339(&raw).ok())
        .is_some_and(|dt| dt.with_timezone(&Utc) > now)
}

async fn guild_supporter_role_id(state: &AppState, guild_id: GuildId) -> Option<u64> {
    let gcfg = state.guild_config(guild_id.get()).await;
    let env_fallback = if gcfg.is_primary {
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
    if !is_splatted_role_name_match(&role.name) {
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
        if is_splatted_role_name_match(&role.name) {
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
    if !gcfg.tomato_enabled
        || !gcfg.tomato_splatted_role_enabled
        || gcfg.tomato_splatted_role_disabled
    {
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
                // Respect explicit saved role IDs without calling `edit_role_positions`.
                SavedRoleState::Valid(valid_id) => {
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
                    // Fall through under lock ONLY if auto-mode is enabled (tomato_splatted_role_enabled == true).
                    if !s.tomato_splatted_role_enabled {
                        return None;
                    }
                }
            }
        }
    }

    // Serialize one-time auto-find / auto-creation so simultaneous splats never create duplicate roles.
    let lock = state.splatted_role_lock_for(gid);
    let _guard = lock.lock().await;

    // Re-check DB under lock in case another task just created/saved or disabled it.
    let fresh_gcfg = state.guild_config(gid).await;
    if !fresh_gcfg.tomato_enabled
        || !fresh_gcfg.tomato_splatted_role_enabled
        || fresh_gcfg.tomato_splatted_role_disabled
    {
        return None;
    }
    let fresh_settings = match db::settings::get_guild_settings(&state.pool, gid).await {
        Ok(s) => s,
        Err(err) => {
            warn!(guild_id = gid, error = %err, "Failed to re-read guild settings under splatted_role_lock");
            return None;
        }
    };
    let mut field_cleared = false;
    let mut saved_role_still_exists = None;
    if let Some(s) = fresh_settings {
        field_cleared = s.is_field_cleared("tomato_splatted_role_id");
        if field_cleared || (!s.tomato_splatted_role_enabled && s.tomato_splatted_role_id.is_none())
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
            match inspect_saved_splatted_role(cache, guild_id, rid, &fresh_gcfg) {
                SavedRoleState::Valid(valid_id) => {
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
                    if !s.tomato_splatted_role_enabled {
                        return None;
                    }
                    info!(
                        guild_id = gid,
                        old_role_id = rid.get(),
                        "Previously saved 🍅 Splatted role was deleted in Discord; recovering"
                    );
                    saved_role_still_exists = None;
                }
            }
        }
    }

    if !can_auto_create_splatted_role(&fresh_gcfg, saved_role_still_exists, field_cleared) {
        return None;
    }

    // Check if a `Splatted` / `🍅 Splatted` role already exists in the guild cache and reuse it
    // without moving its existing hierarchy position.
    match inspect_default_named_splatted_role(cache, guild_id, &fresh_gcfg) {
        DefaultRoleScan::FoundSafe(rid) => {
            if supporter_rid == Some(rid.get()) {
                warn!(
                    guild_id = gid,
                    role_id = rid.get(),
                    "Existing Splatted role matches Supporter role; skipping"
                );
                return None;
            }
            let _ =
                db::settings::set_tomato_splatted_role_id(&state.pool, gid, Some(rid.get()), false)
                    .await;
            state.invalidate_guild_config(gid);
            return Some(rid);
        }
        DefaultRoleScan::FoundUnsafe { role_id, reason } => {
            warn!(
                guild_id = gid,
                role_id = role_id.get(),
                reason,
                "Found existing Splatted role but it is not safe/assignable; skipping auto-create to avoid duplicates"
            );
            return None;
        }
        DefaultRoleScan::CacheNotReady => {
            warn!(
                guild_id = gid,
                "Guild or bot member not cached yet; deferring Splatted role lookup/creation"
            );
            return None;
        }
        DefaultRoleScan::NotFound => {}
    }

    // Only auto-create & position when explicitly opted into auto mode (`tomato_splatted_role_enabled == true`).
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
    let lock = splatted_user_lock(gid, user_id.get());
    let _guard = lock.lock().await;
    if state
        .is_privacy_restricted(gid, user_id.get(), "game_participation")
        .await
    {
        return Ok(None);
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RemoveCheck {
    Proceed,
    Done,
    RetryLater(&'static str),
}

/// Decide whether `remove_role_if_safe` should proceed with Discord role removal, mark the
/// record done, or defer/retry later.
///
/// Crucially, recoverable misconfigurations (elevated/dangerous permissions temporarily added to
/// the splatted role, or the role temporarily dragged at/above the bot's highest role) return
/// `RetryLater` rather than `Done`, so `tomato_splatted_states` is retained and the background
/// expiry sweeper automatically cleans up stuck wearers once staff fixes the role.
#[allow(clippy::too_many_arguments)]
fn classify_splatted_role_removal_check(
    guild_id: u64,
    role_id: u64,
    managed: bool,
    permissions: Permissions,
    role_position: i16,
    bot_top_rank: Option<(i16, std::cmp::Reverse<u64>)>,
    gcfg: &ResolvedGuildConfig,
    supporter_role_id: Option<u64>,
    check_cached_member_has_role: bool,
    cached_member_has_role: Option<bool>,
) -> RemoveCheck {
    if check_cached_member_has_role && cached_member_has_role == Some(false) {
        return RemoveCheck::Done;
    }
    if supporter_role_id == Some(role_id)
        || role_id == guild_id
        || managed
        || is_reserved_splatted_role(guild_id, role_id, gcfg)
    {
        return RemoveCheck::Done;
    }
    if permissions.intersects(dangerous_splatted_permissions()) {
        return RemoveCheck::RetryLater(
            "role currently carries elevated permissions; keeping expiry state for retry",
        );
    }
    let target_rank = (role_position, std::cmp::Reverse(role_id));
    if bot_top_rank.is_none_or(|bot_top| bot_top <= target_rank) {
        return RemoveCheck::RetryLater(
            "role sits at or above the bot's highest role; keeping expiry state for retry",
        );
    }
    RemoveCheck::Proceed
}

/// Only `Unknown Member` (10007) and `Unknown Role` (10011) are permanent Discord REST errors
/// for `remove_member_role`. Recoverable `403 Missing Permissions` / hierarchy errors (`50013`),
/// `429`, `5xx`, and network errors MUST remain retryable so the sweeper clears stuck roles once
/// staff restores bot permissions or hierarchy.
fn is_permanent_splatted_remove_http_error(discord_error_code: Option<i64>) -> bool {
    matches!(discord_error_code, Some(10007 | 10011))
}

fn is_permanent_splatted_remove_error(err: &serenity::Error) -> bool {
    match err {
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(resp)) => {
            is_permanent_splatted_remove_http_error(Some(resp.error.code.0 as i64))
        }
        _ => false,
    }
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
    let supporter_role_id = guild_supporter_role_id(state, guild_id).await;
    if supporter_role_id == Some(role_id.get()) {
        return true;
    }
    let gcfg = state.guild_config(guild_id.get()).await;
    let bot_id = cache.current_user().id;
    let check = match cache.guild(guild_id) {
        None => RemoveCheck::RetryLater("guild not yet cached"),
        Some(g) => {
            if !g.members.contains_key(&bot_id) {
                RemoveCheck::RetryLater("bot member not yet cached")
            } else {
                match g.roles.get(&role_id) {
                    None => RemoveCheck::Done,
                    Some(role) => {
                        let bot_top_rank = g.members.get(&bot_id).and_then(|bm| {
                            bm.roles
                                .iter()
                                .filter_map(|r| {
                                    g.roles
                                        .get(r)
                                        .map(|rl| (rl.position, std::cmp::Reverse(rl.id.get())))
                                })
                                .max()
                        });
                        let cached_member_has_role =
                            g.members.get(&user_id).map(|m| m.roles.contains(&role_id));
                        classify_splatted_role_removal_check(
                            guild_id.get(),
                            role.id.get(),
                            role.managed(),
                            role.permissions,
                            role.position,
                            bot_top_rank,
                            &gcfg,
                            supporter_role_id,
                            check_cached_member_has_role,
                            cached_member_has_role,
                        )
                    }
                }
            }
        }
    };
    match check {
        RemoveCheck::Done => return true,
        RemoveCheck::RetryLater(reason) => {
            warn!(
                guild_id = guild_id.get(),
                user_id = user_id.get(),
                role_id = role_id.get(),
                reason,
                "Deferring 🍅 Splatted role removal for later retry"
            );
            return false;
        }
        RemoveCheck::Proceed => {}
    }

    match http
        .remove_member_role(guild_id, user_id, role_id, Some(audit_reason))
        .await
    {
        Ok(()) => true,
        Err(ref err) if is_permanent_splatted_remove_error(err) => {
            warn!(
                guild_id = guild_id.get(),
                user_id = user_id.get(),
                role_id = role_id.get(),
                error = %err,
                "Permanent Discord error (Unknown Member/Role) removing 🍅 Splatted role; clearing DB record"
            );
            true
        }
        Err(err) => {
            warn!(
                guild_id = guild_id.get(),
                user_id = user_id.get(),
                role_id = role_id.get(),
                error = %err,
                "Recoverable or transient error removing 🍅 Splatted role; keeping DB record to retry"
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
/// Serialized per `(guild_id, user_id)` and re-verifies DB state before stripping so a concurrent
/// fresh re-splat is never stripped. If removal hits a transient Discord or cache error, queues
/// an already-expired sentinel in PostgreSQL so the 60-second background sweeper retries.
pub(crate) async fn clear_splatted_role_or_queue_retry(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    user_id: UserId,
) {
    let lock = splatted_user_lock(guild_id.get(), user_id.get());
    let _guard = lock.lock().await;
    if has_active_unexpired_splat(&state.pool, guild_id.get(), user_id.get()).await {
        return;
    }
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

/// Resolve all guild IDs sharing `guild_id`'s `tomato_scope_key` (always including `guild_id`).
pub async fn resolve_tomato_network_guild_ids(state: &AppState, guild_id: u64) -> Vec<u64> {
    let gcfg = state.guild_config(guild_id).await;
    let mut guilds = vec![guild_id];
    if gcfg.share_tomato_economy
        && let Some(network_id) = gcfg.network_id
    {
        match db::networks::list_network_guild_ids(&state.pool, network_id).await {
            Ok(net_guilds) => {
                for peer_gid in net_guilds {
                    if peer_gid == guild_id {
                        continue;
                    }
                    let peer_cfg = state.guild_config(peer_gid).await;
                    if peer_cfg.share_tomato_economy
                        && peer_cfg.tomato_scope_key == gcfg.tomato_scope_key
                    {
                        guilds.push(peer_gid);
                    }
                }
            }
            Err(err) => {
                warn!(
                    guild_id,
                    network_id,
                    error = %err,
                    "Failed to list peer network guilds for Tomato splatted cleanup"
                );
            }
        }
    }
    guilds
}

/// Clear `tomato_splatted_states` rows across all provided guild IDs for `user_id`.
pub async fn clear_user_splatted_across_guilds(
    pool: &sqlx::PgPool,
    guild_ids: &[u64],
    user_id: u64,
) -> usize {
    let mut cleared = 0usize;
    for &gid in guild_ids {
        match db::tomato::clear_user_splatted(pool, gid, user_id).await {
            Ok(true) => cleared += 1,
            Ok(false) => {}
            Err(err) => {
                warn!(
                    guild_id = gid,
                    user_id,
                    error = %err,
                    "Failed to clear tomato_splatted_states row during multi-guild opt-out"
                );
            }
        }
    }
    cleared
}

/// Clear `tomato_splatted_states` and remove the Discord `🍅 Splatted` role across ALL
/// participating guilds sharing `invoking_guild_id`'s Tomato Game network scope.
pub async fn clear_splatted_across_tomato_network(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    invoking_guild_id: u64,
    user_id: UserId,
) {
    let guild_ids = resolve_tomato_network_guild_ids(state, invoking_guild_id).await;
    let _ = clear_user_splatted_across_guilds(&state.pool, &guild_ids, user_id.get()).await;
    for peer_gid in guild_ids {
        clear_splatted_role_or_queue_retry(http, cache, state, GuildId::new(peer_gid), user_id)
            .await;
    }
}

/// Remove the Discord `🍅 Splatted` role across all `guild_ids` where an erased member held
/// a splatted state before GDPR Art. 17 erasure deleted `tomato_splatted_states` (`CHAOS-05`).
///
/// Unlike `clear_splatted_across_tomato_network`, this helper NEVER writes a retry sentinel back
/// into `tomato_splatted_states` so erased user PII is never resurrected in PostgreSQL.
pub async fn clear_splatted_for_erased_guilds(state: &AppState, guild_ids: &[u64], user_id: u64) {
    if guild_ids.is_empty() {
        return;
    }
    let Some(handle) = state.discord_handle().await else {
        warn!(
            user_id,
            guilds = ?guild_ids,
            "Discord offline during GDPR erasure; skipping live 🍅 Splatted role removal without recreating DB state"
        );
        return;
    };
    let target = UserId::new(user_id);
    let mut seen = std::collections::HashSet::with_capacity(guild_ids.len());
    for &gid in guild_ids {
        if !seen.insert(gid) {
            continue;
        }
        let lock = splatted_user_lock(gid, user_id);
        let _guard = lock.lock().await;
        let _ = clear_splatted_role(
            &handle.http,
            &handle.cache,
            state,
            GuildId::new(gid),
            target,
            false,
        )
        .await;
    }
}

/// Best-effort background cleanup when an admin disables or changes the configured `🍅 Splatted`
/// role in the dashboard, removing the previous cosmetic role from any currently tracked wearers.
pub fn spawn_old_splatted_role_cleanup(state: AppState, guild_id: GuildId, old_role_id: RoleId) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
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
        if let Some(guild) = handle.cache.guild(guild_id) {
            for member in guild.members.iter() {
                if member.roles.contains(&old_role_id) {
                    user_ids.insert(member.user.id.get());
                }
            }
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

/// Background sweeper that removes expired `🍅 Splatted` roles every 60 seconds (survives restarts)
/// and reconciles stale `'active'` Tomato Duel escrows on startup and periodic sweeps (`PERF-12`,
/// `CHAOS-08 / GAME-09`).
pub fn spawn_splatted_cleanup_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        // Startup crash-recovery: refund any active duel escrows left by an unclean restart.
        match db::tomato::refund_stale_duel_escrows(&state.pool, Utc::now(), 0).await {
            Ok(refunded) if refunded > 0 => {
                info!(
                    refunded,
                    "Refunded stale active Tomato duel escrows on startup"
                );
            }
            Ok(_) => {}
            Err(err) => {
                warn!(
                    error = %err,
                    "Failed to reconcile stale active Tomato duel escrows on startup"
                );
            }
        }

        let start = tokio::time::Instant::now() + Duration::from_secs(15);
        let mut interval = tokio::time::interval_at(start, Duration::from_secs(60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping Tomato Game splatted role sweeper");
                    break;
                }
                _ = interval.tick() => {
                    sweep_expired_splatted_once(&state).await;
                    match db::tomato::refund_stale_duel_escrows(&state.pool, Utc::now(), 120).await
                    {
                        Ok(refunded) if refunded > 0 => {
                            info!(
                                refunded,
                                "Refunded stale active Tomato duel escrows during sweeper tick"
                            );
                        }
                        Ok(_) => {}
                        Err(err) => {
                            warn!(
                                error = %err,
                                "Failed to reconcile stale active Tomato duel escrows"
                            );
                        }
                    }
                }
            }
        }
    });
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
            let lock = splatted_user_lock(guild_id_raw, uid);
            let _guard = lock.lock().await;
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

/// Filter out members who have an active GDPR `game_participation` restriction (fail-closed)
/// so `/splatted` and its Share List card never expose restricted members publicly.
pub async fn filter_public_splatted_rows(
    pool: &sqlx::PgPool,
    privacy_scope_key: &str,
    rows: Vec<(u64, String)>,
) -> Vec<(u64, String)> {
    let mut visible = Vec::with_capacity(rows.len());
    for (uid, ts) in rows {
        if !db::privacy::is_restricted_fail_closed(
            pool,
            privacy_scope_key,
            uid,
            "game_participation",
        )
        .await
        {
            visible.push((uid, ts));
        }
    }
    visible
}

/// See who is currently 🍅 SPLATTED and ready to be wiped clean with `/basil`!
#[poise::command(slash_command, guild_only)]
pub async fn splatted(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let state = ctx.data();
    let gcfg = state.guild_config(gid).await;
    let now = Utc::now();
    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let raw_rows = db::tomato::list_active_splatted_users(&state.pool, gid, &now_iso).await?;
    let rows = filter_public_splatted_rows(&state.pool, &gcfg.privacy_scope_key, raw_rows).await;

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Reverse;
    use std::collections::HashSet;

    fn sample_gcfg(guild_id: u64) -> ResolvedGuildConfig {
        ResolvedGuildConfig {
            guild_id,
            guild_name: Some("Test Guild".into()),
            icon_hash: None,
            is_active: true,
            is_primary: true,
            setup_completed_at: None,
            network_id: None,
            network_slug: None,
            network_name: None,
            tomato_scope_key: format!("guild:{guild_id}"),
            privacy_scope_key: format!("guild:{guild_id}"),
            share_tomato_economy: false,
            share_privacy_preferences: false,
            share_givebutter_supporters: false,
            bot_nickname: None,
            approval_enabled: false,
            approval_waiting_room_channel_id: None,
            approval_unapproved_role_id: Some(2001),
            approval_member_role_id: Some(2002),
            pronoun_regex: String::new(),
            pronoun_format_hint: None,
            welcome_wagon_enabled: false,
            welcome_wagon_role_id: Some(2003),
            welcome_new_in_town_role_id: None,
            welcome_wagon_report_channel_id: None,
            welcome_celebration_channel_id: None,
            welcome_graduation_threshold: 5,
            flag_moderator_role_ids: HashSet::from([2004]),
            flag_notify_user_ids: Vec::new(),
            mod_log_channel_id: None,
            flag_alert_channel_id: None,
            level_up_channel_id: None,
            level_up_announcements: false,
            level_up_overflow_only: false,
            sam_excluded_channel_ids: HashSet::new(),
            sam_excluded_category_ids: HashSet::new(),
            sam_report_channel_id: None,
            sam_digest_cadence: "weekly".into(),
            xp_excluded_channel_ids: HashSet::new(),
            xp_excluded_category_ids: HashSet::new(),
            tomato_splatted_role_id: Some(5001),
            tomato_splatted_role_enabled: true,
            tomato_splatted_role_disabled: false,
            tomato_chat_drops_enabled: true,
            busy_mode: "off".into(),
            busy_exempt_channel_ids: HashSet::new(),
            busy_exempt_category_ids: HashSet::new(),
            ..Default::default()
        }
    }

    #[test]
    fn splatted_removal_retries_on_hierarchy_inversion_and_elevated_perms() {
        let gcfg = sample_gcfg(1000);
        // Role dragged above bot -> RetryLater (must NOT delete DB expiry state)
        let hierarchy_check = classify_splatted_role_removal_check(
            1000,
            5001,
            false,
            Permissions::empty(),
            12,
            Some((10, Reverse(900))),
            &gcfg,
            None,
            true,
            Some(true),
        );
        assert!(matches!(hierarchy_check, RemoveCheck::RetryLater(_)));

        // Bot top rank unavailable -> RetryLater
        let no_bot_rank = classify_splatted_role_removal_check(
            1000,
            5001,
            false,
            Permissions::empty(),
            5,
            None,
            &gcfg,
            None,
            true,
            Some(true),
        );
        assert!(matches!(no_bot_rank, RemoveCheck::RetryLater(_)));

        // Dangerous perm temporarily added to cosmetic role -> RetryLater
        let elevated_perm = classify_splatted_role_removal_check(
            1000,
            5001,
            false,
            Permissions::MANAGE_NICKNAMES,
            5,
            Some((10, Reverse(900))),
            &gcfg,
            None,
            true,
            Some(true),
        );
        assert!(matches!(elevated_perm, RemoveCheck::RetryLater(_)));

        // Once fixed -> Proceed
        let fixed = classify_splatted_role_removal_check(
            1000,
            5001,
            false,
            Permissions::empty(),
            5,
            Some((10, Reverse(900))),
            &gcfg,
            None,
            true,
            Some(true),
        );
        assert_eq!(fixed, RemoveCheck::Proceed);
    }

    #[test]
    fn splatted_removal_done_for_already_removed_or_reserved_roles() {
        let gcfg = sample_gcfg(1000);
        // Cached member confirmed not wearing role -> Done
        let already_clean = classify_splatted_role_removal_check(
            1000,
            5001,
            false,
            Permissions::MANAGE_NICKNAMES,
            12,
            Some((10, Reverse(900))),
            &gcfg,
            None,
            true,
            Some(false),
        );
        assert_eq!(already_clean, RemoveCheck::Done);

        // Supporter / system / managed roles -> Done (never touch)
        assert_eq!(
            classify_splatted_role_removal_check(
                1000,
                6001,
                false,
                Permissions::empty(),
                5,
                Some((10, Reverse(900))),
                &gcfg,
                Some(6001),
                false,
                Some(true),
            ),
            RemoveCheck::Done
        );
        assert_eq!(
            classify_splatted_role_removal_check(
                1000,
                2004,
                false,
                Permissions::empty(),
                5,
                Some((10, Reverse(900))),
                &gcfg,
                None,
                false,
                Some(true),
            ),
            RemoveCheck::Done
        );
        assert_eq!(
            classify_splatted_role_removal_check(
                1000,
                5001,
                true,
                Permissions::empty(),
                5,
                Some((10, Reverse(900))),
                &gcfg,
                None,
                false,
                Some(true),
            ),
            RemoveCheck::Done
        );
    }

    #[test]
    fn splatted_http_error_only_treats_unknown_member_and_unknown_role_as_permanent() {
        assert!(is_permanent_splatted_remove_http_error(Some(10007))); // Unknown Member
        assert!(is_permanent_splatted_remove_http_error(Some(10011))); // Unknown Role
        assert!(!is_permanent_splatted_remove_http_error(Some(50013))); // Missing Permissions (403)
        assert!(!is_permanent_splatted_remove_http_error(Some(50001))); // Missing Access (403)
        assert!(!is_permanent_splatted_remove_http_error(Some(10004))); // Unknown Guild
        assert!(!is_permanent_splatted_remove_http_error(None));
    }

    #[test]
    fn splatted_existing_role_matching_and_opt_in_auto_create_guard() {
        assert!(is_splatted_role_name_match("🍅 Splatted"));
        assert!(is_splatted_role_name_match("Splatted"));
        assert!(is_splatted_role_name_match("🍅Splatted"));
        assert!(is_splatted_role_name_match("splatted!"));
        assert!(!is_splatted_role_name_match("Splatted Admin"));
        assert!(!is_splatted_role_name_match("Not Splatted"));

        // Auto-create is blocked when tomato_enabled is false, splatted disabled, explicit ID set, or cleared.
        let disabled_tomato = ResolvedGuildConfig {
            tomato_enabled: false,
            tomato_splatted_role_enabled: true,
            tomato_splatted_role_disabled: false,
            ..Default::default()
        };
        assert!(!can_auto_create_splatted_role(
            &disabled_tomato,
            None,
            false
        ));

        let enabled_auto = ResolvedGuildConfig {
            tomato_enabled: true,
            tomato_splatted_role_enabled: true,
            tomato_splatted_role_disabled: false,
            ..Default::default()
        };
        assert!(can_auto_create_splatted_role(&enabled_auto, None, false));
        assert!(!can_auto_create_splatted_role(
            &enabled_auto,
            Some(5001),
            false
        ));
        assert!(!can_auto_create_splatted_role(&enabled_auto, None, true));

        let disabled_splatted = ResolvedGuildConfig {
            tomato_enabled: true,
            tomato_splatted_role_enabled: false,
            tomato_splatted_role_disabled: true,
            ..Default::default()
        };
        assert!(!can_auto_create_splatted_role(
            &disabled_splatted,
            None,
            false
        ));
    }
}

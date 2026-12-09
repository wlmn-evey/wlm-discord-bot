use poise::serenity_prelude as serenity;
use serenity::{
    Color, CreateAllowedMentions, Guild, GuildId, GuildMemberFlags, Member, Permissions, Role,
    RoleId, UserId,
};
use tracing::{info, warn};

use crate::bot::ui::{container, divider, text, v2_channel_message};
use crate::db;
use crate::db::donations::DonationSettingsRow;
use crate::db::guilds::ResolvedGuildConfig;
use crate::serde_snowflake::from_db_id;
use crate::state::{AppState, DiscordHandle};

/// Returns `true` when the server's Pronoun Approval / Waiting Room workflow is active
/// (`gcfg.approval_ready()`) and the member has not yet completed approval — either because
/// they still hold `approval_unapproved_role_id` or because they do not yet hold
/// `approval_member_role_id` (and are not grandfathered under `audit_only` or an explicit
/// `new_joins_only` cutoff).
///
/// Verified donors in this state must have their Supporter role deferred until approval so
/// `@Supporter` channel `Allow` overwrites can never bypass `#waiting-room` isolation.
///
/// Legacy wrapper passing `member_joined_at = None` (fails closed under `new_joins_only`).
pub fn is_supporter_grant_deferred_by_waiting_room(
    gcfg: &ResolvedGuildConfig,
    member_roles: &[RoleId],
) -> bool {
    is_supporter_grant_deferred_by_waiting_room_with_join(gcfg, member_roles, None)
}

/// Join-timestamp-aware Waiting Room deferral check for `@Supporter` grants.
/// Always defers members holding `approval_unapproved_role_id`, and defers members missing
/// `approval_member_role_id` unless they are exempt via
/// [`crate::bot::approval::is_member_grandfathered_for_access`].
pub fn is_supporter_grant_deferred_by_waiting_room_with_join(
    gcfg: &ResolvedGuildConfig,
    member_roles: &[RoleId],
    member_joined_at: Option<chrono::DateTime<chrono::Utc>>,
) -> bool {
    if !gcfg.approval_ready() {
        return false;
    }
    let has_unapproved = gcfg
        .approval_unapproved_role_id
        .is_some_and(|id| member_roles.contains(&RoleId::new(id)));
    if has_unapproved {
        return true;
    }
    let has_member = gcfg
        .approval_member_role_id
        .is_some_and(|id| member_roles.contains(&RoleId::new(id)));
    if has_member {
        return false;
    }
    !crate::bot::approval::is_member_grandfathered_for_access(
        member_joined_at,
        has_unapproved,
        gcfg,
    )
}

/// Check whether `role_id` is `@everyone`, a configured staff/onboarding role, or the
/// configured Tomato Splatted cosmetic role — none of which may be assigned as the Supporter role.
pub fn is_reserved_supporter_role(
    guild_id: u64,
    role_id: u64,
    gcfg: &ResolvedGuildConfig,
    splatted_role_id: Option<u64>,
) -> bool {
    role_id == guild_id
        || gcfg.is_system_role(role_id)
        || splatted_role_id == Some(role_id)
        || gcfg.tomato_splatted_role_id == Some(role_id)
}

fn dangerous_supporter_permissions() -> Permissions {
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

/// Pure Supporter-role safety validator shared by live Discord checks and unit tests.
#[allow(clippy::too_many_arguments)]
pub fn validate_supporter_role_attrs(
    guild_id: u64,
    role_id: u64,
    managed: bool,
    permissions: Permissions,
    role_position: i16,
    bot_top_rank: Option<(i16, std::cmp::Reverse<u64>)>,
    gcfg: &ResolvedGuildConfig,
    splatted_role_id: Option<u64>,
) -> Result<(), &'static str> {
    if role_id == guild_id || managed {
        return Err(
            "Pick a regular server role for Supporter (not @everyone or an integration role).",
        );
    }
    if is_reserved_supporter_role(guild_id, role_id, gcfg, splatted_role_id) {
        return Err(
            "That role is reserved for staff, onboarding, or Tomato Splatted. Pick a dedicated cosmetic Supporter role.",
        );
    }
    if permissions.intersects(dangerous_supporter_permissions()) {
        return Err(
            "For safety, the Supporter role cannot carry moderation, admin, or server management permissions.",
        );
    }
    let Some(bot_top) = bot_top_rank else {
        return Err(
            "The bot's highest role must sit strictly above the Supporter role so it can grant and revoke it.",
        );
    };
    let target_rank = (role_position, std::cmp::Reverse(role_id));
    if bot_top <= target_rank {
        return Err(
            "The bot's highest role must sit strictly above the Supporter role so it can grant and revoke it.",
        );
    }
    Ok(())
}

/// Verify a Discord role is safe to use as the automated Supporter role:
/// non-`@everyone`, unmanaged, non-reserved, zero dangerous permissions, and strictly below the
/// bot's highest role.
pub fn validate_supporter_role(
    guild: &Guild,
    bot_id: UserId,
    role: &Role,
    gcfg: &ResolvedGuildConfig,
    splatted_role_id: Option<u64>,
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
    validate_supporter_role_attrs(
        guild.id.get(),
        role.id.get(),
        role.managed(),
        role.permissions,
        role.position,
        bot_top_rank,
        gcfg,
        splatted_role_id,
    )
}

/// Check whether a cached guild member currently holds `role_id` (`None` if guild/member not cached).
pub fn member_has_role_in_cache(
    handle: &DiscordHandle,
    guild_id: GuildId,
    user_id: UserId,
    role_id: RoleId,
) -> Option<bool> {
    handle.cache.guild(guild_id).and_then(|guild| {
        guild
            .members
            .get(&user_id)
            .map(|m| m.roles.contains(&role_id))
    })
}

/// Check whether the bot can safely assign/remove `role_id` in `guild_id`.
fn supporter_role_manageable_in_cache(
    cache: &serenity::Cache,
    guild_id: GuildId,
    role_id: RoleId,
    gcfg: &ResolvedGuildConfig,
    splatted_role_id: Option<u64>,
) -> Result<(), &'static str> {
    let bot_id = cache.current_user().id;
    let Some(guild) = cache.guild(guild_id) else {
        return Err("Guild is not currently cached.");
    };
    let Some(role) = guild.roles.get(&role_id) else {
        return Err("Configured Supporter role was not found in this Discord server.");
    };
    validate_supporter_role(&guild, bot_id, role, gcfg, splatted_role_id)
}

fn supporter_role_manageable(
    handle: &DiscordHandle,
    guild_id: GuildId,
    role_id: RoleId,
    gcfg: &ResolvedGuildConfig,
    splatted_role_id: Option<u64>,
) -> Result<(), &'static str> {
    supporter_role_manageable_in_cache(&handle.cache, guild_id, role_id, gcfg, splatted_role_id)
}

async fn load_splatted_role_id(state: &AppState, guild_id: u64) -> Option<u64> {
    db::settings::get_guild_settings(&state.pool, guild_id)
        .await
        .ok()
        .flatten()
        .and_then(|s| s.resolve_opt_u64(s.tomato_splatted_role_id, "tomato_splatted_role_id", None))
}

enum SupporterShadowAction {
    Grant { send_dm: bool },
    Revoke { send_dm: bool },
}

async fn record_supporter_shadow_event(
    state: &AppState,
    cache: &serenity::Cache,
    guild_id_obj: GuildId,
    user_id_obj: UserId,
    role_id: u64,
    action: SupporterShadowAction,
    audit_reason: &str,
) {
    let guild_id = guild_id_obj.get();
    let uid = user_id_obj.get();
    let role_name = crate::bot::role_display_name(cache, guild_id_obj, Some(role_id), "Supporter");
    let member_name = cache
        .guild(guild_id_obj)
        .and_then(|g| {
            g.members
                .get(&user_id_obj)
                .map(|m| m.display_name().to_string())
        })
        .unwrap_or_else(|| format!("Member {uid}"));

    let (summary, planned_actions) = match action {
        SupporterShadowAction::Grant { send_dm } => {
            let mut actions = vec![format!("Assign @{role_name} ({audit_reason})")];
            if send_dm {
                actions.push(format!("Send Supporter confirmation DM to {member_name}"));
            }
            (
                format!("Would grant @{role_name} to verified supporter {member_name}"),
                actions,
            )
        }
        SupporterShadowAction::Revoke { send_dm } => {
            let mut actions = vec![format!("Remove @{role_name} ({audit_reason})")];
            if send_dm {
                actions.push(format!(
                    "Send Supporter refund revocation DM to {member_name}"
                ));
            }
            (
                format!("Would revoke @{role_name} from {member_name}"),
                actions,
            )
        }
    };

    let payload = crate::bot::rehearsal::ShadowEventPayload::new(
        guild_id,
        crate::bot::rehearsal::EVENT_SUPPORTER_GRANT,
        crate::bot::rehearsal::SEVERITY_ACTION,
        summary,
    )
    .actor(uid, &member_name)
    .planned_actions(planned_actions)
    .blocked_reason("Rehearsal Mode active: zero Discord role edits or DMs performed.");
    crate::bot::rehearsal::record_shadow_event_with_debounce(
        state,
        &payload,
        std::time::Duration::from_secs(crate::bot::rehearsal::DEFAULT_NOISY_DEBOUNCE_SECS),
    )
    .await;
}

/// Grant the configured Discord Supporter role to `user_id`, record `role_synced_at`,
/// and send a best-effort confirmation DM if `settings.send_confirmation_dm` is enabled.
/// Returns `true` if the Discord role was applied.
pub async fn grant_supporter_role_and_notify(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    link_id: i64,
    settings: &DonationSettingsRow,
    audit_reason: &str,
) -> bool {
    grant_supporter_role_with_options(
        state,
        guild_id,
        user_id,
        link_id,
        settings,
        audit_reason,
        settings.send_confirmation_dm,
    )
    .await
}

/// Grant the configured Discord Supporter role to `user_id`, record `role_synced_at`,
/// and optionally send a confirmation DM (`send_dm: false` for manual `/donate` re-syncs
/// that already display an ephemeral confirmation card).
pub async fn grant_supporter_role_with_options(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    link_id: i64,
    settings: &DonationSettingsRow,
    audit_reason: &str,
    send_dm: bool,
) -> bool {
    let Some(role_nz) = settings.supporter_role_id.and_then(from_db_id) else {
        info!(
            guild_id,
            user_id, link_id, "Skipping Supporter role grant: no supporter_role_id configured yet"
        );
        return false;
    };
    let Some(handle) = state.discord_handle().await else {
        warn!(
            guild_id,
            user_id, link_id, "Skipping Supporter role grant: Discord client is currently offline"
        );
        return false;
    };

    let gid = GuildId::new(guild_id);
    let uid = UserId::new(user_id);
    let rid = RoleId::new(role_nz.get());
    let gcfg = state.guild_config(guild_id).await;
    if gcfg.rehearsal_mode {
        if gcfg.approval_ready()
            && let Some(member) = handle
                .cache
                .guild(gid)
                .and_then(|g| g.members.get(&uid).cloned())
            && (member.user.bot()
                || member.pending()
                || member.flags.contains(GuildMemberFlags::IS_GUEST)
                || is_supporter_grant_deferred_by_waiting_room_with_join(
                    &gcfg,
                    &member.roles,
                    crate::bot::approval::member_joined_at_utc(&member),
                ))
        {
            info!(
                guild_id,
                user_id,
                role_id = role_nz.get(),
                link_id,
                "Rehearsal Mode: deferring Discord Supporter role grant until member completes Waiting Room approval"
            );
            return false;
        }
        let splatted_role_id = load_splatted_role_id(state, guild_id).await;
        if let Err(reason) = supporter_role_manageable(&handle, gid, rid, &gcfg, splatted_role_id) {
            warn!(
                guild_id,
                user_id,
                role_id = role_nz.get(),
                reason,
                "Rehearsal Mode: refusing unsafe or unmanageable Supporter role"
            );
            return false;
        }
        record_supporter_shadow_event(
            state,
            &handle.cache,
            gid,
            uid,
            role_nz.get(),
            SupporterShadowAction::Grant { send_dm },
            audit_reason,
        )
        .await;
        info!(
            guild_id,
            user_id,
            role_id = role_nz.get(),
            link_id,
            "Rehearsal Mode: suppressed Discord Supporter role grant"
        );
        return false;
    }
    if gcfg.approval_ready() {
        match gid.member(&handle.http, uid).await {
            Ok(member) => {
                if member.user.bot()
                    || member.pending()
                    || member.flags.contains(GuildMemberFlags::IS_GUEST)
                    || is_supporter_grant_deferred_by_waiting_room_with_join(
                        &gcfg,
                        &member.roles,
                        crate::bot::approval::member_joined_at_utc(&member),
                    )
                {
                    info!(
                        guild_id,
                        user_id,
                        role_id = role_nz.get(),
                        link_id,
                        "Deferring Discord Supporter role grant until member completes Waiting Room approval"
                    );
                    return false;
                }
            }
            Err(err) => {
                warn!(
                    guild_id,
                    user_id,
                    role_id = role_nz.get(),
                    link_id,
                    error = %err,
                    "Deferring Discord Supporter role grant: could not verify member Waiting Room approval status"
                );
                return false;
            }
        }
    }
    let splatted_role_id = load_splatted_role_id(state, guild_id).await;

    if let Err(reason) = supporter_role_manageable(&handle, gid, rid, &gcfg, splatted_role_id) {
        warn!(
            guild_id,
            user_id,
            role_id = role_nz.get(),
            reason,
            "Refusing to grant unsafe or unmanageable Supporter role"
        );
        return false;
    }

    match handle
        .http
        .add_member_role(gid, uid, rid, Some(audit_reason))
        .await
    {
        Ok(()) => {
            let _ = db::donations::mark_link_role_synced(&state.pool, link_id).await;
            info!(
                guild_id,
                user_id,
                role_id = role_nz.get(),
                link_id,
                "Granted Discord Supporter role"
            );

            if send_dm {
                let org_name = gcfg.effective_organization_name(&state.config);
                let role_label = crate::bot::role_display_name(
                    &handle.cache,
                    gid,
                    Some(role_nz.get()),
                    "Supporter",
                );
                let dm_body = format!(
                    "Your Givebutter donation has been verified and your **{role_label}** role is now active in the server.\n\n\
                     Thank you for helping sustain {org_name}! Remember: we only keep an irreversible cryptographic hash of your email — never your plaintext address."
                );
                send_supporter_dm(
                    &handle,
                    uid,
                    Color::GOLD,
                    "## 💛 Thank You — Supporter Role Active!",
                    &dm_body,
                )
                .await;
            }
            true
        }
        Err(err) => {
            warn!(
                guild_id,
                user_id,
                role_id = role_nz.get(),
                error = %err,
                "Failed to grant Discord Supporter role"
            );
            false
        }
    }
}

/// Remove the configured Discord Supporter role from `user_id` when they no longer hold any
/// active verified donor links. Returns `true` if the Discord role removal succeeded.
pub async fn revoke_supporter_role_and_notify(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    settings: &DonationSettingsRow,
    audit_reason: &str,
    is_refund: bool,
) -> bool {
    let Some(role_nz) = settings.supporter_role_id.and_then(from_db_id) else {
        return false;
    };
    let Some(handle) = state.discord_handle().await else {
        warn!(
            guild_id,
            user_id, "Skipping Supporter role removal: Discord client is currently offline"
        );
        return false;
    };

    let gid = GuildId::new(guild_id);
    let uid = UserId::new(user_id);
    let rid = RoleId::new(role_nz.get());
    let gcfg = state.guild_config(guild_id).await;
    let splatted_role_id = load_splatted_role_id(state, guild_id).await;

    if let Err(reason) = supporter_role_manageable(&handle, gid, rid, &gcfg, splatted_role_id) {
        warn!(
            guild_id,
            user_id,
            role_id = role_nz.get(),
            reason,
            "Refusing to remove unsafe or unmanageable Supporter role"
        );
        return false;
    }

    if gcfg.rehearsal_mode {
        record_supporter_shadow_event(
            state,
            &handle.cache,
            gid,
            uid,
            role_nz.get(),
            SupporterShadowAction::Revoke {
                send_dm: is_refund && settings.send_confirmation_dm,
            },
            audit_reason,
        )
        .await;
        info!(
            guild_id,
            user_id,
            role_id = role_nz.get(),
            is_refund,
            "Rehearsal Mode: suppressed Discord Supporter role removal"
        );
        return false;
    }

    match handle
        .http
        .remove_member_role(gid, uid, rid, Some(audit_reason))
        .await
    {
        Ok(()) => {
            info!(
                guild_id,
                user_id,
                role_id = role_nz.get(),
                is_refund,
                "Removed Discord Supporter role"
            );
            if is_refund && settings.send_confirmation_dm {
                send_supporter_dm(
                    &handle,
                    uid,
                    Color::from_rgb(148, 163, 184),
                    "## 💛 Supporter Role Update",
                    "Your linked Givebutter donation was recorded as refunded, so your Discord **Supporter** role has been removed automatically.\n\n\
                     If you believe this happened by mistake (or donated under another email), just open `/ask-a-mod open` and staff will be happy to help!",
                )
                .await;
            }
            true
        }
        Err(err) => {
            warn!(
                guild_id,
                user_id,
                role_id = role_nz.get(),
                error = %err,
                "Failed to remove Discord Supporter role"
            );
            false
        }
    }
}

/// Check whether `user_id` is in `guild_id` and holds `role_id`.
/// Returns `Ok(Some(has_role))` if in guild, `Ok(None)` if confirmed not in guild (404 or full cache),
/// or `Err(())` on transient Discord/network error so callers can retry cleanup later.
async fn member_in_guild_has_role_checked(
    handle: &DiscordHandle,
    guild_id: GuildId,
    user_id: UserId,
    role_id: RoleId,
) -> Result<Option<bool>, ()> {
    let cached = handle.cache.guild(guild_id).map(|g| {
        if let Some(m) = g.members.get(&user_id) {
            Some(Some(m.roles.contains(&role_id)))
        } else if g.members.len() >= g.member_count.get() as usize {
            Some(None)
        } else {
            None
        }
    });
    if let Some(Some(known)) = cached {
        return Ok(known);
    }
    match guild_id.member(&handle.http, user_id).await {
        Ok(m) => Ok(Some(m.roles.contains(&role_id))),
        Err(serenity::Error::Http(ref http_err)) if matches!(http_err.status_code(), Some(s) if s.as_u16() == 404) => {
            Ok(None)
        }
        Err(_) => Err(()),
    }
}

/// Check whether `user_id` is in `guild_id` and holds `role_id` (`None` if not in the guild).
async fn member_in_guild_has_role(
    handle: &DiscordHandle,
    guild_id: GuildId,
    user_id: UserId,
    role_id: RoleId,
) -> Option<bool> {
    member_in_guild_has_role_checked(handle, guild_id, user_id, role_id)
        .await
        .ok()
        .flatten()
}

/// Grant each Givebutter-participating guild's configured local `supporter_role_id` to `member_id`
/// whenever the member is present in that guild and does not already hold the role.
/// Returns the number of guilds where the role was applied.
pub async fn grant_supporter_role_across_participating_guilds(
    state: &AppState,
    member_id: u64,
    reason: &str,
) -> usize {
    let Some(handle) = state.discord_handle().await else {
        warn!(
            member_id,
            "Skipping cross-guild Supporter role grant: Discord client is currently offline"
        );
        return 0;
    };

    let primary_gid = state.primary_guild_id().await;
    let guild_ids =
        match db::guilds::list_givebutter_participating_guild_ids(&state.pool, primary_gid).await {
            Ok(ids) => ids,
            Err(err) => {
                warn!(
                    member_id,
                    error = %err,
                    "Failed to list Givebutter-participating guilds for Supporter role grant"
                );
                return 0;
            }
        };

    let uid = UserId::new(member_id);
    let mut granted = 0usize;

    for gid in guild_ids {
        if !state.is_guild_allowed(gid) {
            continue;
        }
        let gcfg = state.guild_config(gid).await;
        if !gcfg.share_givebutter_supporters {
            continue;
        }
        let fallback_role = if gcfg.is_primary {
            state.config.supporter_role_id
        } else {
            None
        };
        let Ok(settings) = db::donations::get_settings(
            &state.pool,
            gid,
            &state.config.givebutter_donation_url,
            fallback_role,
        )
        .await
        else {
            continue;
        };
        let Some(role_nz) = settings.supporter_role_id.and_then(from_db_id) else {
            continue;
        };
        let guild_id_obj = GuildId::new(gid);
        let rid = RoleId::new(role_nz.get());

        if gcfg.rehearsal_mode {
            let Some(member) = handle
                .cache
                .guild(guild_id_obj)
                .and_then(|g| g.members.get(&uid).cloned())
            else {
                continue;
            };
            if member.roles.contains(&rid) {
                continue;
            }
            if gcfg.approval_ready()
                && (member.user.bot()
                    || member.pending()
                    || member.flags.contains(GuildMemberFlags::IS_GUEST)
                    || is_supporter_grant_deferred_by_waiting_room_with_join(
                        &gcfg,
                        &member.roles,
                        crate::bot::approval::member_joined_at_utc(&member),
                    ))
            {
                info!(
                    guild_id = gid,
                    user_id = member_id,
                    role_id = role_nz.get(),
                    "Rehearsal Mode: deferring cross-guild Supporter role grant until member completes Waiting Room approval"
                );
                continue;
            }
            let splatted_role_id = load_splatted_role_id(state, gid).await;
            if let Err(err_reason) =
                supporter_role_manageable(&handle, guild_id_obj, rid, &gcfg, splatted_role_id)
            {
                warn!(
                    guild_id = gid,
                    user_id = member_id,
                    role_id = role_nz.get(),
                    reason = err_reason,
                    "Rehearsal Mode: skipping cross-guild Supporter role grant: role is unsafe or unmanageable"
                );
                continue;
            }
            record_supporter_shadow_event(
                state,
                &handle.cache,
                guild_id_obj,
                uid,
                role_nz.get(),
                SupporterShadowAction::Grant { send_dm: false },
                reason,
            )
            .await;
            info!(
                guild_id = gid,
                user_id = member_id,
                role_id = role_nz.get(),
                "Rehearsal Mode: suppressed cross-guild Discord Supporter role grant"
            );
            continue;
        }

        if gcfg.approval_ready() {
            match guild_id_obj.member(&handle.http, uid).await {
                Ok(member) => {
                    if member.roles.contains(&rid) {
                        continue;
                    }
                    if member.user.bot()
                        || member.pending()
                        || member.flags.contains(GuildMemberFlags::IS_GUEST)
                        || is_supporter_grant_deferred_by_waiting_room_with_join(
                            &gcfg,
                            &member.roles,
                            crate::bot::approval::member_joined_at_utc(&member),
                        )
                    {
                        info!(
                            guild_id = gid,
                            user_id = member_id,
                            role_id = role_nz.get(),
                            "Deferring cross-guild Supporter role grant until member completes Waiting Room approval"
                        );
                        continue;
                    }
                }
                Err(serenity::Error::Http(ref http_err)) if matches!(http_err.status_code(), Some(s) if s.as_u16() == 404) =>
                {
                    continue;
                }
                Err(err) => {
                    warn!(
                        guild_id = gid,
                        user_id = member_id,
                        role_id = role_nz.get(),
                        error = %err,
                        "Deferring cross-guild Supporter role grant: could not verify member Waiting Room approval status"
                    );
                    continue;
                }
            }
        } else {
            match member_in_guild_has_role(&handle, guild_id_obj, uid, rid).await {
                Some(false) => {}
                _ => continue,
            }
        }

        let splatted_role_id = load_splatted_role_id(state, gid).await;
        if let Err(err_reason) =
            supporter_role_manageable(&handle, guild_id_obj, rid, &gcfg, splatted_role_id)
        {
            warn!(
                guild_id = gid,
                user_id = member_id,
                role_id = role_nz.get(),
                reason = err_reason,
                "Skipping cross-guild Supporter role grant: role is unsafe or unmanageable"
            );
            continue;
        }

        match handle
            .http
            .add_member_role(guild_id_obj, uid, rid, Some(reason))
            .await
        {
            Ok(()) => {
                granted += 1;
                info!(
                    guild_id = gid,
                    user_id = member_id,
                    role_id = role_nz.get(),
                    "Granted Discord Supporter role across participating guild"
                );
            }
            Err(err) => {
                warn!(
                    guild_id = gid,
                    user_id = member_id,
                    role_id = role_nz.get(),
                    error = %err,
                    "Failed to grant Discord Supporter role in participating guild"
                );
            }
        }
    }

    granted
}

/// Outcome of attempting to revoke Discord Supporter roles across all Givebutter-participating
/// guilds for a member. `all_guilds_confirmed` is `true` only when every participating guild was
/// verified clean (or had the role removed) without offline/rate-limit/transient failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupporterRevocationOutcome {
    pub removed_count: usize,
    pub all_guilds_confirmed: bool,
}

/// Revoke each Givebutter-participating guild's configured local `supporter_role_id` from `member_id`
/// whenever the member is present in that guild and currently holds the role, tracking whether every
/// participating guild was cleanly verified so transient Discord outages can be retried later.
pub async fn revoke_supporter_role_across_participating_guilds_checked(
    state: &AppState,
    member_id: u64,
    reason: &str,
) -> SupporterRevocationOutcome {
    let Some(handle) = state.discord_handle().await else {
        warn!(
            member_id,
            "Skipping cross-guild Supporter role revocation: Discord client is currently offline"
        );
        return SupporterRevocationOutcome {
            removed_count: 0,
            all_guilds_confirmed: false,
        };
    };

    let primary_gid = state.primary_guild_id().await;
    let guild_ids =
        match db::guilds::list_givebutter_participating_guild_ids(&state.pool, primary_gid).await {
            Ok(ids) => ids,
            Err(err) => {
                warn!(
                    member_id,
                    error = %err,
                    "Failed to list Givebutter-participating guilds for Supporter role revocation"
                );
                return SupporterRevocationOutcome {
                    removed_count: 0,
                    all_guilds_confirmed: false,
                };
            }
        };

    let uid = UserId::new(member_id);
    let mut revoked = 0usize;
    let mut all_guilds_confirmed = true;

    for gid in guild_ids {
        if !state.is_guild_allowed(gid) {
            continue;
        }
        let gcfg = state.guild_config(gid).await;
        if !gcfg.share_givebutter_supporters {
            continue;
        }
        let fallback_role = if gcfg.is_primary {
            state.config.supporter_role_id
        } else {
            None
        };
        let Ok(settings) = db::donations::get_settings(
            &state.pool,
            gid,
            &state.config.givebutter_donation_url,
            fallback_role,
        )
        .await
        else {
            all_guilds_confirmed = false;
            continue;
        };
        let Some(role_nz) = settings.supporter_role_id.and_then(from_db_id) else {
            continue;
        };
        let guild_id_obj = GuildId::new(gid);
        let rid = RoleId::new(role_nz.get());

        if gcfg.rehearsal_mode {
            let cached_has_role = handle.cache.guild(guild_id_obj).and_then(|g| {
                if let Some(m) = g.members.get(&uid) {
                    Some(Some(m.roles.contains(&rid)))
                } else if g.members.len() >= g.member_count.get() as usize {
                    Some(None)
                } else {
                    None
                }
            });
            match cached_has_role {
                Some(Some(false)) | Some(None) => continue,
                Some(Some(true)) => {
                    let splatted_role_id = load_splatted_role_id(state, gid).await;
                    if let Err(err_reason) = supporter_role_manageable(
                        &handle,
                        guild_id_obj,
                        rid,
                        &gcfg,
                        splatted_role_id,
                    ) {
                        warn!(
                            guild_id = gid,
                            user_id = member_id,
                            role_id = role_nz.get(),
                            reason = err_reason,
                            "Rehearsal Mode: skipping cross-guild Supporter role revocation: role is unsafe or unmanageable"
                        );
                    } else {
                        record_supporter_shadow_event(
                            state,
                            &handle.cache,
                            guild_id_obj,
                            uid,
                            role_nz.get(),
                            SupporterShadowAction::Revoke { send_dm: false },
                            reason,
                        )
                        .await;
                        info!(
                            guild_id = gid,
                            user_id = member_id,
                            role_id = role_nz.get(),
                            "Rehearsal Mode: suppressed cross-guild Discord Supporter role revocation"
                        );
                    }
                    all_guilds_confirmed = false;
                    continue;
                }
                None => {
                    // Avoid Discord REST member fetches in Rehearsal Mode and keep unconfirmed
                    // so cleanup retries once Rehearsal Mode is turned off.
                    all_guilds_confirmed = false;
                    continue;
                }
            }
        }

        match member_in_guild_has_role_checked(&handle, guild_id_obj, uid, rid).await {
            Ok(Some(true)) => {}
            Ok(Some(false)) | Ok(None) => continue,
            Err(()) => {
                warn!(
                    guild_id = gid,
                    user_id = member_id,
                    "Transient Discord error checking Supporter role membership; deferring cleanup retry"
                );
                all_guilds_confirmed = false;
                continue;
            }
        }

        let splatted_role_id = load_splatted_role_id(state, gid).await;
        if let Err(err_reason) =
            supporter_role_manageable(&handle, guild_id_obj, rid, &gcfg, splatted_role_id)
        {
            warn!(
                guild_id = gid,
                user_id = member_id,
                role_id = role_nz.get(),
                reason = err_reason,
                "Skipping cross-guild Supporter role revocation: role is unsafe or unmanageable; will retry on next reconciliation once fixed"
            );
            all_guilds_confirmed = false;
            continue;
        }

        match handle
            .http
            .remove_member_role(guild_id_obj, uid, rid, Some(reason))
            .await
        {
            Ok(()) => {
                revoked += 1;
                info!(
                    guild_id = gid,
                    user_id = member_id,
                    role_id = role_nz.get(),
                    "Revoked Discord Supporter role across participating guild"
                );
            }
            Err(serenity::Error::Http(ref http_err)) if matches!(http_err.status_code(), Some(s) if s.as_u16() == 404) =>
            {
                info!(
                    guild_id = gid,
                    user_id = member_id,
                    role_id = role_nz.get(),
                    "Member or role no longer present (404) while revoking Supporter role"
                );
            }
            Err(err) => {
                all_guilds_confirmed = false;
                warn!(
                    guild_id = gid,
                    user_id = member_id,
                    role_id = role_nz.get(),
                    error = %err,
                    "Failed to revoke Discord Supporter role in participating guild; will retry"
                );
            }
        }
    }

    SupporterRevocationOutcome {
        removed_count: revoked,
        all_guilds_confirmed,
    }
}

/// Revoke each Givebutter-participating guild's configured local `supporter_role_id` from `member_id`
/// whenever the member is present in that guild and currently holds the role.
/// Returns the number of guilds where the role was removed.
pub async fn revoke_supporter_role_across_participating_guilds(
    state: &AppState,
    member_id: u64,
    reason: &str,
) -> usize {
    revoke_supporter_role_across_participating_guilds_checked(state, member_id, reason)
        .await
        .removed_count
}

pub(super) async fn send_refund_revocation_dm(state: &AppState, user_id: u64) {
    let Some(handle) = state.discord_handle().await else {
        return;
    };
    send_supporter_dm(
        &handle,
        UserId::new(user_id),
        Color::from_rgb(148, 163, 184),
        "## 💛 Supporter Role Update",
        "Your linked Givebutter donation was recorded as refunded, so your Discord **Supporter** role has been removed automatically.\n\n\
         If you believe this happened by mistake (or donated under another email), just open `/ask-a-mod open` and staff will be happy to help!",
    )
    .await;
}

/// Silently re-apply the configured Discord Supporter role when a verified donor joins or rejoins
/// a participating server (or completes Membership Screening). Skips bots, guests, pending members,
/// unapproved Waiting Room members, isolated servers, unsafe/unmanageable roles, and members who
/// already hold the role.
pub async fn resync_supporter_role_on_join(
    ctx: &serenity::Context,
    member: &Member,
    state: &AppState,
) {
    if member.user.bot() || member.pending() || member.flags.contains(GuildMemberFlags::IS_GUEST) {
        return;
    }
    let _ = resync_supporter_role_with_handle(
        &ctx.http,
        &ctx.cache,
        member.guild_id,
        member.user.id,
        &member.roles,
        crate::bot::approval::member_joined_at_utc(member),
        state,
        "Re-applied verified Supporter role on server rejoin",
    )
    .await;
}

/// Best-effort Supporter role re-sync invoked immediately after a member completes Waiting Room
/// approval so verified Givebutter donors receive their Supporter role automatically upon approval.
///
/// Returns `true` if the Supporter role was granted during this call.
pub async fn resync_supporter_role_for_approved_member(
    http: &serenity::Http,
    cache: &serenity::Cache,
    guild_id: GuildId,
    user_id: UserId,
    member_roles: &[RoleId],
    state: &AppState,
) -> bool {
    resync_supporter_role_with_handle(
        http,
        cache,
        guild_id,
        user_id,
        member_roles,
        None,
        state,
        "Applied verified Supporter role upon member approval",
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn resync_supporter_role_with_handle(
    http: &serenity::Http,
    cache: &serenity::Cache,
    guild_id_obj: GuildId,
    user_id_obj: UserId,
    member_roles: &[RoleId],
    member_joined_at: Option<chrono::DateTime<chrono::Utc>>,
    state: &AppState,
    audit_reason: &str,
) -> bool {
    let guild_id = guild_id_obj.get();
    if !state.is_guild_allowed(guild_id) {
        return false;
    }
    let gcfg = state.guild_config(guild_id).await;
    if !gcfg.share_givebutter_supporters {
        return false;
    }
    let uid = user_id_obj.get();
    if is_supporter_grant_deferred_by_waiting_room_with_join(&gcfg, member_roles, member_joined_at)
    {
        info!(
            guild_id,
            user_id = uid,
            "Deferring Supporter role sync until member completes Waiting Room approval"
        );
        return false;
    }

    let mut verified_link =
        match db::donations::list_links_for_member(&state.pool, guild_id, uid).await {
            Ok(links) => links.into_iter().find(|l| l.status == "verified"),
            Err(err) => {
                warn!(
                    guild_id,
                    user_id = uid,
                    error = %err,
                    "Failed to check verified donor links during Supporter role sync"
                );
                return false;
            }
        };
    if verified_link.is_none()
        && let Some(primary_gid) = state.primary_guild_id().await
        && primary_gid != guild_id
    {
        match db::donations::list_links_for_member(&state.pool, primary_gid, uid).await {
            Ok(links) => {
                verified_link = links.into_iter().find(|l| l.status == "verified");
            }
            Err(err) => {
                warn!(
                    guild_id,
                    primary_guild_id = primary_gid,
                    user_id = uid,
                    error = %err,
                    "Failed to check primary-guild verified donor links during Supporter role sync"
                );
                return false;
            }
        }
    }
    let Some(verified_link) = verified_link else {
        return false;
    };

    let fallback_role = if gcfg.is_primary {
        state.config.supporter_role_id
    } else {
        None
    };
    let settings = match db::donations::get_settings(
        &state.pool,
        guild_id,
        &state.config.givebutter_donation_url,
        fallback_role,
    )
    .await
    {
        Ok(s) => s,
        Err(err) => {
            warn!(
                guild_id,
                user_id = uid,
                error = %err,
                "Failed to load donation settings during Supporter role re-sync"
            );
            return false;
        }
    };
    let Some(role_nz) = settings.supporter_role_id.and_then(from_db_id) else {
        return false;
    };
    let rid = RoleId::new(role_nz.get());
    if member_roles.contains(&rid) {
        return false;
    }

    let splatted_role_id = load_splatted_role_id(state, guild_id).await;
    if let Err(reason) =
        supporter_role_manageable_in_cache(cache, guild_id_obj, rid, &gcfg, splatted_role_id)
    {
        warn!(
            guild_id,
            user_id = uid,
            role_id = role_nz.get(),
            reason,
            "Skipping Supporter role re-sync: role is unsafe or unmanageable"
        );
        return false;
    }

    if gcfg.rehearsal_mode {
        let role_name =
            crate::bot::role_display_name(cache, guild_id_obj, Some(role_nz.get()), "Supporter");
        let member_name = cache
            .guild(guild_id_obj)
            .and_then(|g| {
                g.members
                    .get(&user_id_obj)
                    .map(|m| m.display_name().to_string())
            })
            .unwrap_or_else(|| format!("Member {uid}"));
        let payload = crate::bot::rehearsal::ShadowEventPayload::new(
            guild_id,
            crate::bot::rehearsal::EVENT_SUPPORTER_GRANT,
            crate::bot::rehearsal::SEVERITY_ACTION,
            format!("Would grant @{role_name} to verified supporter {member_name}"),
        )
        .actor(uid, &member_name)
        .planned_actions(vec![format!("Assign @{role_name} ({audit_reason})")])
        .blocked_reason("Rehearsal Mode active: zero Discord role edits performed.");
        crate::bot::rehearsal::record_shadow_event_with_debounce(
            state,
            &payload,
            std::time::Duration::from_secs(crate::bot::rehearsal::DEFAULT_NOISY_DEBOUNCE_SECS),
        )
        .await;
        return false;
    }

    match http
        .add_member_role(guild_id_obj, user_id_obj, rid, Some(audit_reason))
        .await
    {
        Ok(()) => {
            let _ = db::donations::mark_link_role_synced(&state.pool, verified_link.id).await;
            info!(
                guild_id,
                user_id = uid,
                role_id = role_nz.get(),
                link_id = verified_link.id,
                audit_reason,
                "Applied Discord Supporter role for verified donor"
            );
            true
        }
        Err(serenity::Error::Http(ref http_err))
            if http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
        {
            info!(
                guild_id,
                user_id = uid,
                "Verified donor left server before Supporter role sync completed"
            );
            false
        }
        Err(err) => {
            warn!(
                guild_id,
                user_id = uid,
                role_id = role_nz.get(),
                error = %err,
                "Failed to apply Discord Supporter role during sync"
            );
            false
        }
    }
}

async fn send_supporter_dm(
    handle: &DiscordHandle,
    user_id: UserId,
    accent: Color,
    heading: &str,
    body: &str,
) {
    let Ok(dm) = user_id.create_dm_channel(&handle.http).await else {
        return;
    };
    let card = container(accent, vec![text(heading), divider(), text(body)]);
    let _ = dm
        .id
        .widen()
        .send_message(
            &handle.http,
            v2_channel_message(vec![card], CreateAllowedMentions::new()),
        )
        .await;
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn sample_guild_config() -> ResolvedGuildConfig {
        ResolvedGuildConfig {
            guild_id: 100,
            guild_name: None,
            icon_hash: None,
            is_active: true,
            is_primary: true,
            setup_completed_at: None,
            network_id: None,
            network_slug: None,
            network_name: None,
            tomato_scope_key: "guild:100".to_string(),
            privacy_scope_key: "guild:100".to_string(),
            share_tomato_economy: false,
            share_privacy_preferences: false,
            share_givebutter_supporters: true,
            bot_nickname: None,
            approval_enabled: false,
            approval_waiting_room_channel_id: None,
            approval_unapproved_role_id: None,
            approval_member_role_id: Some(201),
            pronoun_regex: crate::config::DEFAULT_PRONOUN_REGEX.to_string(),
            pronoun_format_hint: None,
            welcome_wagon_enabled: false,
            welcome_wagon_role_id: None,
            welcome_new_in_town_role_id: None,
            welcome_wagon_report_channel_id: None,
            welcome_celebration_channel_id: None,
            welcome_graduation_threshold: 50,
            flag_moderator_role_ids: HashSet::from([200]),
            flag_notify_user_ids: Vec::new(),
            mod_log_channel_id: None,
            flag_alert_channel_id: None,
            level_up_channel_id: None,
            level_up_announcements: true,
            level_up_overflow_only: false,
            sam_excluded_channel_ids: HashSet::new(),
            sam_excluded_category_ids: HashSet::new(),
            sam_report_channel_id: None,
            sam_digest_cadence: "off".to_string(),
            xp_excluded_channel_ids: HashSet::new(),
            xp_excluded_category_ids: HashSet::new(),
            tomato_splatted_role_id: None,
            tomato_splatted_role_disabled: false,
            tomato_splatted_role_enabled: true,
            tomato_chat_drops_enabled: true,
            busy_mode: "balanced".to_string(),
            busy_exempt_channel_ids: HashSet::new(),
            busy_exempt_category_ids: HashSet::new(),
            ..Default::default()
        }
    }

    #[test]
    fn supporter_role_validator_rejects_privileged_and_reserved_roles() {
        let cfg = sample_guild_config();
        let bot_top = Some((10i16, std::cmp::Reverse(50u64)));

        // @everyone rejected
        assert!(
            validate_supporter_role_attrs(
                100,
                100,
                false,
                Permissions::empty(),
                0,
                bot_top,
                &cfg,
                None
            )
            .is_err()
        );
        // Managed role rejected
        assert!(
            validate_supporter_role_attrs(
                100,
                300,
                true,
                Permissions::empty(),
                5,
                bot_top,
                &cfg,
                None
            )
            .is_err()
        );
        // Staff / onboarding / splatted role rejected
        assert!(
            validate_supporter_role_attrs(
                100,
                200,
                false,
                Permissions::empty(),
                5,
                bot_top,
                &cfg,
                None
            )
            .is_err()
        );
        assert!(
            validate_supporter_role_attrs(
                100,
                201,
                false,
                Permissions::empty(),
                5,
                bot_top,
                &cfg,
                None
            )
            .is_err()
        );
        assert!(
            validate_supporter_role_attrs(
                100,
                305,
                false,
                Permissions::empty(),
                5,
                bot_top,
                &cfg,
                Some(305)
            )
            .is_err()
        );
        // Privileged permissions rejected
        assert!(
            validate_supporter_role_attrs(
                100,
                300,
                false,
                Permissions::MANAGE_ROLES,
                5,
                bot_top,
                &cfg,
                None
            )
            .is_err()
        );
        assert!(
            validate_supporter_role_attrs(
                100,
                300,
                false,
                Permissions::ADMINISTRATOR,
                5,
                bot_top,
                &cfg,
                None
            )
            .is_err()
        );
        assert!(
            validate_supporter_role_attrs(
                100,
                300,
                false,
                Permissions::MODERATE_MEMBERS,
                5,
                bot_top,
                &cfg,
                None
            )
            .is_err()
        );
        // Above bot ceiling rejected
        assert!(
            validate_supporter_role_attrs(
                100,
                300,
                false,
                Permissions::empty(),
                15,
                bot_top,
                &cfg,
                None
            )
            .is_err()
        );
        // Clean cosmetic role below bot accepted
        assert!(
            validate_supporter_role_attrs(
                100,
                300,
                false,
                Permissions::SEND_MESSAGES,
                5,
                bot_top,
                &cfg,
                None
            )
            .is_ok()
        );
    }

    #[test]
    fn waiting_room_gate_defers_unapproved_or_roleless_members_when_approval_ready() {
        let mut cfg = sample_guild_config();
        // Approval disabled: never defers.
        assert!(!is_supporter_grant_deferred_by_waiting_room(&cfg, &[]));

        // Approval enabled & fully configured (`approval_ready() == true`):
        cfg.approval_enabled = true;
        cfg.approval_waiting_room_channel_id = Some(500);
        cfg.approval_unapproved_role_id = Some(202);
        cfg.approval_member_role_id = Some(201);
        assert!(cfg.approval_ready());

        // Empty roles (e.g. fresh join before Unapproved arrives in snapshot) -> deferred.
        assert!(is_supporter_grant_deferred_by_waiting_room(&cfg, &[]));
        // Holding Unapproved only -> deferred.
        assert!(is_supporter_grant_deferred_by_waiting_room(
            &cfg,
            &[RoleId::new(202)]
        ));
        // Holding both Unapproved and Member -> still deferred until Unapproved is cleared.
        assert!(is_supporter_grant_deferred_by_waiting_room(
            &cfg,
            &[RoleId::new(201), RoleId::new(202)]
        ));
        // Holding unrelated cosmetic role without Member -> deferred.
        assert!(is_supporter_grant_deferred_by_waiting_room(
            &cfg,
            &[RoleId::new(999)]
        ));
        // Cleanly approved (has Member, lacks Unapproved) -> allowed!
        assert!(!is_supporter_grant_deferred_by_waiting_room(
            &cfg,
            &[RoleId::new(201)]
        ));
    }

    #[test]
    fn waiting_room_gate_exempts_grandfathered_and_audit_only_veterans_without_weakening_unapproved_block()
     {
        let cutoff = chrono::Utc::now() - chrono::Duration::days(1);
        let cutoff_iso = cutoff.to_rfc3339();
        let veteran_joined = Some(cutoff - chrono::Duration::days(60));
        let newcomer_joined = Some(cutoff + chrono::Duration::minutes(15));
        let unapproved = RoleId::new(202);
        let vip_role = RoleId::new(999);

        let mut cfg = sample_guild_config();
        cfg.approval_enabled = true;
        cfg.approval_waiting_room_channel_id = Some(500);
        cfg.approval_unapproved_role_id = Some(202);
        cfg.approval_member_role_id = Some(201);
        cfg.approval_existing_member_policy = "new_joins_only".to_string();
        cfg.approval_grandfathered_before = Some(cutoff_iso.clone());

        // Grandfathered veteran without @Member (roleless or VIP) -> NOT deferred!
        assert!(!is_supporter_grant_deferred_by_waiting_room_with_join(
            &cfg,
            &[],
            veteran_joined,
        ));
        assert!(!is_supporter_grant_deferred_by_waiting_room_with_join(
            &cfg,
            &[vip_role],
            veteran_joined,
        ));
        // Grandfathered veteran holding @Unapproved -> STILL deferred unconditionally!
        assert!(is_supporter_grant_deferred_by_waiting_room_with_join(
            &cfg,
            &[unapproved],
            veteran_joined,
        ));
        // Post-cutoff newcomer or unknown joined_at -> STILL deferred!
        assert!(is_supporter_grant_deferred_by_waiting_room_with_join(
            &cfg,
            &[],
            newcomer_joined,
        ));
        assert!(is_supporter_grant_deferred_by_waiting_room_with_join(
            &cfg,
            &[vip_role],
            None,
        ));

        // `setup_completed_at` fallback when explicit cutoff is unset:
        cfg.approval_grandfathered_before = None;
        cfg.setup_completed_at = Some(cutoff_iso.clone());
        assert!(!is_supporter_grant_deferred_by_waiting_room_with_join(
            &cfg,
            &[vip_role],
            veteran_joined,
        ));
        assert!(is_supporter_grant_deferred_by_waiting_room_with_join(
            &cfg,
            &[],
            newcomer_joined,
        ));

        // No cutoff (`None`) -> fails closed (still deferred even with old join date)!
        cfg.setup_completed_at = None;
        assert!(is_supporter_grant_deferred_by_waiting_room_with_join(
            &cfg,
            &[],
            veteran_joined,
        ));

        // `audit_only`: exempts missing @Member, STILL defers @Unapproved!
        cfg.approval_existing_member_policy = "audit_only".to_string();
        assert!(!is_supporter_grant_deferred_by_waiting_room_with_join(
            &cfg,
            &[],
            newcomer_joined,
        ));
        assert!(is_supporter_grant_deferred_by_waiting_room_with_join(
            &cfg,
            &[unapproved],
            veteran_joined,
        ));

        // `enforce_all`: STILL defers pre-cutoff veterans missing @Member!
        cfg.approval_existing_member_policy = "enforce_all".to_string();
        cfg.approval_grandfathered_before = Some(cutoff_iso);
        assert!(is_supporter_grant_deferred_by_waiting_room_with_join(
            &cfg,
            &[],
            veteran_joined,
        ));
    }
}

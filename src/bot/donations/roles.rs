use poise::serenity_prelude as serenity;
use serenity::{
    Color, CreateAllowedMentions, Guild, GuildId, GuildMemberFlags, Member, Permissions, Role,
    RoleId, UserId,
};
use tracing::{info, warn};

use crate::bot::ui::{container, divider, text, v2_channel_message};
use crate::config::AppConfig;
use crate::db;
use crate::db::donations::DonationSettingsRow;
use crate::serde_snowflake::from_db_id;
use crate::state::{AppState, DiscordHandle};

/// Check whether `role_id` is `@everyone`, a configured staff/onboarding role, or the
/// configured Tomato Splatted cosmetic role — none of which may be assigned as the Supporter role.
pub fn is_reserved_supporter_role(
    guild_id: u64,
    role_id: u64,
    config: &AppConfig,
    splatted_role_id: Option<u64>,
) -> bool {
    role_id == guild_id
        || config.approval_member_role_id == Some(role_id)
        || config.approval_unapproved_role_id == Some(role_id)
        || config.welcome_wagon_role_id == Some(role_id)
        || config.welcome_new_in_town_role_id == Some(role_id)
        || config.flag_moderator_role_ids.contains(&role_id)
        || splatted_role_id == Some(role_id)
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
    config: &AppConfig,
    splatted_role_id: Option<u64>,
) -> Result<(), &'static str> {
    if role_id == guild_id || managed {
        return Err(
            "Pick a regular server role for Supporter (not @everyone or an integration role).",
        );
    }
    if is_reserved_supporter_role(guild_id, role_id, config, splatted_role_id) {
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
    config: &AppConfig,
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
        config,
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
    config: &AppConfig,
    splatted_role_id: Option<u64>,
) -> Result<(), &'static str> {
    let bot_id = cache.current_user().id;
    let Some(guild) = cache.guild(guild_id) else {
        return Err("Guild is not currently cached.");
    };
    let Some(role) = guild.roles.get(&role_id) else {
        return Err("Configured Supporter role was not found in this Discord server.");
    };
    validate_supporter_role(&guild, bot_id, role, config, splatted_role_id)
}

fn supporter_role_manageable(
    handle: &DiscordHandle,
    guild_id: GuildId,
    role_id: RoleId,
    config: &AppConfig,
    splatted_role_id: Option<u64>,
) -> Result<(), &'static str> {
    supporter_role_manageable_in_cache(&handle.cache, guild_id, role_id, config, splatted_role_id)
}

async fn load_splatted_role_id(state: &AppState, guild_id: u64) -> Option<u64> {
    db::settings::get_guild_settings(&state.pool, guild_id)
        .await
        .ok()
        .flatten()
        .and_then(|s| s.resolve_opt_u64(s.tomato_splatted_role_id, "tomato_splatted_role_id", None))
}

/// Grant the configured Discord Supporter role to `user_id`, record `role_synced_at`,
/// and send a best-effort confirmation DM if enabled. Returns `true` if the Discord role was applied.
pub async fn grant_supporter_role_and_notify(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    link_id: i64,
    settings: &DonationSettingsRow,
    audit_reason: &str,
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
    let splatted_role_id = load_splatted_role_id(state, guild_id).await;

    if let Err(reason) =
        supporter_role_manageable(&handle, gid, rid, &state.config, splatted_role_id)
    {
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

            if settings.send_confirmation_dm {
                send_supporter_dm(
                    &handle,
                    uid,
                    Color::GOLD,
                    "## 💛 Thank You — Supporter Role Active!",
                    "Your Givebutter donation has been verified and your **Supporter** role is now active in the server.\n\n\
                     Thank you for helping sustain the Wanna Learn More Network! Remember: we only keep an irreversible cryptographic hash of your email — never your plaintext address.",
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
    let splatted_role_id = load_splatted_role_id(state, guild_id).await;

    if let Err(reason) =
        supporter_role_manageable(&handle, gid, rid, &state.config, splatted_role_id)
    {
        warn!(
            guild_id,
            user_id,
            role_id = role_nz.get(),
            reason,
            "Refusing to remove unsafe or unmanageable Supporter role"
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

/// Silently re-apply the configured Discord Supporter role when a verified donor rejoins the
/// server (or completes Membership Screening after rejoining). Skips bots, guests, pending
/// members, unsafe/unmanageable roles, and members who already hold the role.
pub async fn resync_supporter_role_on_join(
    ctx: &serenity::Context,
    member: &Member,
    state: &AppState,
) {
    if member.user.bot() || member.pending() || member.flags.contains(GuildMemberFlags::IS_GUEST) {
        return;
    }
    let guild_id = member.guild_id.get();
    if state.config.guild_id != Some(guild_id) {
        return;
    }
    let uid = member.user.id.get();

    let verified_link = match db::donations::list_links_for_member(&state.pool, guild_id, uid).await
    {
        Ok(links) => links.into_iter().find(|l| l.status == "verified"),
        Err(err) => {
            warn!(
                guild_id,
                user_id = uid,
                error = %err,
                "Failed to check verified donor links on member join"
            );
            return;
        }
    };
    let Some(verified_link) = verified_link else {
        return;
    };

    let settings = match db::donations::get_settings(
        &state.pool,
        guild_id,
        &state.config.givebutter_donation_url,
        state.config.supporter_role_id,
    )
    .await
    {
        Ok(s) => s,
        Err(err) => {
            warn!(
                guild_id,
                user_id = uid,
                error = %err,
                "Failed to load donation settings during join Supporter role re-sync"
            );
            return;
        }
    };
    let Some(role_nz) = settings.supporter_role_id.and_then(from_db_id) else {
        return;
    };
    let rid = RoleId::new(role_nz.get());
    if member.roles.contains(&rid) {
        return;
    }

    let splatted_role_id = load_splatted_role_id(state, guild_id).await;
    if let Err(reason) = supporter_role_manageable_in_cache(
        &ctx.cache,
        member.guild_id,
        rid,
        &state.config,
        splatted_role_id,
    ) {
        warn!(
            guild_id,
            user_id = uid,
            role_id = role_nz.get(),
            reason,
            "Skipping Supporter role re-sync on rejoin: role is unsafe or unmanageable"
        );
        return;
    }

    match ctx
        .http
        .add_member_role(
            member.guild_id,
            member.user.id,
            rid,
            Some("Re-applied verified Supporter role on server rejoin"),
        )
        .await
    {
        Ok(()) => {
            let _ = db::donations::mark_link_role_synced(&state.pool, verified_link.id).await;
            info!(
                guild_id,
                user_id = uid,
                role_id = role_nz.get(),
                link_id = verified_link.id,
                "Re-applied Discord Supporter role for returning verified donor"
            );
        }
        Err(serenity::Error::Http(ref http_err))
            if http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
        {
            info!(
                guild_id,
                user_id = uid,
                "Returning verified donor left server before Supporter role re-sync completed"
            );
        }
        Err(err) => {
            warn!(
                guild_id,
                user_id = uid,
                role_id = role_nz.get(),
                error = %err,
                "Failed to re-apply Discord Supporter role on rejoin"
            );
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
    use std::collections::HashMap;

    use super::*;

    fn sample_config() -> AppConfig {
        let mut env = HashMap::new();
        env.insert("GUILD_ID".into(), "100".into());
        env.insert("FLAG_MODERATOR_ROLE_IDS".into(), "200".into());
        env.insert("APPROVAL_MEMBER_ROLE_ID".into(), "201".into());
        AppConfig::from_map(&env)
    }

    #[test]
    fn supporter_role_validator_rejects_privileged_and_reserved_roles() {
        let cfg = sample_config();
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
}

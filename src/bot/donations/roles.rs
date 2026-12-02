use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, GuildId, RoleId, UserId};
use tracing::{info, warn};

use crate::bot::ui::{container, divider, text, v2_channel_message};
use crate::db;
use crate::db::donations::DonationSettingsRow;
use crate::serde_snowflake::from_db_id;
use crate::state::{AppState, DiscordHandle};

/// Check whether the bot can safely assign/remove `role_id` in `guild_id` (not @everyone,
/// not managed by an integration, and strictly below the bot's highest role).
fn supporter_role_manageable(handle: &DiscordHandle, guild_id: GuildId, role_id: RoleId) -> bool {
    let bot_id = handle.cache.current_user().id;
    handle.cache.guild(guild_id).is_some_and(|guild| {
        let Some(role) = guild.roles.get(&role_id) else {
            return false;
        };
        if role.id.get() == guild_id.get() || role.managed() {
            return false;
        }
        let Some(bot_member) = guild.members.get(&bot_id) else {
            return false;
        };
        let bot_top = bot_member
            .roles
            .iter()
            .filter_map(|r| {
                guild
                    .roles
                    .get(r)
                    .map(|rl| (rl.position, std::cmp::Reverse(rl.id.get())))
            })
            .max()
            .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)));
        let target_rank = (role.position, std::cmp::Reverse(role.id.get()));
        bot_top > target_rank
    })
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

    if !supporter_role_manageable(&handle, gid, rid) {
        warn!(
            guild_id,
            user_id,
            role_id = role_nz.get(),
            "Configured Supporter role is missing, managed, or positioned above the bot's highest role"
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

    if !supporter_role_manageable(&handle, gid, rid) {
        warn!(
            guild_id,
            user_id,
            role_id = role_nz.get(),
            "Configured Supporter role is missing, managed, or positioned above the bot's highest role"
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
                     If you believe this happened by mistake (or donated under another email), just open `/ask-a-mod` and staff will be happy to help!",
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

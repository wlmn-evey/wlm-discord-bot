use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, CreateContainerComponent, GuildId, RoleId, UserId,
};
use tracing::{info, warn};

use crate::bot::moderation::{ModLogCard, send_mod_log_v2};
use crate::bot::ui::{container, divider, text, v2_channel_message};
use crate::db;
use crate::state::AppState;

use super::pronouns::{matches_pronoun_policy, pronoun_buttons_row, resolve_pronoun_config};

const JOB_ENFORCE_PRONOUNS: &str = "enforce_pronouns";

/// Periodically verify approved members still display pronouns and catch any missed downtime joins.
/// Uses persistent `scheduled_job_runs` so restarts do not starve the hourly cadence, and reads the
/// live `DiscordHandle` on each tick so gateway reconnects never use a stale cache.
pub fn spawn_enforce_pronouns_task(state: AppState) {
    tokio::spawn(async move {
        // Check every 10 minutes whether the hourly run is due (and catch up shortly after boot).
        let mut interval = tokio::time::interval(Duration::from_secs(600));
        // Brief initial delay so guild member chunking completes first.
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(45)) => {}
        }

        loop {
            if db::jobs::is_due(
                &state.pool,
                JOB_ENFORCE_PRONOUNS,
                chrono::Duration::hours(1),
            )
            .await
            .unwrap_or(false)
                && let Some(handle) = state.discord_handle().await
                && run_pronoun_enforcement_once(&handle.http, &handle.cache, &state).await
            {
                let _ = db::jobs::record_run(&state.pool, JOB_ENFORCE_PRONOUNS).await;
            }

            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping hourly pronoun enforcement task");
                    break;
                }
                _ = interval.tick() => {}
            }
        }
    });
}

/// Returns `true` when the guild was cached and the enforcement sweep executed.
async fn run_pronoun_enforcement_once(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
) -> bool {
    let (Some(guild_id_raw), Some(member_role_raw), Some(unapproved_role_raw)) = (
        state.config.guild_id,
        state.config.approval_member_role_id,
        state.config.approval_unapproved_role_id,
    ) else {
        return false;
    };

    let guild_id = GuildId::new(guild_id_raw);
    let member_role = RoleId::new(member_role_raw);
    let unapproved_role = RoleId::new(unapproved_role_raw);
    let new_in_town_role = state.config.welcome_new_in_town_role_id.map(RoleId::new);
    let bot_user_id = cache.current_user().id;
    let (re, _) = resolve_pronoun_config(state, guild_id).await;

    struct EnforcementSweep {
        guild_name: String,
        revert_targets: Vec<(UserId, String, bool)>, // (uid, display_name, has_new_in_town)
        roleless_targets: Vec<(UserId, String)>,
    }

    let sweep: Option<EnforcementSweep> = cache.guild(guild_id).map(|guild| {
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

        let bot_top_rank = guild
            .members
            .get(&bot_user_id)
            .map(|bot_m| top_rank(&bot_m.roles))
            .unwrap_or((i16::MIN, std::cmp::Reverse(u64::MAX)));

        let mut revert_targets = Vec::new();
        let mut roleless_targets = Vec::new();

        for member in guild.members.iter() {
            if member.user.bot() || member.user.id == guild.owner_id || member.pending() {
                continue;
            }
            if top_rank(&member.roles) >= bot_top_rank {
                continue;
            }

            let has_member = member.roles.contains(&member_role);

            // Catch truly roleless members stranded after joining during bot downtime
            // (never overwrite members holding other roles like Muted, VIP, or Staff).
            if member.roles.is_empty() {
                roleless_targets.push((member.user.id, member.display_name().to_string()));
                continue;
            }

            if !has_member {
                continue;
            }

            let effective_name = member
                .nick
                .as_deref()
                .or(member.user.global_name.as_deref());
            let has_pronouns = effective_name.is_some_and(|n| matches_pronoun_policy(n, &re));
            if !has_pronouns {
                let has_nit = new_in_town_role.is_some_and(|nit| member.roles.contains(&nit));
                revert_targets.push((member.user.id, member.display_name().to_string(), has_nit));
            }
        }

        EnforcementSweep {
            guild_name: guild.name.to_string(),
            revert_targets,
            roleless_targets,
        }
    });

    let Some(sweep) = sweep else {
        return false;
    };

    // Sweep 1: Rescue truly roleless members who joined during bot downtime.
    for (user_id, display_name) in sweep.roleless_targets {
        if let Err(err) = http
            .add_member_role(
                guild_id,
                user_id,
                unapproved_role,
                Some("Assigned unapproved role during onboarding sweep."),
            )
            .await
        {
            warn!(user = %display_name, error = %err, "Failed to assign unapproved role to roleless member");
        } else {
            info!(user = %display_name, "Assigned unapproved role to member missed during downtime");
            if let Some(wr_id) = state.config.approval_waiting_room_channel_id {
                let card = container(
                    Color::from_rgb(88, 101, 242),
                    vec![
                        text(format!(
                            "### 👋 Welcome, <@{}>!\nPick your pronouns below (or run `/pronouns`) to unlock the rest of the server.",
                            user_id.get()
                        )),
                        divider(),
                        CreateContainerComponent::ActionRow(pronoun_buttons_row()),
                    ],
                );
                let _ = ChannelId::new(wr_id)
                    .widen()
                    .send_message(
                        http,
                        v2_channel_message(
                            vec![card],
                            CreateAllowedMentions::new().users(vec![user_id]),
                        ),
                    )
                    .await;
            }
        }
    }

    if !sweep.revert_targets.is_empty() {
        info!(
            count = sweep.revert_targets.len(),
            "Enforcing pronoun policy on members missing pronouns"
        );
    }

    let waiting_room_mention = state
        .config
        .approval_waiting_room_channel_id
        .map(|cid| format!("<#{cid}>"))
        .unwrap_or_else(|| "the waiting room".to_string());

    // Sweep 2: Revert approved members whose nickname no longer includes pronouns.
    for (user_id, display_name, has_nit) in sweep.revert_targets {
        if let Err(err) = http
            .add_member_role(
                guild_id,
                user_id,
                unapproved_role,
                Some("Pronoun policy enforcement."),
            )
            .await
        {
            warn!(user = %display_name, error = %err, "Skipping pronoun revert (could not assign unapproved role)");
            continue;
        }

        if let Err(err) = http
            .remove_member_role(
                guild_id,
                user_id,
                member_role,
                Some("Pronoun policy enforcement."),
            )
            .await
        {
            warn!(user = %display_name, error = %err, "Failed to remove member role during pronoun revert");
            continue;
        }

        if has_nit && let Some(nit_role) = new_in_town_role {
            let _ = http
                .remove_member_role(
                    guild_id,
                    user_id,
                    nit_role,
                    Some("Pronoun policy enforcement."),
                )
                .await;
        }

        let _ =
            db::levels::set_user_approved(&state.pool, user_id.get(), guild_id.get(), false).await;
        let revert_reason = if has_nit {
            "Reverted to Unapproved: nickname missing pronouns [had_new_in_town]"
        } else {
            "Reverted to Unapproved: nickname missing pronouns"
        };
        let _ = db::moderation::record_action(
            &state.pool,
            guild_id.get(),
            "pronoun_revert",
            Some(user_id.get()),
            None,
            bot_user_id.get(),
            revert_reason,
        )
        .await;

        let dm_card = vec![container(
            Color::ORANGE,
            vec![
                text(format!(
                    "## 👋 Quick Pronoun Check\nHey there! Looks like your nickname on **{}** doesn't have pronouns anymore, so your access is paused for now.",
                    sweep.guild_name
                )),
                divider(),
                text(format!(
                    "Head over to {waiting_room_mention} and tap a pronoun button (or run `/pronouns`) to hop right back in!"
                )),
            ],
        )];
        let dm_sent = match user_id.create_dm_channel(http).await {
            Ok(dm) => dm
                .id
                .widen()
                .send_message(
                    http,
                    v2_channel_message(dm_card, CreateAllowedMentions::new()),
                )
                .await
                .is_ok(),
            Err(_) => false,
        };

        // Fallback to waiting-room ping if member has DMs disabled so they aren't silently locked out.
        if !dm_sent && let Some(wr_id) = state.config.approval_waiting_room_channel_id {
            let card = container(
                Color::ORANGE,
                vec![
                    text(format!(
                        "### 👋 Quick Pronoun Check, <@{}>\nLooks like your nickname is missing pronouns, so your server access is paused for now. Pick a button below (or run `/pronouns`) to hop right back in!",
                        user_id.get()
                    )),
                    divider(),
                    CreateContainerComponent::ActionRow(pronoun_buttons_row()),
                ],
            );
            let _ = ChannelId::new(wr_id)
                .widen()
                .send_message(
                    http,
                    v2_channel_message(
                        vec![card],
                        CreateAllowedMentions::new().users(vec![user_id]),
                    ),
                )
                .await;
        }

        let mod_card = ModLogCard::new("🔄 Missing Pronouns (Reverted)", Color::ORANGE)
            .summary("Nickname was missing pronouns, so they were moved back to Unapproved.")
            .field("Member", format!("{display_name} (<@{}>)", user_id.get()))
            .field(
                "Notification",
                if dm_sent {
                    "DM sent"
                } else {
                    "DMs closed (pinged in waiting room)"
                },
            );
        send_mod_log_v2(http, state, guild_id, mod_card).await;
    }

    true
}

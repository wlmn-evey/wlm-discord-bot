use std::collections::HashMap;
use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, CreateContainerComponent, GuildId, RoleId, UserId,
};
use tracing::{info, warn};

use crate::bot::moderation::{ModLogCard, send_mod_log_v2};
use crate::bot::ui::{container, divider, text, v2_channel_message};
use crate::db;
use crate::db::guilds::ResolvedGuildConfig;
use crate::state::AppState;

use super::pronouns::{matches_pronoun_policy, pronoun_buttons_row, resolve_pronoun_config};
use super::reconcile::{
    is_member_at_or_above_bot, member_top_role_rank, reconcile_missed_joins_once,
};

const JOB_ENFORCE_PRONOUNS: &str = "enforce_pronouns";

/// Periodically verify approved members still display pronouns and catch any missed downtime joins.
/// Uses persistent `scheduled_job_runs` so restarts do not starve the hourly cadence, and reads the
/// live `DiscordHandle` on each tick so gateway reconnects never use a stale cache.
pub fn spawn_enforce_pronouns_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        // Brief initial delay so guild member chunking completes first.
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(45)) => {}
        }

        // Check every 10 minutes whether the hourly run is due (created AFTER startup sleep so
        // the immediate t=0 tick never causes a startup double-sweep).
        let mut interval = tokio::time::interval(Duration::from_secs(600));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        interval.tick().await;

        loop {
            if let Some(handle) = state.discord_handle().await {
                for gid in state.active_guild_ids().await {
                    if state.shutdown.is_cancelled() {
                        break;
                    }
                    let gcfg = state.guild_config(gid).await;
                    if !gcfg.approval_ready() {
                        continue;
                    }
                    if db::jobs::is_due(
                        &state.pool,
                        gid,
                        JOB_ENFORCE_PRONOUNS,
                        chrono::Duration::hours(1),
                    )
                    .await
                    .unwrap_or(false)
                        && run_pronoun_enforcement_once(
                            &handle.http,
                            &handle.cache,
                            &state,
                            GuildId::new(gid),
                            &gcfg,
                        )
                        .await
                    {
                        let _ = db::jobs::record_run(&state.pool, gid, JOB_ENFORCE_PRONOUNS).await;
                    }
                }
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
    guild_id: GuildId,
    gcfg: &ResolvedGuildConfig,
) -> bool {
    if !gcfg.approval_ready() {
        return false;
    }
    let (Some(member_role_raw), Some(unapproved_role_raw)) = (
        gcfg.approval_member_role_id,
        gcfg.approval_unapproved_role_id,
    ) else {
        return false;
    };

    let gid = guild_id.get();
    let member_role = RoleId::new(member_role_raw);
    let unapproved_role = RoleId::new(unapproved_role_raw);
    let new_in_town_role = gcfg.welcome_new_in_town_role_id.map(RoleId::new);
    let bot_user_id = cache.current_user().id;
    let (re, _) = resolve_pronoun_config(state, guild_id).await;

    // Reconcile any missed downtime joins before checking approved members for missing pronouns.
    let _ = reconcile_missed_joins_once(http, cache, state, guild_id, "hourly_enforcement", false)
        .await;

    struct EnforcementSweep {
        guild_name: String,
        revert_targets: Vec<(UserId, String, bool)>, // (uid, display_name, has_new_in_town)
    }

    let sweep: Option<EnforcementSweep> = cache.guild(guild_id).and_then(|guild| {
        let role_positions: HashMap<RoleId, i16> =
            guild.roles.iter().map(|r| (r.id, r.position)).collect();
        let bot_is_owner = bot_user_id == guild.owner_id;
        let bot_top_rank = guild
            .members
            .get(&bot_user_id)
            .and_then(|bot_m| member_top_role_rank(&bot_m.roles, &role_positions));

        // Do not mark the hourly enforcement run complete before the bot's own member/roles load.
        if !bot_is_owner && bot_top_rank.is_none() {
            return None;
        }

        let mut revert_targets = Vec::new();

        for member in guild.members.iter() {
            if member.user.bot() || member.user.id == guild.owner_id || member.pending() {
                continue;
            }
            let member_rank = member_top_role_rank(&member.roles, &role_positions);
            if is_member_at_or_above_bot(member_rank, bot_top_rank, bot_is_owner) {
                continue;
            }

            if !member.roles.contains(&member_role) {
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

        Some(EnforcementSweep {
            guild_name: guild.name.to_string(),
            revert_targets,
        })
    });

    let Some(sweep) = sweep else {
        return false;
    };

    if !sweep.revert_targets.is_empty() {
        info!(
            guild_id = gid,
            count = sweep.revert_targets.len(),
            "Enforcing pronoun policy on members missing pronouns"
        );
    }

    let waiting_room_mention = gcfg
        .approval_waiting_room_channel_id
        .map(|cid| format!("<#{cid}>"))
        .unwrap_or_else(|| "the waiting room".to_string());

    // Sweep 2: Revert approved members whose nickname no longer includes pronouns.
    for (user_id, cached_display_name, _cached_has_nit) in sweep.revert_targets {
        if state.shutdown.is_cancelled() {
            return false;
        }
        if state.approvals_in_flight.contains(&(gid, user_id.get()))
            || state.onboarding_in_flight.contains(&(gid, user_id.get()))
        {
            continue;
        }

        // REST-verify live member state before reverting so stale cache snapshots never revert
        // someone who just added pronouns, was promoted, or already left the server.
        let live_member = match guild_id.member(http, user_id).await {
            Ok(m) => m,
            Err(serenity::Error::Http(http_err))
                if http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
            {
                continue;
            }
            Err(err) => {
                warn!(
                    guild_id = gid,
                    user = %cached_display_name,
                    error = %err,
                    "Skipping pronoun revert: failed to REST-verify live member state"
                );
                continue;
            }
        };

        if live_member.user.bot()
            || live_member.pending()
            || !live_member.roles.contains(&member_role)
        {
            continue;
        }

        let still_below_bot = cache.guild(guild_id).is_some_and(|guild| {
            if live_member.user.id == guild.owner_id {
                return false;
            }
            let role_positions: HashMap<RoleId, i16> =
                guild.roles.iter().map(|r| (r.id, r.position)).collect();
            let bot_is_owner = bot_user_id == guild.owner_id;
            let bot_top_rank = guild
                .members
                .get(&bot_user_id)
                .and_then(|bot_m| member_top_role_rank(&bot_m.roles, &role_positions));
            let live_rank = member_top_role_rank(&live_member.roles, &role_positions);
            !is_member_at_or_above_bot(live_rank, bot_top_rank, bot_is_owner)
        });
        if !still_below_bot {
            continue;
        }

        let live_effective_name = live_member
            .nick
            .as_deref()
            .or(live_member.user.global_name.as_deref());
        if live_effective_name.is_some_and(|n| matches_pronoun_policy(n, &re)) {
            continue;
        }

        if state.approvals_in_flight.contains(&(gid, user_id.get()))
            || state.onboarding_in_flight.contains(&(gid, user_id.get()))
        {
            continue;
        }

        let display_name = live_member.display_name().to_string();
        let has_nit = new_in_town_role.is_some_and(|nit| live_member.roles.contains(&nit));
        let already_had_unapproved = live_member.roles.contains(&unapproved_role);

        if !already_had_unapproved
            && let Err(err) = http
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
            warn!(user = %display_name, error = %err, "Failed to remove member role during pronoun revert; rolling back unapproved role");
            if !already_had_unapproved
                && let Err(rb_err) = http
                    .remove_member_role(
                        guild_id,
                        user_id,
                        unapproved_role,
                        Some("Rollback pronoun revert after member role removal failed."),
                    )
                    .await
            {
                warn!(
                    guild_id = gid,
                    user = %display_name,
                    error = %rb_err,
                    "Failed to roll back unapproved role after member role removal failure"
                );
            }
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
        let _ = db::admin_audit::record(
            &state.pool,
            db::admin_audit::AuditEntry::new(
                guild_id.get(),
                db::admin_audit::AuditCategory::Onboarding,
                "onboarding.pronoun_reverted",
                "Automatically reverted member to Unapproved (missing pronouns)",
            )
            .system_actor()
            .target_member(user_id.get(), &display_name)
            .details(serde_json::json!({
                "had_new_in_town": has_nit,
                "automatic": true,
            })),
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
        if !dm_sent
            && let Some(wr_id) = gcfg.approval_waiting_room_channel_id
            && crate::bot::channel_belongs_to_guild(cache, gid, wr_id)
        {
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
            if let Ok(sent) = ChannelId::new(wr_id)
                .widen()
                .send_message(
                    http,
                    v2_channel_message(
                        vec![card],
                        CreateAllowedMentions::new().users(vec![user_id]),
                    ),
                )
                .await
            {
                let greeting_key = (gid, user_id.get());
                if let Some((_, (old_ch, old_msg, _))) =
                    state.waiting_room_greetings.remove(&greeting_key)
                {
                    let _ = ChannelId::new(old_ch)
                        .widen()
                        .delete_message(
                            http,
                            serenity::MessageId::new(old_msg),
                            Some("Replacing older waiting room greeting."),
                        )
                        .await;
                }
                state.record_waiting_room_greeting(
                    gid,
                    user_id.get(),
                    wr_id,
                    sent.id.get(),
                    std::time::Instant::now(),
                );
            }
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

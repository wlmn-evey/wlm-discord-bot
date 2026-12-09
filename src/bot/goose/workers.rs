use std::time::Duration;

use chrono::Utc;
use futures_util::stream::{self, StreamExt};
use poise::serenity_prelude as serenity;
use rand::Rng;
use serenity::{ChannelId, GuildId, UserId};
use tracing::{error, info, warn};

use crate::bot::tomato_game::apply_splatted_status;
use crate::db;
use crate::db::goose::{
    GOOSE_BLESSING_FALLBACK_COINS, GOOSE_BLESSING_XP_AWARD, GooseAmmoType, GooseRampageRow,
    GooseRandomActionType, GooseSettingsRow, MAX_END_RAMPAGE_FAILURES, pick_goose_action,
};
use crate::db::guilds::ResolvedGuildConfig;
use crate::serde_snowflake::from_db_id;
use crate::state::{AppState, DiscordHandle};

use super::effects::{
    award_goose_xp_or_coins, cleanup_and_delete_rampage_webhook, format_ammo_gift_detail,
    post_chaos_action, post_degraded_gazette, post_gazette,
};

pub const JOB_GOOSE_RAMPAGE: &str = "goose_rampage";
pub const JOB_GOOSE_ARSENAL_CLEANUP: &str = "goose_arsenal_cleanup";

const RAMPAGE_TICK_INTERVAL: Duration = Duration::from_secs(60);
const ARSENAL_CLEANUP_INTERVAL: Duration = Duration::from_secs(30 * 60);
const GOOSE_TICK_GUILD_CONCURRENCY: usize = 4;

/// Background worker ticking every 60 seconds to execute scheduled Goose chaos actions and
/// finalize expired rampages (with 5-attempt self-healing recovery).
pub fn spawn_goose_rampage_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        let mut ticker = tokio::time::interval(RAMPAGE_TICK_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await;

        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = ticker.tick() => {
                    run_goose_rampage_tick(&state).await;
                }
            }
        }
    });
}

/// Sweep and delete any orphaned temporary Goose webhooks whose parent rampage already ended
/// (e.g. force-ended while Discord was offline or where Discord webhook deletion transiently failed).
pub async fn sweep_orphaned_goose_webhooks(state: &AppState) -> usize {
    let Some(discord) = state.discord_handle().await else {
        return 0;
    };
    let orphans = match db::goose::rampage::list_orphaned_ended_rampage_webhooks(&state.pool).await
    {
        Ok(list) => list,
        Err(err) => {
            warn!(error = %err, "Failed to query orphaned Goose rampage webhooks");
            return 0;
        }
    };
    let mut cleaned = 0usize;
    for wh in orphans {
        if state.shutdown.is_cancelled() {
            break;
        }
        if cleanup_and_delete_rampage_webhook(&discord.http, &state.pool, Some(wh)).await {
            cleaned += 1;
        }
    }
    if cleaned > 0 {
        info!(cleaned, "Cleaned up orphaned ended-rampage Goose webhooks");
    }
    cleaned
}

/// Background worker running every 30 minutes to purge expired 72-hour Goose Ammo rows and
/// sweep any orphaned temporary webhooks from ended rampages.
pub fn spawn_goose_arsenal_cleanup_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        let mut ticker = tokio::time::interval(ARSENAL_CLEANUP_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await;

        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = ticker.tick() => {
                    match db::goose::cleanup_expired_arsenal(&state.pool, Utc::now()).await {
                        Ok(removed) if removed > 0 => {
                            info!(removed, "Cleaned up expired Goose arsenal items");
                        }
                        Ok(_) => {}
                        Err(err) => {
                            warn!(error = %err, "Failed to clean up expired Goose arsenal items");
                        }
                    }
                    sweep_orphaned_goose_webhooks(&state).await;
                    for gid in state.active_guild_ids().await {
                        if state.shutdown.is_cancelled() {
                            break;
                        }
                        let _ = db::jobs::record_run(&state.pool, gid, JOB_GOOSE_ARSENAL_CLEANUP).await;
                    }
                }
            }
        }
    });
}

pub async fn run_goose_rampage_tick(state: &AppState) {
    let Some(discord) = state.discord_handle().await else {
        return;
    };

    let guild_ids = state.active_guild_ids().await;
    let discord_ref = &discord;
    stream::iter(guild_ids)
        .for_each_concurrent(GOOSE_TICK_GUILD_CONCURRENCY, |guild_id| async move {
            if state.shutdown.is_cancelled() {
                return;
            }
            run_goose_rampage_tick_for_guild(state, discord_ref, guild_id).await;
        })
        .await;
}

/// Returns `true` when automated Goose rampage worker ticks may execute for a guild.
/// Suppressed during Rehearsal Mode to prevent unprompted public chaos actions or Gazette posts.
pub fn should_run_goose_worker_for_guild(gcfg: &ResolvedGuildConfig) -> bool {
    !gcfg.rehearsal_mode
}

async fn run_goose_rampage_tick_for_guild(
    state: &AppState,
    discord: &DiscordHandle,
    guild_id: u64,
) {
    let gcfg = state.guild_config(guild_id).await;
    if !should_run_goose_worker_for_guild(&gcfg) {
        return;
    }

    let lock = state.goose_lifecycle_lock_for(guild_id);
    let _guard = lock.lock().await;
    let _ = db::jobs::record_run(&state.pool, guild_id, JOB_GOOSE_RAMPAGE).await;

    let settings = match db::goose::get_settings(&state.pool, guild_id).await {
        Ok(s) => s,
        Err(err) => {
            warn!(guild_id, error = %err, "Failed to load goose settings in rampage worker");
            return;
        }
    };

    let active = match db::goose::get_active_rampage(&state.pool, guild_id).await {
        Ok(Some(r)) => r,
        Ok(None) => return,
        Err(err) => {
            warn!(guild_id, error = %err, "Failed to check active goose rampage");
            return;
        }
    };

    // Always finalize expired active rampages even when settings.enabled == false so pausing
    // Goose never leaves an active rampage wedged or leaks its temporary Discord webhook.
    let now = Utc::now();
    if active.is_expired(now) {
        handle_expired_rampage(state, discord, guild_id, &active, &settings).await;
        return;
    }

    if !settings.enabled {
        return;
    }

    if !active.is_action_due(now) {
        return;
    }

    execute_scheduled_random_action(state, discord, guild_id, &active, &settings).await;
}

async fn handle_expired_rampage(
    state: &AppState,
    discord: &DiscordHandle,
    guild_id: u64,
    active: &GooseRampageRow,
    settings: &GooseSettingsRow,
) {
    let now = Utc::now();
    match db::goose::finalize_rampage(&state.pool, guild_id, "expired", now).await {
        Ok((gazette, webhook)) => {
            state.invalidate_goose_active_rampage(guild_id);
            award_crew_ammo_drops(
                state,
                guild_id,
                &gazette.goose_crew_member_ids,
                gazette.rampage.id,
                settings.ammo_expiry_hours,
                now,
            )
            .await;

            let configured_ch = settings.channel_id.and_then(from_db_id).map(|n| n.get());
            post_gazette(
                &discord.http,
                state,
                &gazette,
                configured_ch,
                settings.ammo_expiry_hours,
            )
            .await;
            cleanup_and_delete_rampage_webhook(&discord.http, &state.pool, webhook).await;
            info!(
                guild_id,
                rampage_id = gazette.rampage.id,
                goose_name = %gazette.rampage.goose_name,
                "Goose rampage ended and Gazette posted"
            );
        }
        Err(db::goose::GooseError::NotFound(_)) => {
            // Already ended by force-end or another path — self-healing no-op.
        }
        Err(err) => {
            error!(
                guild_id,
                rampage_id = active.id,
                goose_name = %active.goose_name,
                error = %err,
                "Failed to finalize expired Goose rampage"
            );
            let failures = db::goose::increment_end_failure(&state.pool, active.id)
                .await
                .unwrap_or(active.end_failure_count + 1);
            if failures >= MAX_END_RAMPAGE_FAILURES {
                error!(
                    guild_id,
                    rampage_id = active.id,
                    failures,
                    "Max Goose endRampage failures reached — force-clearing rampage and posting degraded Gazette"
                );
                let webhook = db::goose::force_clear_stuck_rampage(
                    &state.pool,
                    guild_id,
                    active.id,
                    Utc::now(),
                )
                .await
                .ok()
                .flatten();
                state.invalidate_goose_active_rampage(guild_id);

                cleanup_and_delete_rampage_webhook(&discord.http, &state.pool, webhook).await;
                let ch_u64 = settings
                    .channel_id
                    .and_then(from_db_id)
                    .or_else(|| active.channel_id.and_then(from_db_id))
                    .map(|n| n.get());
                if let Some(cid) = ch_u64
                    && crate::bot::verify_channel_belongs_to_guild(
                        &discord.http,
                        Some(&discord.cache),
                        guild_id,
                        cid,
                    )
                    .await
                {
                    post_degraded_gazette(
                        &discord.http,
                        ChannelId::new(cid),
                        &active.goose_name,
                        failures,
                    )
                    .await;
                }
            }
        }
    }
}

/// Filter candidate user IDs to non-bot members currently present in the guild's live Serenity
/// cache (`GAME-08 / CHAOS-13`). Fails closed (returns empty) if the guild is not cached so
/// departed or banned feeders are never targeted by random Goose actions.
pub fn filter_cached_guild_members(
    cache: &serenity::Cache,
    guild_id: u64,
    candidates: &[u64],
) -> Vec<u64> {
    let Some(guild) = cache.guild(GuildId::new(guild_id)) else {
        return Vec::new();
    };
    candidates
        .iter()
        .copied()
        .filter(|&uid| {
            guild
                .members
                .get(&UserId::new(uid))
                .is_some_and(|m| !m.user.bot())
        })
        .collect()
}

/// Grant 72h random special ammo drops to all non-opted-out members of the Goose Crew
/// (restricting Basil-Only cozy players to non-offensive ammo and skipping departed/banned
/// members when the guild member cache is available).
pub async fn award_crew_ammo_drops(
    state: &AppState,
    guild_id: u64,
    crew_member_ids: &[u64],
    rampage_id: i64,
    expiry_hours: i64,
    now: chrono::DateTime<Utc>,
) {
    let eligible_ids: Vec<u64> = match state.discord_handle().await {
        Some(discord) if discord.cache.guild(GuildId::new(guild_id)).is_some() => {
            filter_cached_guild_members(&discord.cache, guild_id, crew_member_ids)
        }
        _ => crew_member_ids.to_vec(),
    };
    let scope_key = state.tomato_scope_key(guild_id).await;
    for uid in eligible_ids {
        if state
            .is_privacy_restricted(guild_id, uid, "game_participation")
            .await
        {
            continue;
        }
        let tomato_stats = match db::tomato::get_stats(&state.pool, &scope_key, uid).await {
            Ok(s) => s,
            Err(_) => continue,
        };
        if tomato_stats.as_ref().is_some_and(|s| s.opted_out) {
            continue;
        }
        let allowed_pool: &[GooseAmmoType] = if tomato_stats.as_ref().is_some_and(|s| s.basil_only)
        {
            &GooseAmmoType::NON_OFFENSIVE
        } else {
            &GooseAmmoType::ALL
        };
        if let Err(err) = db::goose::grant_random_ammo_from_pool(
            &state.pool,
            guild_id,
            uid,
            allowed_pool,
            Some(rampage_id),
            expiry_hours,
            now,
        )
        .await
        {
            warn!(user_id = uid, rampage_id, error = %err, "Failed to award Goose Crew ammo drop");
        }
    }
}

/// Resolve an eligible target `(user_id, is_basil_only)` for a random Goose action, enforcing
/// live guild membership (`GAME-08 / CHAOS-13`), fail-closed GDPR privacy, Tomato Game opt-outs,
/// and Basil-Only splat shielding. Returns `None` if no eligible candidate exists (caller
/// downgrades the action cleanly to a cosmetic `honk`).
async fn resolve_random_action_target(
    state: &AppState,
    cache: &serenity::Cache,
    guild_id: u64,
    rampage_id: i64,
    action_type: GooseRandomActionType,
    now: chrono::DateTime<Utc>,
) -> Option<(u64, bool)> {
    if action_type == GooseRandomActionType::Honk {
        return None;
    }

    let raw_candidates =
        db::goose::list_recent_activity_candidates(&state.pool, guild_id, rampage_id, now)
            .await
            .unwrap_or_default();
    let candidates = filter_cached_guild_members(cache, guild_id, &raw_candidates);
    if candidates.is_empty() {
        return None;
    }

    let scope_key = state.tomato_scope_key(guild_id).await;
    let mut eligible = Vec::new();
    for uid in candidates {
        if state
            .is_privacy_restricted(guild_id, uid, "game_participation")
            .await
        {
            continue;
        }
        let tomato_stats = match db::tomato::get_stats(&state.pool, &scope_key, uid).await {
            Ok(s) => s,
            Err(_) => continue, // Fail-closed on DB error so opted-out/cozy players aren't hit
        };
        if tomato_stats.as_ref().is_some_and(|s| s.opted_out) {
            continue;
        }
        let is_basil_only = tomato_stats.as_ref().is_some_and(|s| s.basil_only);
        if action_type == GooseRandomActionType::Splat && is_basil_only {
            continue;
        }
        eligible.push((uid, is_basil_only));
    }

    if eligible.is_empty() {
        return None;
    }

    let mut rng = rand::rng();
    let idx = rng.random_range(0..eligible.len());
    Some(eligible[idx])
}

async fn execute_scheduled_random_action(
    state: &AppState,
    discord: &DiscordHandle,
    guild_id: u64,
    active: &GooseRampageRow,
    settings: &GooseSettingsRow,
) {
    let now = Utc::now();
    let (action_roll, interval_roll) = {
        let mut rng = rand::rng();
        (rng.random::<f64>(), rng.random::<f64>())
    };

    let chaos = active.parsed_chaos_level();
    let picked = pick_goose_action(chaos, action_roll);
    let resolved_target =
        resolve_random_action_target(state, &discord.cache, guild_id, active.id, picked, now).await;
    let target_id = resolved_target.map(|(uid, _)| uid);
    let target_is_basil_only = resolved_target.is_some_and(|(_, basil)| basil);
    let resolved_type = if picked != GooseRandomActionType::Honk && target_id.is_none() {
        GooseRandomActionType::Honk
    } else {
        picked
    };

    let post_channel = active
        .watch_thread_id
        .or(active.channel_id)
        .and_then(from_db_id)
        .map(|n| n.get());

    // Record the action and advance `next_action_at` BEFORE applying mechanical side effects so a
    // DB failure never duplicates XP, ammo, or splats on the next tick.
    let (action, updated_rampage) = match db::goose::record_random_action(
        &state.pool,
        guild_id,
        active.id,
        resolved_type,
        target_id,
        post_channel,
        serde_json::json!({}),
        settings,
        now,
        interval_roll,
    )
    .await
    {
        Ok(pair) => pair,
        Err(err) => {
            warn!(
                guild_id,
                rampage_id = active.id,
                error = %err,
                "Failed to schedule Goose chaos action before applying effects"
            );
            return;
        }
    };

    let gid = GuildId::new(guild_id);

    // Apply mechanical effect & build descriptive detail for both DB ledger and Discord message.
    let (detail_json, detail_note) = match (resolved_type, target_id) {
        (GooseRandomActionType::Splat, Some(uid)) => {
            let splat_until =
                apply_splatted_status(&discord.http, &discord.cache, state, gid, UserId::new(uid))
                    .await
                    .ok()
                    .flatten();
            let note = splat_until
                .map(|until| {
                    format!("🍅 Now SPLATTED (fades <t:{until}:R> · friends can wipe clean with `/basil`!)")
                })
                .unwrap_or_default();
            (
                serde_json::json!({
                    "splatted_role_applied": splat_until.is_some(),
                }),
                note,
            )
        }
        (GooseRandomActionType::Gift, Some(uid)) => {
            let allowed_pool: &[GooseAmmoType] = if target_is_basil_only {
                &GooseAmmoType::NON_OFFENSIVE
            } else {
                &GooseAmmoType::ALL
            };
            match db::goose::grant_random_ammo_from_pool(
                &state.pool,
                guild_id,
                uid,
                allowed_pool,
                Some(active.id),
                settings.ammo_expiry_hours,
                now,
            )
            .await
            {
                Ok((ammo, qty, _)) => (
                    serde_json::json!({
                        "ammo_type": ammo.as_str(),
                        "ammo_name": ammo.display_name(),
                        "quantity": qty,
                    }),
                    format_ammo_gift_detail(ammo, qty),
                ),
                Err(err) => {
                    warn!(user_id = uid, error = %err, "Failed to grant Goose random Gift ammo");
                    (
                        serde_json::json!({ "gift_error": true }),
                        "a mysterious goose trinket".to_string(),
                    )
                }
            }
        }
        (GooseRandomActionType::Blessing, Some(uid)) => {
            let outcome = award_goose_xp_or_coins(
                &discord.http,
                &discord.cache,
                state,
                gid,
                UserId::new(uid),
                GOOSE_BLESSING_XP_AWARD,
                GOOSE_BLESSING_FALLBACK_COINS,
            )
            .await;
            (
                serde_json::json!({
                    "xp_awarded": outcome.xp_awarded,
                    "coins_awarded": outcome.coins_awarded,
                    "reward_error": outcome.failed,
                    "summary": outcome.display_text,
                }),
                outcome.display_text,
            )
        }
        _ => (serde_json::json!({}), String::new()),
    };

    if let Err(err) = db::goose::update_action_detail(&state.pool, action.id, detail_json).await {
        warn!(
            guild_id,
            action_id = action.id,
            error = %err,
            "Failed to persist settled Goose action detail"
        );
    }

    post_chaos_action(
        &discord.http,
        state,
        &updated_rampage,
        resolved_type,
        target_id,
        &detail_note,
    )
    .await;
    info!(
        guild_id,
        rampage_id = updated_rampage.id,
        action = resolved_type.as_str(),
        target_id,
        total_actions = updated_rampage.total_actions,
        "Executed scheduled Goose chaos action"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bot::goose::should_trigger_natural_goose_spawn;

    #[test]
    fn rehearsal_mode_suppresses_goose_workers_and_natural_spawns() {
        let mut gcfg = ResolvedGuildConfig {
            rehearsal_mode: false,
            ..Default::default()
        };
        assert!(should_run_goose_worker_for_guild(&gcfg));
        assert!(should_trigger_natural_goose_spawn(&gcfg, true, 0.25));

        gcfg.rehearsal_mode = true;
        assert!(!should_run_goose_worker_for_guild(&gcfg));
        assert!(!should_trigger_natural_goose_spawn(&gcfg, true, 1.0));
    }
}

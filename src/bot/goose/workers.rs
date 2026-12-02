use std::time::Duration;

use chrono::Utc;
use poise::serenity_prelude as serenity;
use rand::Rng;
use serenity::{ChannelId, GuildId, UserId};
use tracing::{error, info, warn};

use crate::bot::tomato_game::apply_splatted_status;
use crate::db;
use crate::db::goose::{
    GOOSE_BLESSING_FALLBACK_COINS, GOOSE_BLESSING_XP_AWARD, GooseRampageRow, GooseRandomActionType,
    GooseSettingsRow, MAX_END_RAMPAGE_FAILURES, pick_goose_action,
};
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::effects::{
    award_goose_xp_or_coins, cleanup_webhook_best_effort, format_ammo_gift_detail,
    post_chaos_action, post_degraded_gazette, post_gazette,
};

pub const JOB_GOOSE_RAMPAGE: &str = "goose_rampage";
pub const JOB_GOOSE_ARSENAL_CLEANUP: &str = "goose_arsenal_cleanup";

const RAMPAGE_TICK_INTERVAL: Duration = Duration::from_secs(60);
const ARSENAL_CLEANUP_INTERVAL: Duration = Duration::from_secs(30 * 60);

/// Background worker ticking every 60 seconds to execute scheduled Goose chaos actions and
/// finalize expired rampages (with 5-attempt self-healing recovery).
pub fn spawn_goose_rampage_task(state: AppState) {
    tokio::spawn(async move {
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

/// Background worker running every 30 minutes to purge expired 72-hour Goose Ammo rows.
pub fn spawn_goose_arsenal_cleanup_task(state: AppState) {
    tokio::spawn(async move {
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
                    let _ = db::jobs::record_run(&state.pool, JOB_GOOSE_ARSENAL_CLEANUP).await;
                }
            }
        }
    });
}

pub async fn run_goose_rampage_tick(state: &AppState) {
    let Some(guild_id) = state.config.guild_id else {
        return;
    };

    let _guard = state.goose_lifecycle_lock.lock().await;
    let _ = db::jobs::record_run(&state.pool, JOB_GOOSE_RAMPAGE).await;

    let settings = match db::goose::get_settings(&state.pool, guild_id).await {
        Ok(s) => s,
        Err(err) => {
            warn!(guild_id, error = %err, "Failed to load goose settings in rampage worker");
            return;
        }
    };
    if !settings.enabled {
        return;
    }

    let active = match db::goose::get_active_rampage(&state.pool, guild_id).await {
        Ok(Some(r)) => r,
        Ok(None) => return,
        Err(err) => {
            warn!(guild_id, error = %err, "Failed to check active goose rampage");
            return;
        }
    };

    let now = Utc::now();
    if active.is_expired(now) {
        handle_expired_rampage(state, guild_id, &active, &settings).await;
        return;
    }

    if !active.is_action_due(now) {
        return;
    }

    execute_scheduled_random_action(state, guild_id, &active, &settings).await;
}

async fn handle_expired_rampage(
    state: &AppState,
    guild_id: u64,
    active: &GooseRampageRow,
    settings: &GooseSettingsRow,
) {
    let now = Utc::now();
    match db::goose::finalize_rampage(&state.pool, guild_id, "expired", now).await {
        Ok((gazette, webhook)) => {
            award_crew_ammo_drops(
                state,
                guild_id,
                &gazette.goose_crew_member_ids,
                gazette.rampage.id,
                settings.ammo_expiry_hours,
                now,
            )
            .await;

            if let Some(handle) = state.discord_handle().await {
                let configured_ch = settings.channel_id.and_then(from_db_id).map(|n| n.get());
                post_gazette(&handle.http, state, &gazette, configured_ch).await;
                cleanup_webhook_best_effort(&handle.http, webhook).await;
            }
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

                if let Some(handle) = state.discord_handle().await {
                    cleanup_webhook_best_effort(&handle.http, webhook).await;
                    let ch_u64 = settings
                        .channel_id
                        .and_then(from_db_id)
                        .or_else(|| active.channel_id.and_then(from_db_id))
                        .map(|n| n.get());
                    if let Some(cid) = ch_u64 {
                        post_degraded_gazette(
                            &handle.http,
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
}

/// Grant 72h random special ammo drops to all non-opted-out members of the Goose Crew.
pub async fn award_crew_ammo_drops(
    state: &AppState,
    guild_id: u64,
    crew_member_ids: &[u64],
    rampage_id: i64,
    expiry_hours: i64,
    now: chrono::DateTime<Utc>,
) {
    for &uid in crew_member_ids {
        if db::privacy::is_restricted_fail_closed(&state.pool, uid, "game_participation").await {
            continue;
        }
        if db::tomato::get_stats(&state.pool, uid)
            .await
            .ok()
            .flatten()
            .is_some_and(|s| s.opted_out)
        {
            continue;
        }
        if let Err(err) = db::goose::grant_random_ammo(
            &state.pool,
            guild_id,
            uid,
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

/// Resolve an eligible target for a random Goose action, enforcing fail-closed GDPR privacy,
/// Tomato Game opt-outs, and Basil-Only splat shielding. Returns `None` if no eligible candidate
/// exists (caller downgrades the action cleanly to a cosmetic `honk`).
async fn resolve_random_action_target(
    state: &AppState,
    guild_id: u64,
    rampage_id: i64,
    action_type: GooseRandomActionType,
    now: chrono::DateTime<Utc>,
) -> Option<u64> {
    if action_type == GooseRandomActionType::Honk {
        return None;
    }

    let candidates =
        db::goose::list_recent_activity_candidates(&state.pool, guild_id, rampage_id, now)
            .await
            .unwrap_or_default();
    if candidates.is_empty() {
        return None;
    }

    let mut eligible = Vec::new();
    for uid in candidates {
        if db::privacy::is_restricted_fail_closed(&state.pool, uid, "game_participation").await {
            continue;
        }
        let tomato_stats = match db::tomato::get_stats(&state.pool, uid).await {
            Ok(s) => s,
            Err(_) => continue, // Fail-closed on DB error so opted-out/cozy players aren't hit
        };
        if tomato_stats.as_ref().is_some_and(|s| s.opted_out) {
            continue;
        }
        if action_type == GooseRandomActionType::Splat
            && tomato_stats.as_ref().is_some_and(|s| s.basil_only)
        {
            continue;
        }
        eligible.push(uid);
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
    let target_id = resolve_random_action_target(state, guild_id, active.id, picked, now).await;
    let resolved_type = if picked != GooseRandomActionType::Honk && target_id.is_none() {
        GooseRandomActionType::Honk
    } else {
        picked
    };

    let discord = state.discord_handle().await;
    let gid = GuildId::new(guild_id);

    // Apply mechanical effect & build descriptive detail for both DB ledger and Discord message.
    let (detail_json, detail_note) = match (resolved_type, target_id) {
        (GooseRandomActionType::Splat, Some(uid)) => {
            let splat_until = if let Some(ref handle) = discord {
                apply_splatted_status(&handle.http, &handle.cache, state, gid, UserId::new(uid))
                    .await
            } else {
                None
            };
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
            match db::goose::grant_random_ammo(
                &state.pool,
                guild_id,
                uid,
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
            let reward_text = if let Some(ref handle) = discord {
                award_goose_xp_or_coins(
                    &handle.http,
                    &handle.cache,
                    state,
                    gid,
                    UserId::new(uid),
                    GOOSE_BLESSING_XP_AWARD,
                    GOOSE_BLESSING_FALLBACK_COINS,
                )
                .await
            } else {
                format!("**+{GOOSE_BLESSING_XP_AWARD} XP**")
            };
            (
                serde_json::json!({
                    "xp_awarded": GOOSE_BLESSING_XP_AWARD,
                    "summary": reward_text,
                }),
                reward_text,
            )
        }
        _ => (serde_json::json!({}), String::new()),
    };

    let post_channel = active
        .watch_thread_id
        .or(active.channel_id)
        .and_then(from_db_id)
        .map(|n| n.get());

    match db::goose::record_random_action(
        &state.pool,
        guild_id,
        active.id,
        resolved_type,
        target_id,
        post_channel,
        detail_json,
        settings,
        now,
        interval_roll,
    )
    .await
    {
        Ok((_action, updated_rampage)) => {
            if let Some(ref handle) = discord {
                post_chaos_action(
                    &handle.http,
                    state,
                    &updated_rampage,
                    resolved_type,
                    target_id,
                    &detail_note,
                )
                .await;
            }
            info!(
                guild_id,
                rampage_id = updated_rampage.id,
                action = resolved_type.as_str(),
                target_id,
                total_actions = updated_rampage.total_actions,
                "Executed scheduled Goose chaos action"
            );
        }
        Err(err) => {
            warn!(
                guild_id,
                rampage_id = active.id,
                error = %err,
                "Failed to persist scheduled Goose chaos action"
            );
        }
    }
}

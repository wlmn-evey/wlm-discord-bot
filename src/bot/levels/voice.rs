use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, Utc};
use poise::serenity_prelude as serenity;
use serenity::{ChannelId, GuildId, UserId, VoiceState};
use tracing::{info, warn};

use crate::db;
use crate::db::xp_ledger::{
    PassiveXpAwardInput, XpRoleMultiplierRow, XpSettingsRow, XpSource, apply_multiplier,
    effective_multiplier_for_roles,
};
use crate::state::{AppState, VoiceXpSession};

use super::exclusions::is_channel_xp_excluded;
use super::reactions::announce_passive_level_up;
use super::rewards::grant_level_rewards_with_handles;

struct VoiceChannelSnapshot {
    afk_channel_id: Option<u64>,
    /// Map of `voice_channel_id -> Vec<(user_id, role_ids)>` for all non-bot members currently connected.
    occupants: HashMap<u64, Vec<(u64, Vec<u64>)>>,
}

fn snapshot_guild_voice(
    cache: &serenity::Cache,
    guild_id: GuildId,
) -> Option<VoiceChannelSnapshot> {
    let guild = cache.guild(guild_id)?;
    let afk_channel_id = guild.afk_metadata.as_ref().map(|m| m.afk_channel_id.get());
    let mut occupants: HashMap<u64, Vec<(u64, Vec<u64>)>> = HashMap::new();

    for vs in guild.voice_states.iter() {
        let Some(ch_id) = vs.channel_id else {
            continue;
        };
        let uid = vs.user_id.get();
        let member_opt = vs
            .member
            .as_ref()
            .or_else(|| guild.members.get(&vs.user_id));
        if member_opt.is_some_and(|m| m.user.bot()) {
            continue;
        }
        let roles: Vec<u64> = member_opt
            .map(|m| m.roles.iter().map(|r| r.get()).collect())
            .unwrap_or_default();
        occupants.entry(ch_id.get()).or_default().push((uid, roles));
    }

    Some(VoiceChannelSnapshot {
        afk_channel_id,
        occupants,
    })
}

/// Remove any in-memory voice session for a departing or banned member without awarding extra intervals.
pub fn clear_voice_session(state: &AppState, guild_id: u64, user_id: u64) {
    state.voice_xp_sessions.remove(&(guild_id, user_id));
}

#[allow(clippy::too_many_arguments)]
async fn settle_session_intervals(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    user_id: u64,
    member_role_ids: &[u64],
    session: &mut VoiceXpSession,
    xp_cfg: &XpSettingsRow,
    guild_settings: Option<&db::settings::GuildSettingsRow>,
    multipliers: &[XpRoleMultiplierRow],
    now: DateTime<Utc>,
) {
    let interval_secs = (xp_cfg.voice_interval_minutes.max(1) * 60) as u64;
    let elapsed_secs = now
        .signed_duration_since(session.started_at_utc)
        .num_seconds()
        .max(0) as u64;
    let total_earned_intervals = elapsed_secs / interval_secs;
    if total_earned_intervals <= session.intervals_awarded {
        return;
    }

    let new_intervals = total_earned_intervals - session.intervals_awarded;
    // Fail-closed GDPR opt-out enforcement
    if state
        .is_privacy_restricted(guild_id.get(), user_id, "xp_tracking")
        .await
    {
        session.intervals_awarded = total_earned_intervals;
        return;
    }

    let excluded_roles = xp_cfg.excluded_roles();
    if member_role_ids
        .iter()
        .any(|rid| excluded_roles.contains(rid))
    {
        session.intervals_awarded = total_earned_intervals;
        return;
    }

    let mult = effective_multiplier_for_roles(multipliers, member_role_ids);
    let base_xp = xp_cfg
        .voice_xp_per_interval
        .saturating_mul(new_intervals as i64);
    let xp_gain = apply_multiplier(base_xp, mult);
    if xp_gain <= 0 {
        session.intervals_awarded = total_earned_intervals;
        return;
    }

    let idem_key = format!(
        "voice:{}:{}:{}:{}",
        guild_id.get(),
        user_id,
        session.started_at_utc.timestamp_millis(),
        total_earned_intervals
    );
    let reason = format!(
        "Voice channel XP ({} interval{})",
        new_intervals,
        if new_intervals == 1 { "" } else { "s" }
    );

    match db::xp_ledger::award_passive_xp(
        &state.pool,
        &PassiveXpAwardInput {
            guild_id: guild_id.get(),
            user_id,
            source: XpSource::Voice,
            amount: xp_gain,
            daily_cap: xp_cfg.voice_daily_cap,
            cooldown_seconds: None,
            reason: &reason,
            idempotency_key: Some(&idem_key),
            now,
        },
    )
    .await
    {
        Ok(outcome) => {
            session.intervals_awarded = total_earned_intervals;
            if outcome.leveled_up() {
                let uid_obj = UserId::new(user_id);
                let unlocked = grant_level_rewards_with_handles(
                    http,
                    cache,
                    guild_id,
                    uid_obj,
                    outcome.old_level,
                    outcome.new_level,
                    state,
                )
                .await;
                announce_passive_level_up(
                    http,
                    cache,
                    guild_id,
                    uid_obj,
                    outcome.new_level,
                    outcome.total_xp,
                    &unlocked,
                    guild_settings,
                    None,
                )
                .await;
            }
        }
        Err(err) => {
            warn!(user_id, error = %err, "Failed to award voice XP");
        }
    }
}

/// Synchronize active eligible voice sessions against live `guild.voice_states`, settling
/// completed intervals for everyone currently eligible or leaving eligibility.
pub async fn reconcile_and_settle_voice_xp(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
) {
    let _guard = state.voice_xp_tick_lock.lock().await;

    let xp_cfg = match db::xp_ledger::get_xp_settings(&state.pool, guild_id.get()).await {
        Ok(cfg) => cfg,
        Err(err) => {
            warn!(guild_id = guild_id.get(), error = %err, "Failed to load XP settings for voice");
            return;
        }
    };
    if !xp_cfg.voice_xp_enabled || xp_cfg.voice_xp_per_interval <= 0 {
        state
            .voice_xp_sessions
            .retain(|(gid, _), _| *gid != guild_id.get());
        return;
    }

    let Some(snapshot) = snapshot_guild_voice(cache, guild_id) else {
        return;
    };
    let guild_settings = db::settings::get_guild_settings(&state.pool, guild_id.get())
        .await
        .ok()
        .flatten();
    let multipliers = db::xp_ledger::list_role_multipliers(&state.pool, guild_id.get())
        .await
        .unwrap_or_default();
    let excluded_roles = xp_cfg.excluded_roles();
    let min_members = xp_cfg.voice_min_channel_members.max(1) as usize;
    let now = Utc::now();

    // Determine currently eligible `(user_id -> (channel_id, role_ids))`
    let mut currently_eligible: HashMap<u64, (u64, Vec<u64>)> = HashMap::new();
    for (ch_id, members) in &snapshot.occupants {
        if snapshot.afk_channel_id == Some(*ch_id) {
            continue;
        }
        if members.len() < min_members {
            continue;
        }
        if is_channel_xp_excluded(
            cache,
            guild_id,
            ChannelId::new(*ch_id).widen(),
            guild_settings.as_ref(),
        ) {
            continue;
        }
        for (uid, roles) in members {
            if roles.iter().any(|rid| excluded_roles.contains(rid)) {
                continue;
            }
            currently_eligible.insert(*uid, (*ch_id, roles.clone()));
        }
    }

    // Collect existing sessions for this guild
    let existing_keys: Vec<(u64, u64)> = state
        .voice_xp_sessions
        .iter()
        .filter(|e| e.key().0 == guild_id.get())
        .map(|e| *e.key())
        .collect();

    let mut visited: HashSet<u64> = HashSet::new();

    for key @ (_, uid) in existing_keys {
        visited.insert(uid);
        let Some((_, mut sess)) = state.voice_xp_sessions.remove(&key) else {
            continue;
        };

        let roles_for_settle: Vec<u64> = currently_eligible
            .get(&uid)
            .map(|(_, r)| r.clone())
            .or_else(|| {
                cache.guild(guild_id).and_then(|g| {
                    g.members
                        .get(&UserId::new(uid))
                        .map(|m| m.roles.iter().map(|r| r.get()).collect())
                })
            })
            .unwrap_or_default();

        match currently_eligible.get(&uid) {
            Some((new_ch, _)) if *new_ch == sess.channel_id => {
                // Still in the same eligible voice channel — settle any newly elapsed intervals and keep running
                settle_session_intervals(
                    http,
                    cache,
                    state,
                    guild_id,
                    uid,
                    &roles_for_settle,
                    &mut sess,
                    &xp_cfg,
                    guild_settings.as_ref(),
                    &multipliers,
                    now,
                )
                .await;
                state.voice_xp_sessions.insert(key, sess);
            }
            Some((new_ch, _)) => {
                // Switched to a different eligible voice channel — settle old session, start fresh session
                settle_session_intervals(
                    http,
                    cache,
                    state,
                    guild_id,
                    uid,
                    &roles_for_settle,
                    &mut sess,
                    &xp_cfg,
                    guild_settings.as_ref(),
                    &multipliers,
                    now,
                )
                .await;
                state.voice_xp_sessions.insert(
                    key,
                    VoiceXpSession {
                        channel_id: *new_ch,
                        started_at_utc: now,
                        intervals_awarded: 0,
                    },
                );
            }
            None => {
                // Left voice, moved to AFK/excluded channel, or channel dropped below min members -> settle & end
                settle_session_intervals(
                    http,
                    cache,
                    state,
                    guild_id,
                    uid,
                    &roles_for_settle,
                    &mut sess,
                    &xp_cfg,
                    guild_settings.as_ref(),
                    &multipliers,
                    now,
                )
                .await;
            }
        }
    }

    // Start new sessions for newly eligible voice members
    for (uid, (ch_id, _)) in currently_eligible {
        if !visited.contains(&uid) {
            state.voice_xp_sessions.insert(
                (guild_id.get(), uid),
                VoiceXpSession {
                    channel_id: ch_id,
                    started_at_utc: now,
                    intervals_awarded: 0,
                },
            );
        }
    }
}

/// Gateway handler for `FullEvent::VoiceStateUpdate`.
pub async fn on_voice_state_update(
    ctx: &serenity::Context,
    old: Option<&VoiceState>,
    new: &VoiceState,
    state: &AppState,
) {
    let Some(guild_id) = new.guild_id.or_else(|| old.and_then(|o| o.guild_id)) else {
        return;
    };
    if !state.is_guild_allowed(guild_id.get()) {
        return;
    }
    let old_ch = old.and_then(|o| o.channel_id);
    if old_ch == new.channel_id {
        // Ignore pure mute/stream/camera toggles when channel membership didn't change.
        return;
    }
    reconcile_and_settle_voice_xp(&ctx.http, &ctx.cache, state, guild_id).await;
}

/// Background 60-second ticker that settles elapsed Voice XP intervals for ongoing voice sessions.
pub fn spawn_voice_xp_tick_task(state: AppState) {
    tokio::spawn(async move {
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(30)) => {}
        }
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping Voice XP tick task");
                    break;
                }
                _ = interval.tick() => {}
            }
            if let Some(handle) = state.discord_handle().await {
                for gid in state.active_guild_ids().await {
                    if state.shutdown.is_cancelled() {
                        break;
                    }
                    reconcile_and_settle_voice_xp(
                        &handle.http,
                        &handle.cache,
                        &state,
                        GuildId::new(gid),
                    )
                    .await;
                }
            }
        }
    });
}

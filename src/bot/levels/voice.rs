use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use dashmap::DashMap;
use futures_util::stream::{self, StreamExt};
use poise::serenity_prelude as serenity;
use serenity::{ChannelId, GuildId, UserId, VoiceState};
use tracing::{info, warn};

use crate::db;
use crate::db::guilds::ResolvedGuildConfig;
use crate::db::xp_ledger::{
    PassiveXpAwardInput, XpRoleMultiplierRow, XpSettingsRow, XpSource, apply_multiplier,
    effective_multiplier_for_roles,
};
use crate::state::{AppState, VoiceXpSession, ensure_bounded_throttled_capacity};

use super::exclusions::is_channel_xp_excluded_for_config;
use super::reactions::announce_passive_level_up;
use super::rewards::{grant_level_rewards_with_handles, preview_level_rewards_with_handles};

const VOICE_XP_GUILD_CONCURRENCY: usize = 4;
const MAX_DEPARTED_SETTLE_RETRY_ATTEMPTS: u8 = 10;
const PENDING_DEPARTED_VOICE_SOFT_PRUNE_THRESHOLD: usize = 1_000;
const PENDING_DEPARTED_VOICE_MAX_ENTRIES: usize = 2_048;
const PENDING_DEPARTED_VOICE_PRUNE_INTERVAL_SECS: u64 = 30;

/// Departed voice session whose final settlement transiently failed in PostgreSQL, frozen at
/// `ended_at_utc` so retries credit only the intervals earned before departure.
#[derive(Debug, Clone)]
struct PendingDepartedVoiceSettlement {
    session: VoiceXpSession,
    ended_at_utc: DateTime<Utc>,
    role_ids: Vec<u64>,
    attempts: u8,
    inserted_at: Instant,
}

static PENDING_DEPARTED_VOICE_SETTLEMENTS: LazyLock<
    DashMap<(u64, u64), PendingDepartedVoiceSettlement>,
> = LazyLock::new(DashMap::new);
static PENDING_DEPARTED_VOICE_LAST_PRUNE: AtomicU64 = AtomicU64::new(0);

/// Queue a departed voice session whose final settlement needs retry (bounded + throttled).
pub fn record_pending_departed_voice_settlement(
    guild_id: u64,
    user_id: u64,
    session: VoiceXpSession,
    ended_at_utc: DateTime<Utc>,
    role_ids: Vec<u64>,
    attempts: u8,
) {
    let key = (guild_id, user_id);
    let now_inst = Instant::now();
    ensure_bounded_throttled_capacity(
        &PENDING_DEPARTED_VOICE_SETTLEMENTS,
        &key,
        &PENDING_DEPARTED_VOICE_LAST_PRUNE,
        PENDING_DEPARTED_VOICE_PRUNE_INTERVAL_SECS,
        PENDING_DEPARTED_VOICE_SOFT_PRUNE_THRESHOLD,
        PENDING_DEPARTED_VOICE_MAX_ENTRIES,
        |v| v.attempts < MAX_DEPARTED_SETTLE_RETRY_ATTEMPTS,
        |v| v.inserted_at,
    );
    PENDING_DEPARTED_VOICE_SETTLEMENTS.insert(
        key,
        PendingDepartedVoiceSettlement {
            session,
            ended_at_utc,
            role_ids,
            attempts,
            inserted_at: now_inst,
        },
    );
}

/// Purge any pending departed voice settlements for a departed guild (`GuildDelete`).
pub fn cleanup_guild_voice_state(guild_id: u64) {
    PENDING_DEPARTED_VOICE_SETTLEMENTS.retain(|(g, _), _| *g != guild_id);
}

/// Count queued departed voice settlements for `guild_id` (used for diagnostics and tests).
pub fn pending_departed_voice_settlement_count(guild_id: u64) -> usize {
    PENDING_DEPARTED_VOICE_SETTLEMENTS
        .iter()
        .filter(|e| e.key().0 == guild_id)
        .count()
}

/// A5: Deafened (`deaf` / `self_deaf`) and Stage-suppressed (`suppress`) members do not earn
/// Voice XP or count toward `voice_min_channel_members` human occupancy; `self_mute` listeners
/// remain eligible so accessibility/lurker listeners can participate in voice hangouts.
fn is_voice_state_ineligible(vs: &VoiceState) -> bool {
    vs.deaf() || vs.self_deaf() || vs.suppress()
}

struct VoiceChannelSnapshot {
    afk_channel_id: Option<u64>,
    /// Map of `voice_channel_id -> Vec<(user_id, role_ids)>` for all cached, eligible non-bot members.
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
        if is_voice_state_ineligible(vs) {
            continue;
        }
        let uid = vs.user_id.get();
        // Prefer live `guild.members` over stale join-time `vs.member` so role multiplier and
        // exclusion updates take effect immediately; fail closed when uncached.
        let Some(member) = guild.members.get(&vs.user_id).or(vs.member.as_ref()) else {
            continue;
        };
        if member.user.bot() {
            continue;
        }
        let roles: Vec<u64> = member.roles.iter().map(|r| r.get()).collect();
        occupants.entry(ch_id.get()).or_default().push((uid, roles));
    }

    Some(VoiceChannelSnapshot {
        afk_channel_id,
        occupants,
    })
}

fn member_still_eligible_in_voice_channel(
    cache: &serenity::Cache,
    guild_id: GuildId,
    user_id: u64,
    expected_channel_id: u64,
) -> bool {
    let uid = UserId::new(user_id);
    let Some(guild) = cache.guild(guild_id) else {
        return false;
    };
    let Some(vs) = guild.voice_states.get(&uid) else {
        return false;
    };
    if vs.channel_id.map(|c| c.get()) != Some(expected_channel_id) || is_voice_state_ineligible(vs)
    {
        return false;
    }
    guild
        .members
        .get(&uid)
        .or(vs.member.as_ref())
        .is_some_and(|m| !m.user.bot())
}

/// Remove any in-memory voice session for a departing or banned member under the guild's voice lock
/// so an in-flight tick can never resurrect a removed session.
pub async fn clear_voice_session(state: &AppState, guild_id: u64, user_id: u64) {
    let lock = state.voice_xp_lock_for(guild_id);
    let _guard = lock.lock().await;
    state.voice_xp_sessions.remove(&(guild_id, user_id));
}

/// Atomically evict BOTH active `voice_xp_sessions` AND queued `PENDING_DEPARTED_VOICE_SETTLEMENTS`
/// for `user_id` while holding `voice_xp_lock_for(gid)` (`CHAOS-11`).
///
/// Pass `Some(guild_id)` for guild-scoped GDPR erasure or `None` for platform-wide erasure so no
/// in-flight voice XP tick or transient retry sweep can resurrect erased XP rows.
pub async fn evict_user_voice_state(state: &AppState, guild_id: Option<u64>, user_id: u64) {
    match guild_id {
        Some(gid) => {
            let lock = state.voice_xp_lock_for(gid);
            let _guard = lock.lock().await;
            state.voice_xp_sessions.remove(&(gid, user_id));
            PENDING_DEPARTED_VOICE_SETTLEMENTS.remove(&(gid, user_id));
        }
        None => {
            let mut gids: Vec<u64> = state
                .voice_xp_sessions
                .iter()
                .filter(|e| e.key().1 == user_id)
                .map(|e| e.key().0)
                .chain(
                    PENDING_DEPARTED_VOICE_SETTLEMENTS
                        .iter()
                        .filter(|e| e.key().1 == user_id)
                        .map(|e| e.key().0),
                )
                .collect();
            gids.extend(state.active_guild_ids().await);
            gids.sort_unstable();
            gids.dedup();
            for gid in gids {
                let lock = state.voice_xp_lock_for(gid);
                let _guard = lock.lock().await;
                state.voice_xp_sessions.remove(&(gid, user_id));
                PENDING_DEPARTED_VOICE_SETTLEMENTS.remove(&(gid, user_id));
            }
        }
    }
}

/// Settle any completed voice XP intervals for `session`.
/// Returns `true` if settlement completed (or nothing was due), or `false` if `award_passive_xp`
/// encountered a transient database error and the unsettled intervals must be retained for retry.
#[allow(clippy::too_many_arguments)]
async fn settle_session_intervals(
    discord: Option<(&Arc<serenity::Http>, &serenity::Cache)>,
    state: &AppState,
    guild_id: GuildId,
    user_id: u64,
    member_role_ids: &[u64],
    session: &mut VoiceXpSession,
    xp_cfg: &XpSettingsRow,
    gcfg: &ResolvedGuildConfig,
    multipliers: &[XpRoleMultiplierRow],
    now: DateTime<Utc>,
) -> bool {
    let interval_secs = (xp_cfg.voice_interval_minutes.max(1) * 60) as u64;
    let elapsed_secs = now
        .signed_duration_since(session.last_settled_at_utc)
        .num_seconds()
        .max(0) as u64;
    let new_intervals = elapsed_secs / interval_secs;
    if new_intervals == 0 {
        return true;
    }

    let settled_advance =
        chrono::Duration::seconds((new_intervals.saturating_mul(interval_secs)) as i64);
    let next_settled_at = session.last_settled_at_utc + settled_advance;
    let next_total_intervals = session.intervals_awarded.saturating_add(new_intervals);

    // Fail-closed GDPR opt-out enforcement
    if state
        .is_privacy_restricted(guild_id.get(), user_id, "xp_tracking")
        .await
    {
        session.last_settled_at_utc = next_settled_at;
        session.intervals_awarded = next_total_intervals;
        return true;
    }

    let excluded_roles = xp_cfg.excluded_roles();
    if member_role_ids
        .iter()
        .any(|rid| excluded_roles.contains(rid))
    {
        session.last_settled_at_utc = next_settled_at;
        session.intervals_awarded = next_total_intervals;
        return true;
    }

    let mult = effective_multiplier_for_roles(multipliers, member_role_ids);
    let base_xp = xp_cfg
        .voice_xp_per_interval
        .saturating_mul(new_intervals as i64);
    let xp_gain = apply_multiplier(base_xp, mult);
    if xp_gain <= 0 {
        session.last_settled_at_utc = next_settled_at;
        session.intervals_awarded = next_total_intervals;
        return true;
    }

    let idem_key = format!(
        "voice:{}:{}:{}:{}",
        guild_id.get(),
        user_id,
        session.started_at_utc.timestamp_millis(),
        next_total_intervals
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
            session.last_settled_at_utc = next_settled_at;
            session.intervals_awarded = next_total_intervals;
            if outcome.leveled_up()
                && let Some((http, cache)) = discord
            {
                let uid_obj = UserId::new(user_id);
                let unlocked = if gcfg.rehearsal_mode {
                    preview_level_rewards_with_handles(
                        cache,
                        guild_id,
                        uid_obj,
                        outcome.old_level,
                        outcome.new_level,
                        state,
                        gcfg,
                    )
                    .await
                } else {
                    grant_level_rewards_with_handles(
                        http,
                        cache,
                        guild_id,
                        uid_obj,
                        outcome.old_level,
                        outcome.new_level,
                        state,
                    )
                    .await
                };
                announce_passive_level_up(
                    http,
                    cache,
                    state,
                    guild_id,
                    uid_obj,
                    outcome.old_level,
                    outcome.new_level,
                    outcome.total_xp,
                    &unlocked,
                    gcfg,
                    None,
                )
                .await;
            }
            true
        }
        Err(err) => {
            warn!(user_id, error = %err, "Failed to award voice XP; retaining unsettled session for retry");
            false
        }
    }
}

/// Flush all in-flight `voice_xp_sessions` and `PENDING_DEPARTED_VOICE_SETTLEMENTS` to PostgreSQL
/// during graceful shutdown so completed voice intervals are never lost on rolling deploys.
/// Returns the number of sessions settled cleanly.
pub async fn flush_all_sessions_on_shutdown(state: &AppState) -> usize {
    let mut guild_ids: HashSet<u64> = state.voice_xp_sessions.iter().map(|e| e.key().0).collect();
    for entry in PENDING_DEPARTED_VOICE_SETTLEMENTS.iter() {
        guild_ids.insert(entry.key().0);
    }
    if guild_ids.is_empty() {
        return 0;
    }

    let handle = state.discord_handle().await;
    let discord_refs = handle.as_ref().map(|h| (&h.http, h.cache.as_ref()));
    let now = Utc::now();
    let mut settled_count = 0usize;

    for gid in guild_ids {
        let lock = state.voice_xp_lock_for(gid);
        let _guard = lock.lock().await;
        let guild_id = GuildId::new(gid);

        let xp_cfg = match state.xp_settings_cached(gid).await {
            Ok(cfg) => cfg,
            Err(err) => {
                warn!(guild_id = gid, error = %err, "Failed to load XP settings during shutdown voice flush");
                continue;
            }
        };
        if !xp_cfg.voice_xp_enabled || xp_cfg.voice_xp_per_interval <= 0 {
            state.voice_xp_sessions.retain(|(g, _), _| *g != gid);
            PENDING_DEPARTED_VOICE_SETTLEMENTS.retain(|(g, _), _| *g != gid);
            continue;
        }

        let gcfg = state.guild_config(gid).await;
        let multipliers = state
            .xp_role_multipliers_cached(gid)
            .await
            .unwrap_or_default();
        let excluded_roles = xp_cfg.excluded_roles();

        // 1. Flush pending departed settlements (roles & end timestamp are already frozen).
        let pending_keys: Vec<(u64, u64)> = PENDING_DEPARTED_VOICE_SETTLEMENTS
            .iter()
            .filter(|e| e.key().0 == gid)
            .map(|e| *e.key())
            .collect();
        for pkey @ (_, puid) in pending_keys {
            let Some((_, mut pending)) = PENDING_DEPARTED_VOICE_SETTLEMENTS.remove(&pkey) else {
                continue;
            };
            if settle_session_intervals(
                discord_refs,
                state,
                guild_id,
                puid,
                &pending.role_ids,
                &mut pending.session,
                &xp_cfg,
                &gcfg,
                &multipliers,
                pending.ended_at_utc,
            )
            .await
            {
                settled_count += 1;
            }
        }

        // 2. Flush active ongoing voice sessions up to `now`.
        let active_keys: Vec<(u64, u64)> = state
            .voice_xp_sessions
            .iter()
            .filter(|e| e.key().0 == gid)
            .map(|e| *e.key())
            .collect();
        for key @ (_, uid) in active_keys {
            let Some((_, mut sess)) = state.voice_xp_sessions.remove(&key) else {
                continue;
            };
            let roles_opt: Option<Vec<u64>> = handle.as_ref().and_then(|h| {
                h.cache.guild(guild_id).and_then(|g| {
                    g.members
                        .get(&UserId::new(uid))
                        .map(|m| m.roles.iter().map(|r| r.get()).collect())
                })
            });
            let roles_for_settle = match roles_opt {
                Some(roles) => roles,
                None if !excluded_roles.is_empty() => {
                    // Fail closed if excluded roles exist and we cannot inspect member roles.
                    continue;
                }
                None => Vec::new(),
            };
            if settle_session_intervals(
                discord_refs,
                state,
                guild_id,
                uid,
                &roles_for_settle,
                &mut sess,
                &xp_cfg,
                &gcfg,
                &multipliers,
                now,
            )
            .await
            {
                settled_count += 1;
            }
        }
    }

    if settled_count > 0 {
        info!(
            settled_count,
            "Flushed in-flight voice XP sessions on shutdown"
        );
    }
    settled_count
}

/// Synchronize active eligible voice sessions against live `guild.voice_states`, settling
/// completed intervals for everyone currently eligible or leaving eligibility.
pub async fn reconcile_and_settle_voice_xp(
    http: &Arc<serenity::Http>,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
) {
    let gid = guild_id.get();
    let lock = state.voice_xp_lock_for(gid);
    let _guard = lock.lock().await;

    let xp_cfg = match state.xp_settings_cached(gid).await {
        Ok(cfg) => cfg,
        Err(err) => {
            warn!(guild_id = gid, error = %err, "Failed to load XP settings for voice");
            return;
        }
    };
    if !xp_cfg.voice_xp_enabled || xp_cfg.voice_xp_per_interval <= 0 {
        state.voice_xp_sessions.retain(|(g, _), _| *g != gid);
        return;
    }

    let Some(snapshot) = snapshot_guild_voice(cache, guild_id) else {
        return;
    };
    let gcfg = state.guild_config(gid).await;
    let multipliers = state
        .xp_role_multipliers_cached(gid)
        .await
        .unwrap_or_default();
    let excluded_roles = xp_cfg.excluded_roles();
    let min_members = xp_cfg.voice_min_channel_members.max(1) as usize;
    let now = Utc::now();

    // Retry any departed voice sessions whose prior settlement hit a transient DB error.
    let pending_keys: Vec<(u64, u64)> = PENDING_DEPARTED_VOICE_SETTLEMENTS
        .iter()
        .filter(|e| e.key().0 == gid)
        .map(|e| *e.key())
        .collect();
    for pkey @ (_, puid) in pending_keys {
        let Some((_, mut pending)) = PENDING_DEPARTED_VOICE_SETTLEMENTS.remove(&pkey) else {
            continue;
        };
        let settled = settle_session_intervals(
            Some((http, cache)),
            state,
            guild_id,
            puid,
            &pending.role_ids,
            &mut pending.session,
            &xp_cfg,
            &gcfg,
            &multipliers,
            pending.ended_at_utc,
        )
        .await;
        if !settled && pending.attempts < MAX_DEPARTED_SETTLE_RETRY_ATTEMPTS {
            record_pending_departed_voice_settlement(
                gid,
                puid,
                pending.session,
                pending.ended_at_utc,
                pending.role_ids,
                pending.attempts.saturating_add(1),
            );
        }
    }

    // Determine currently eligible `(user_id -> (channel_id, role_ids))`
    let mut currently_eligible: HashMap<u64, (u64, Vec<u64>)> = HashMap::new();
    for (ch_id, members) in &snapshot.occupants {
        if snapshot.afk_channel_id == Some(*ch_id) {
            continue;
        }
        if members.len() < min_members {
            continue;
        }
        if is_channel_xp_excluded_for_config(
            http,
            cache,
            guild_id,
            ChannelId::new(*ch_id).widen(),
            &gcfg,
        )
        .await
        {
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
        .filter(|e| e.key().0 == gid)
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
                // Still in the same eligible voice channel — settle elapsed intervals and keep running
                settle_session_intervals(
                    Some((http, cache)),
                    state,
                    guild_id,
                    uid,
                    &roles_for_settle,
                    &mut sess,
                    &xp_cfg,
                    &gcfg,
                    &multipliers,
                    now,
                )
                .await;
                if member_still_eligible_in_voice_channel(cache, guild_id, uid, *new_ch) {
                    state.voice_xp_sessions.insert(key, sess);
                }
            }
            Some((new_ch, _)) => {
                // Switched to a different eligible voice channel — settle elapsed intervals and
                // preserve `last_settled_at_utc` (and partial progress) across the eligible VC switch.
                let _ = settle_session_intervals(
                    Some((http, cache)),
                    state,
                    guild_id,
                    uid,
                    &roles_for_settle,
                    &mut sess,
                    &xp_cfg,
                    &gcfg,
                    &multipliers,
                    now,
                )
                .await;
                if member_still_eligible_in_voice_channel(cache, guild_id, uid, *new_ch) {
                    sess.channel_id = *new_ch;
                    state.voice_xp_sessions.insert(key, sess);
                }
            }
            None => {
                // Left voice, deafened/suppressed, moved to AFK/excluded channel, or channel dropped below min members -> settle & end.
                // If `award_passive_xp` transiently errors, retain the unsettled session frozen at `now` for retry on the next tick.
                let settled = settle_session_intervals(
                    Some((http, cache)),
                    state,
                    guild_id,
                    uid,
                    &roles_for_settle,
                    &mut sess,
                    &xp_cfg,
                    &gcfg,
                    &multipliers,
                    now,
                )
                .await;
                if !settled {
                    record_pending_departed_voice_settlement(
                        gid,
                        uid,
                        sess,
                        now,
                        roles_for_settle,
                        1,
                    );
                }
            }
        }
    }

    // Start new sessions for newly eligible voice members (re-verifying live cache presence)
    for (uid, (ch_id, _)) in currently_eligible {
        if !visited.contains(&uid)
            && member_still_eligible_in_voice_channel(cache, guild_id, uid, ch_id)
        {
            state.voice_xp_sessions.insert(
                (gid, uid),
                VoiceXpSession {
                    channel_id: ch_id,
                    started_at_utc: now,
                    last_settled_at_utc: now,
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
    if let Some(prev) = old
        && prev.channel_id == new.channel_id
        && is_voice_state_ineligible(prev) == is_voice_state_ineligible(new)
    {
        // Ignore pure mute/stream/camera toggles when neither channel nor deaf/suppress eligibility changed.
        return;
    }
    reconcile_and_settle_voice_xp(&ctx.http, &ctx.cache, state, guild_id).await;
}

/// Background 60-second ticker that settles elapsed Voice XP intervals for ongoing voice sessions.
pub fn spawn_voice_xp_tick_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(30)) => {}
        }
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping Voice XP tick task");
                    break;
                }
                _ = interval.tick() => {}
            }
            if let Some(handle) = state.discord_handle().await {
                let gids = state.active_guild_ids().await;
                let state_ref = &state;
                let handle_ref = &handle;
                stream::iter(gids)
                    .for_each_concurrent(VOICE_XP_GUILD_CONCURRENCY, |gid| async move {
                        if state_ref.shutdown.is_cancelled() {
                            return;
                        }
                        reconcile_and_settle_voice_xp(
                            &handle_ref.http,
                            &handle_ref.cache,
                            state_ref,
                            GuildId::new(gid),
                        )
                        .await;
                    })
                    .await;
            }
        }
    });
}

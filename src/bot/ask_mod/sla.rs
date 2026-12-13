use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use futures_util::stream::{self, StreamExt};
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelId, Color, CreateAllowedMentions, CreateButton, CreateComponent,
    CreateTextDisplay, GuildId, RoleId,
};
use tracing::{info, warn};

use crate::bot::ui::{button_row, container, divider, text, v2_channel_message};
use crate::db::ask_mod::{
    self, AskModSettingsRow, AskModThreadRow, SLA_MINUTES_MAX, SLA_MINUTES_MIN,
};
use crate::db::guilds::ResolvedGuildConfig;
use crate::serde_snowflake::{format_discord_timestamp, from_db_id};
use crate::state::AppState;

use super::cards::THREAD_BTN_CLAIM_PREFIX;
use super::thread_url;

pub const EVENT_ASK_MOD_SLA: &str = "ask_mod_sla";

const SLA_SWEEP_INTERVAL: Duration = Duration::from_secs(60);
const SLA_INITIAL_DELAY: Duration = Duration::from_secs(20);
const SLA_REHEARSAL_DEBOUNCE: Duration = Duration::from_secs(15 * 60);
const SLA_GUILD_CONCURRENCY: usize = 4;

/// Format a minute duration cleanly for SLA alert copy (e.g., `45m`, `2h`, `2h 15m`, `1d 3h`).
pub fn format_duration_minutes(total_minutes: i64) -> String {
    let mins = total_minutes.max(1);
    if mins < 60 {
        return format!("{mins}m");
    }
    if mins < 1_440 {
        let hours = mins / 60;
        let rem = mins % 60;
        return if rem == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {rem}m")
        };
    }
    let days = mins / 1_440;
    let hours = (mins % 1_440) / 60;
    if hours == 0 {
        format!("{days}d")
    } else {
        format!("{days}d {hours}h")
    }
}

/// Compute non-negative elapsed whole minutes since an RFC 3339 `created_at` timestamp.
pub fn compute_thread_age_minutes(created_at: &str, now: DateTime<Utc>) -> i64 {
    DateTime::parse_from_rfc3339(created_at)
        .map(|dt| {
            now.signed_duration_since(dt.with_timezone(&Utc))
                .num_minutes()
                .max(0)
        })
        .unwrap_or(0)
}

/// Resolve the target Discord channel for Ask a Mod SLA alerts:
/// explicit `ask_mod_settings.sla_alert_channel_id` first, falling back to `gcfg.mod_log_channel_id`.
pub fn resolve_sla_alert_channel_id(
    cfg: &AskModSettingsRow,
    gcfg: &ResolvedGuildConfig,
) -> Option<u64> {
    cfg.sla_alert_channel_id
        .and_then(from_db_id)
        .map(|nz| nz.get())
        .or(gcfg.mod_log_channel_id)
}

fn resolve_sla_alert_role_id(
    cache: Option<&serenity::Cache>,
    guild_id: u64,
    cfg: &AskModSettingsRow,
) -> Option<RoleId> {
    let rid = cfg.sla_alert_role_id.and_then(from_db_id)?.get();
    if rid == guild_id {
        return None;
    }
    let role_id = RoleId::new(rid);
    if let Some(c) = cache
        && let Some(guild) = c.guild(GuildId::new(guild_id))
        && !guild.roles.contains_key(&role_id)
    {
        return None;
    }
    Some(role_id)
}

/// Build an explicit `CreateAllowedMentions` permitting ONLY `alert_role_id` (or nothing if `None`).
pub fn build_sla_allowed_mentions(alert_role_id: Option<RoleId>) -> CreateAllowedMentions<'static> {
    match alert_role_id {
        Some(role) => CreateAllowedMentions::new().roles(vec![role]),
        None => CreateAllowedMentions::new(),
    }
}

/// Build a Components V2 warning card for an overdue unclaimed Ask a Mod thread.
/// Uses the non-color `⏰` glyph and explicit plain-text labels alongside the amber accent bar.
pub fn build_sla_reminder_card<'a>(
    inquiry: &AskModThreadRow,
    guild_id: u64,
    age_minutes: i64,
    sla_minutes: i32,
    alert_role_id: Option<RoleId>,
) -> Vec<CreateComponent<'a>> {
    let url = thread_url(guild_id, inquiry.thread_id as u64);
    let age_label = format_duration_minutes(age_minutes);
    let sla_label = format_duration_minutes(i64::from(sla_minutes));
    let created_rel = format_discord_timestamp(&inquiry.created_at);

    let children = vec![
        text("### ⏰ Ask a Mod SLA Reminder: Unclaimed Thread"),
        text(format!(
            "**Inquiry #{}** · Unclaimed (Open)\nOpen for {age_label} (SLA target: {sla_label}) · Opened {created_rel}",
            inquiry.id
        )),
        divider(),
        button_row(vec![
            CreateButton::new_link(url).label("Open Private Thread"),
            CreateButton::new(format!("{THREAD_BTN_CLAIM_PREFIX}{}", inquiry.id))
                .label("Claim")
                .style(ButtonStyle::Primary),
        ]),
    ];

    let mut out = Vec::new();
    if let Some(role) = alert_role_id {
        out.push(CreateComponent::TextDisplay(CreateTextDisplay::new(
            format!("⏰ Unclaimed Ask a Mod SLA alert for <@&{}>", role.get()),
        )));
    }
    out.push(container(Color::GOLD, children));
    out
}

/// An explicit client-side Discord rejection (including rate limiting or a permission
/// error) permits a retry. An ambiguous timeout, transport error or 5xx does not.
pub(super) fn delivery_definitely_rejected(err: &serenity::Error) -> bool {
    matches!(err, serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(resp))
        if resp.status_code.is_client_error() && resp.status_code.as_u16() != 408)
}

/// Run one Ask a Mod SLA sweep for `guild_id`.
///
/// - Serialized per guild via `state.ask_mod_sla_lock_for(guild_id)`.
/// - When `gcfg.rehearsal_mode == true`: performs ZERO Discord posts and ZERO `sla_reminded_at`
///   mutations, recording a debounced `warning` shadow event instead.
/// - In live mode: verifies target channel ownership via `verify_channel_belongs_to_guild`,
///   atomically reserves a delivery attempt before sending to prevent duplicate alerts, and sends
///   a Components V2 warning card with scoped `CreateAllowedMentions`.
pub async fn run_ask_mod_sla_sweep_for_guild(state: &AppState, guild_id: u64) -> usize {
    if !state.is_guild_allowed(guild_id) {
        return 0;
    }

    let lock = state.ask_mod_sla_lock_for(guild_id);
    let _guard = lock.lock().await;

    let cfg = match ask_mod::get_settings(&state.pool, guild_id).await {
        Ok(cfg) => cfg,
        Err(err) => {
            warn!(
                guild_id,
                error = %err,
                "Failed to load Ask a Mod settings for SLA sweep"
            );
            return 0;
        }
    };
    if !cfg.enabled || !cfg.sla_reminder_enabled {
        return 0;
    }

    let gcfg = state.guild_config(guild_id).await;
    let Some(target_cid) = resolve_sla_alert_channel_id(&cfg, &gcfg) else {
        return 0;
    };

    let sla_minutes = cfg.sla_minutes.clamp(SLA_MINUTES_MIN, SLA_MINUTES_MAX);
    let now = Utc::now();
    let cutoff = now - chrono::Duration::minutes(i64::from(sla_minutes));
    let cutoff_iso = cutoff.to_rfc3339_opts(SecondsFormat::Secs, true);
    let now_iso = now.to_rfc3339_opts(SecondsFormat::Nanos, true);

    let overdue =
        match ask_mod::list_sla_overdue_unclaimed_threads(&state.pool, guild_id, &cutoff_iso).await
        {
            Ok(rows) => rows,
            Err(err) => {
                warn!(
                    guild_id,
                    error = %err,
                    "Failed to query overdue unclaimed Ask a Mod threads"
                );
                return 0;
            }
        };
    if overdue.is_empty() {
        return 0;
    }

    // Rehearsal Mode guard: NEVER post to Discord and NEVER mutate `sla_reminded_at`.
    if gcfg.rehearsal_mode {
        let handle = state.discord_handle().await;
        if let Some(ref h) = handle
            && h.cache.guild(GuildId::new(guild_id)).is_some()
            && !crate::bot::channel_belongs_to_guild(&h.cache, guild_id, target_cid)
        {
            return 0;
        }

        let ch_label = handle
            .as_ref()
            .and_then(|h| {
                h.cache.guild(GuildId::new(guild_id)).and_then(|g| {
                    g.viewable_channels
                        .get(&ChannelId::new(target_cid))
                        .map(|ch| format!("#{}", ch.base.name))
                })
            })
            .unwrap_or_else(|| format!("#{target_cid}"));
        let alert_role_id =
            resolve_sla_alert_role_id(handle.as_ref().map(|h| h.cache.as_ref()), guild_id, &cfg);
        let role_suffix = alert_role_id
            .map(|r| {
                let name = handle
                    .as_ref()
                    .map(|h| {
                        crate::bot::role_display_name(
                            &h.cache,
                            GuildId::new(guild_id),
                            Some(r.get()),
                            "configured role",
                        )
                    })
                    .unwrap_or_else(|| format!("role {}", r.get()));
                format!(" with @{name} ping")
            })
            .unwrap_or_default();

        let planned: Vec<String> = overdue
            .iter()
            .take(crate::bot::rehearsal::MAX_SWEEP_SAMPLE_EVENTS)
            .map(|t| {
                let age = format_duration_minutes(compute_thread_age_minutes(&t.created_at, now));
                format!(
                    "Alert {ch_label}{role_suffix} for unclaimed Ask a Mod #{} (open for {age})",
                    t.id
                )
            })
            .collect();

        let count = overdue.len();
        let thread_word = if count == 1 { "thread" } else { "threads" };
        let sla_label = format_duration_minutes(i64::from(sla_minutes));
        let payload = crate::bot::rehearsal::ShadowEventPayload::new(
            guild_id,
            EVENT_ASK_MOD_SLA,
            crate::bot::rehearsal::SEVERITY_WARNING,
            format!(
                "Would send SLA reminder for {count} unclaimed Ask a Mod {thread_word} past {sla_label} target to {ch_label}"
            ),
        )
        .channel(Some(target_cid))
        .planned_actions(planned)
        .blocked_reason(
            "Rehearsal Mode active: zero Discord alerts posted; sla_reminded_at left unchanged.",
        );
        crate::bot::rehearsal::record_shadow_event_with_debounce(
            state,
            &payload,
            SLA_REHEARSAL_DEBOUNCE,
        )
        .await;
        info!(
            guild_id,
            overdue_count = count,
            channel_id = target_cid,
            "Rehearsal Mode: suppressed Ask a Mod SLA reminder sweep (zero Discord posts, zero DB mutations)"
        );
        return 0;
    }

    let Some(handle) = state.discord_handle().await else {
        return 0;
    };

    if !crate::bot::verify_channel_belongs_to_guild(
        &handle.http,
        Some(&handle.cache),
        guild_id,
        target_cid,
    )
    .await
    {
        warn!(
            guild_id,
            channel_id = target_cid,
            "Skipping Ask a Mod SLA reminder sweep: target alert channel does not belong to guild"
        );
        return 0;
    }

    let alert_role_id = resolve_sla_alert_role_id(Some(&handle.cache), guild_id, &cfg);
    let mut sent = 0usize;

    for thread in overdue {
        if state.shutdown.is_cancelled() {
            break;
        }

        let claimed =
            match ask_mod::claim_sla_reminder(&state.pool, guild_id, thread.id, &now_iso).await {
                Ok(true) => true,
                Ok(false) => false,
                Err(err) => {
                    warn!(
                        guild_id,
                        inquiry_id = thread.id,
                        error = %err,
                        "Failed to claim Ask a Mod SLA reminder slot"
                    );
                    false
                }
            };
        if !claimed {
            continue;
        }

        let age_minutes = compute_thread_age_minutes(&thread.created_at, now);
        let card =
            build_sla_reminder_card(&thread, guild_id, age_minutes, sla_minutes, alert_role_id);
        let allowed = build_sla_allowed_mentions(alert_role_id);

        let message = v2_channel_message(card, allowed)
            .nonce(serenity::Nonce::Number(rand::random()))
            .enforce_nonce(true);
        let delivered = match ChannelId::new(target_cid)
            .widen()
            .send_message(&handle.http, message)
            .await
        {
            Ok(_) => {
                sent += 1;
                true
            }
            Err(err) => {
                warn!(guild_id, inquiry_id = thread.id, channel_id = target_cid, error = %err, "Failed to post Ask a Mod SLA reminder");
                if !delivery_definitely_rejected(&err) {
                    continue;
                }
                false
            }
        };
        if let Err(err) =
            ask_mod::finish_sla_reminder(&state.pool, guild_id, thread.id, &now_iso, delivered)
                .await
        {
            warn!(guild_id, inquiry_id = thread.id, error = %err, "Could not record Ask a Mod reminder outcome");
        }
    }

    if sent > 0 {
        info!(
            guild_id,
            sent,
            channel_id = target_cid,
            "Completed Ask a Mod SLA reminder sweep"
        );
    }
    sent
}

/// Sweep all active guilds once for Ask a Mod SLA breaches.
pub async fn run_ask_mod_sla_sweep(state: &AppState) -> usize {
    let gids = state.active_guild_ids().await;
    let results: Vec<usize> = stream::iter(gids)
        .map(|gid| async move {
            if state.shutdown.is_cancelled() {
                return 0;
            }
            run_ask_mod_sla_sweep_for_guild(state, gid).await
        })
        .buffer_unordered(SLA_GUILD_CONCURRENCY)
        .collect()
        .await;
    results.into_iter().sum()
}

/// 60-second background worker that alerts staff when unclaimed Ask a Mod threads exceed
/// the guild's configured SLA response target. Cancels cleanly on `state.shutdown`.
pub fn spawn_ask_mod_sla_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(SLA_INITIAL_DELAY) => {}
        }
        let mut interval = tokio::time::interval(SLA_SWEEP_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping Ask a Mod SLA reminder task");
                    break;
                }
                _ = interval.tick() => {}
            }
            if state.discord_handle().await.is_none() {
                continue;
            }
            let _ = run_ask_mod_sla_sweep(&state).await;
        }
    });
}

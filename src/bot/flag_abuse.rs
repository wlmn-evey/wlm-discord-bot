use std::collections::{BTreeSet, HashSet};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use dashmap::DashMap;
use futures_util::stream::{self, StreamExt};
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelId, Color, ComponentInteraction, CreateAllowedMentions, CreateButton,
    CreateComponent, CreateInteractionResponse, CreateInteractionResponseMessage, CreateModal,
    CreateTextDisplay, EditInteractionResponse, EditMessage, GenericChannelId, GuildId,
    InputTextStyle, Interaction, Member, Message, MessageFlags, ModalInteraction, RoleId, User,
    UserId,
};
use tracing::{error, info, warn};

use crate::bot::moderation::{
    ModLogCard, cached_user_is_staff_moderator, check_hierarchy_for_actor, invoker_display_name,
    is_staff_moderator, member_is_staff_moderator, resolve_item_button, resolve_live_member,
    send_mod_log_v2,
};
use crate::bot::ui::{
    ModalValues, button_row, container, disable_button_in_v2_components, divider, modal_checkbox,
    modal_note, modal_text_input, safe_v2_text, send_v2_deferred, text, v2_channel_message,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::flag_abuse::{
    self, EVENT_CHANNEL_VELOCITY, EVENT_MEMBER_BURST, EVENT_MEMBER_CROSS_CHANNEL,
    EVENT_MEMBER_FALSE_ALARM, FlagAbuseError, FlagRestrictionRow, MAX_RESTRICTION_HOURS,
    MIN_RESTRICTION_HOURS, NewFlagAbuseEvent, NewFlagRestriction, SOURCE_AUTO_BURST,
    SOURCE_AUTO_FALSE_ALARM, SOURCE_MANUAL, SafetyFlagSettings,
};
use crate::db::warnings::{FlagType, WarningRow};
use crate::serde_snowflake::{from_db_id, normalize_reason, truncate_chars};
use crate::state::AppState;

pub const JOB_FLAG_RESTRICTION_EXPIRY: &str = "flag_restriction_expiry";
pub const RESTRICTED_RED_ATTEMPT_COOLDOWN: Duration = Duration::from_secs(300);
const MAX_RESTRICTED_RED_ATTEMPT_ENTRIES: usize = 1_000;

static RESTRICTED_RED_ATTEMPT_COOLDOWNS: OnceLock<DashMap<(u64, u64), Instant>> = OnceLock::new();

/// Purge guild-keyed flag abuse in-memory trackers when the bot leaves a guild.
pub fn cleanup_guild_state(guild_id: u64) {
    if let Some(map) = RESTRICTED_RED_ATTEMPT_COOLDOWNS.get() {
        map.retain(|(g, _), _| *g != guild_id);
    }
}

pub const BTN_FLAG_ABUSE_RESTRICT_PREFIX: &str = "flag_abuse_restrict_";
pub const MODAL_FLAG_ABUSE_RESTRICT_PREFIX: &str = "flag_abuse_restrict_modal_";
pub const BTN_FLAG_ABUSE_LIFT_PREFIX: &str = "flag_abuse_lift_";
pub const MODAL_FLAG_ABUSE_LIFT_PREFIX: &str = "flag_abuse_lift_modal_";

const FIELD_DURATION_HOURS: &str = "flag_restrict_hours";
const FIELD_REASON: &str = "flag_restrict_reason";
const FIELD_DM_MEMBER: &str = "flag_restrict_dm";
const FIELD_LIFT_REASON: &str = "flag_lift_reason";
const FIELD_LIFT_DM: &str = "flag_lift_dm";

const PUBLIC_RED_ESCALATED_NOTIFIED: &str = "### 🚨 Please Stop This Conversation\nThis conversation needs to stop right now. Staff have been alerted and a moderator will be here shortly.";

fn public_red_escalated_unnotified_text(ask_mod_ready: bool) -> &'static str {
    if ask_mod_ready {
        "### 🚨 Please Pause This Conversation\nPlease stop this conversation right now. Automatic staff alerts could not be delivered. Please reach out to a moderator directly or use `/ask-a-mod open`."
    } else {
        "### 🚨 Please Pause This Conversation\nPlease stop this conversation right now. Automatic staff alerts could not be delivered. Please reach out to a moderator directly."
    }
}

// ── Pure Evaluation Logic (Unit-Testable) ───────────────────────────────────

#[derive(Debug, Clone)]
pub struct VelocityEvalInput {
    pub enabled: bool,
    pub threshold: i64,
    pub distinct_reporters_min: i64,
    pub persisted_reporter_ids: Vec<u64>,
    pub corroborating_reporter_ids: Vec<u64>,
    pub has_recent_escalation: bool,
    pub has_recent_red_flag: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VelocityTrigger {
    pub total_count: i64,
    pub distinct_reporters: i64,
    pub threshold: i64,
}

pub fn evaluate_channel_velocity(input: &VelocityEvalInput) -> Option<VelocityTrigger> {
    if !input.enabled || input.has_recent_escalation || input.has_recent_red_flag {
        return None;
    }

    // Deduplicate corroborating dedup-blocked attempts against persisted reporters (and each other)
    // so a member whose blocked attempt later succeeds after channel dedup expires is never
    // double-counted toward velocity escalation (`MOD-10`).
    let persisted_set: HashSet<u64> = input.persisted_reporter_ids.iter().copied().collect();
    let mut extra_corroborators: HashSet<u64> = HashSet::new();
    for &uid in &input.corroborating_reporter_ids {
        if !persisted_set.contains(&uid) {
            extra_corroborators.insert(uid);
        }
    }
    let total_count = (input.persisted_reporter_ids.len() + extra_corroborators.len()) as i64;
    let distinct_reporters = (persisted_set.len() + extra_corroborators.len()) as i64;

    if total_count >= input.threshold && distinct_reporters >= input.distinct_reporters_min {
        Some(VelocityTrigger {
            total_count,
            distinct_reporters,
            threshold: input.threshold,
        })
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub struct ReporterFlagSample {
    pub channel_id: Option<u64>,
    pub warning_type: String,
    pub created_at_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BurstEvalDecision {
    pub effective_count: i64,
    pub distinct_channels: i64,
    pub should_alert: bool,
    pub should_auto_restrict: bool,
}

/// Collapse any same-channel `(Yellow -> Red)` escalation pair within 5 minutes into a single
/// incident so legitimate urgent escalations never trip burst detection (even when `burst_threshold = 2`).
pub fn count_effective_burst_flags(samples: &[ReporterFlagSample]) -> i64 {
    let mut sorted: Vec<&ReporterFlagSample> = samples.iter().collect();
    sorted.sort_by_key(|s| s.created_at_unix);

    let mut effective = 0i64;
    let mut skip = vec![false; sorted.len()];
    for i in 0..sorted.len() {
        if skip[i] {
            continue;
        }
        effective += 1;
        if sorted[i].warning_type == "yellow"
            && let Some(ch) = sorted[i].channel_id
        {
            for j in (i + 1)..sorted.len() {
                if skip[j] {
                    continue;
                }
                let delta = sorted[j]
                    .created_at_unix
                    .saturating_sub(sorted[i].created_at_unix);
                if delta > 300 {
                    break;
                }
                if sorted[j].channel_id == Some(ch) && sorted[j].warning_type == "red" {
                    skip[j] = true;
                    break;
                }
            }
        }
    }
    effective
}

pub fn evaluate_burst_pattern(
    settings: &SafetyFlagSettings,
    samples: &[ReporterFlagSample],
    has_recent_pattern_alert: bool,
    already_restricted: bool,
) -> Option<BurstEvalDecision> {
    let effective_count = count_effective_burst_flags(samples);
    let distinct_channels = samples
        .iter()
        .filter_map(|s| s.channel_id)
        .collect::<HashSet<_>>()
        .len() as i64;

    let should_auto_restrict = settings.auto_restrict_enabled
        && !already_restricted
        && effective_count >= settings.auto_restrict_burst_threshold
        && (distinct_channels >= 2 || effective_count >= settings.daily_flag_cap);

    let meets_alert_threshold =
        settings.repeat_pattern_enabled && effective_count >= settings.burst_threshold;
    let should_alert = (meets_alert_threshold
        && (!has_recent_pattern_alert || should_auto_restrict))
        || should_auto_restrict;

    if should_alert || should_auto_restrict {
        Some(BurstEvalDecision {
            effective_count,
            distinct_channels,
            should_alert,
            should_auto_restrict,
        })
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrossChannelEvalDecision {
    pub distinct_channels: i64,
    pub total_flags: i64,
    pub channel_ids: Vec<u64>,
}

pub fn evaluate_cross_channel_pattern(
    settings: &SafetyFlagSettings,
    samples: &[ReporterFlagSample],
    has_recent_pattern_alert: bool,
) -> Option<CrossChannelEvalDecision> {
    if !settings.repeat_pattern_enabled || has_recent_pattern_alert {
        return None;
    }
    let channels: BTreeSet<u64> = samples.iter().filter_map(|s| s.channel_id).collect();
    let distinct_channels = channels.len() as i64;
    if distinct_channels >= settings.cross_channel_threshold {
        Some(CrossChannelEvalDecision {
            distinct_channels,
            total_flags: samples.len() as i64,
            channel_ids: channels.into_iter().collect(),
        })
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FalseAlarmEvalDecision {
    pub false_alarm_count: i64,
    pub should_alert: bool,
    pub should_auto_restrict: bool,
}

pub fn evaluate_false_alarm_pattern(
    settings: &SafetyFlagSettings,
    false_alarm_count: i64,
    has_recent_pattern_alert: bool,
    already_restricted: bool,
) -> Option<FalseAlarmEvalDecision> {
    let should_auto_restrict = settings.auto_restrict_enabled
        && !already_restricted
        && false_alarm_count >= settings.auto_restrict_false_alarm_threshold;

    let meets_alert_threshold =
        settings.repeat_pattern_enabled && false_alarm_count >= settings.false_alarm_threshold;
    let should_alert = (meets_alert_threshold
        && (!has_recent_pattern_alert || should_auto_restrict))
        || should_auto_restrict;

    if should_alert || should_auto_restrict {
        Some(FalseAlarmEvalDecision {
            false_alarm_count,
            should_alert,
            should_auto_restrict,
        })
    } else {
        None
    }
}

// ── Formatting & Privacy-Safe Messaging ─────────────────────────────────────

fn parse_rfc3339_unix(raw: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc).timestamp())
}

pub fn format_expiry_discord_timestamp(expires_at: &str) -> String {
    match parse_rfc3339_unix(expires_at) {
        Some(ts) => format!("<t:{ts}:f> (<t:{ts}:R>)"),
        None => expires_at.to_string(),
    }
}

/// Compute the effective rolling-window lower bound after accounting for the reporter's most recent
/// restriction (`created_at`, whether served/expired or lifted). Adds 1 second because PostgreSQL
/// `utc_now_iso()` stores 1-second ISO-8601 precision, ensuring flags submitted at or before a
/// prior restriction (even within the same second) can never re-trigger another auto-restriction.
pub fn compute_effective_window_since(
    window_since: DateTime<Utc>,
    last_restriction_created_at: Option<DateTime<Utc>>,
) -> DateTime<Utc> {
    match last_restriction_created_at {
        Some(ts) => window_since.max(ts + ChronoDuration::seconds(1)),
        None => window_since,
    }
}

/// Calm member-facing block notice shown when a restricted member runs `/yellow` or `/red`.
/// Never exposes internal staff `trigger_summary`, and only suggests `/ask-a-mod open` when
/// Ask a Mod is enabled for the guild.
pub fn format_active_restriction_block_message_with_ask_mod(
    restriction: &FlagRestrictionRow,
    ask_mod_enabled: bool,
) -> String {
    let until = format_expiry_discord_timestamp(&restriction.expires_at);
    let reason = normalize_reason(&restriction.reason, 300);
    let help_line = if ask_mod_enabled {
        "If you need moderator help or want to report an urgent safety concern, please use `/ask-a-mod open` or message a moderator directly."
    } else {
        "If you need moderator help or want to report an urgent safety concern, please message a moderator directly."
    };
    format!(
        "⏸️ **Channel Flag Access Paused** until {until}.\n\
         Your access to `/yellow` and `/red` channel flags is temporarily paused.\n\
         Reason: {reason}\n\
         {help_line}"
    )
}

/// Calm member-facing block notice shown when a restricted member runs `/yellow` or `/red`
/// (assumes Ask a Mod is enabled; prefer `format_active_restriction_block_message_with_ask_mod`).
pub fn format_active_restriction_block_message(restriction: &FlagRestrictionRow) -> String {
    format_active_restriction_block_message_with_ask_mod(restriction, true)
}

pub fn build_restriction_imposed_dm_components_with_ask_mod(
    guild_name: &str,
    restriction: &FlagRestrictionRow,
    ask_mod_ready: bool,
) -> Vec<CreateComponent<'static>> {
    let until = format_expiry_discord_timestamp(&restriction.expires_at);
    let reason = normalize_reason(&restriction.reason, 450);
    let help_footer = if ask_mod_ready {
        "-# If you need help from staff or need to report an urgent safety concern, please use `/ask-a-mod open` or message a moderator directly."
    } else {
        "-# If you need help from staff or need to report an urgent safety concern, please message a moderator directly."
    };
    let children = vec![
        text(format!(
            "## ⏸️ Channel Flag Access Paused in {guild_name}\n\
             Your access to `/yellow` and `/red` channel flags in **{guild_name}** is temporarily paused until {until}."
        )),
        divider(),
        text(safe_v2_text(&format!("**Reason**\n{reason}"), 1_500)),
        text(help_footer),
    ];
    vec![container(Color::RED, children)]
}

pub fn build_restriction_imposed_dm_components(
    guild_name: &str,
    restriction: &FlagRestrictionRow,
) -> Vec<CreateComponent<'static>> {
    build_restriction_imposed_dm_components_with_ask_mod(guild_name, restriction, true)
}

pub fn build_restriction_restored_dm_components_with_ask_mod(
    guild_name: &str,
    automatic: bool,
    lifted_reason: Option<&str>,
    ask_mod_ready: bool,
) -> Vec<CreateComponent<'static>> {
    let intro = if automatic {
        format!(
            "Your temporary pause on `/yellow` and `/red` channel flags in **{guild_name}** has expired, and your access is now restored."
        )
    } else {
        format!(
            "A moderator in **{guild_name}** has restored your access to `/yellow` and `/red` channel flags early."
        )
    };
    let mut children = vec![text(format!(
        "## ✅ Channel Flag Access Restored in {guild_name}\n{intro}"
    ))];
    if let Some(note) = lifted_reason.map(str::trim).filter(|s| !s.is_empty())
        && !automatic
    {
        children.push(divider());
        children.push(text(safe_v2_text(
            &format!("**Note from Staff**\n{note}"),
            1_000,
        )));
    }
    let footer = if ask_mod_ready {
        "-# Please reserve `/yellow` and `/red` for genuine channel safety needs, and use `/ask-a-mod open` anytime you want to message staff privately."
    } else {
        "-# Please reserve `/yellow` and `/red` for genuine channel safety needs, and message a moderator directly anytime you want to reach staff privately."
    };
    children.push(text(footer));
    vec![container(Color::DARK_GREEN, children)]
}

pub fn build_restriction_restored_dm_components(
    guild_name: &str,
    automatic: bool,
    lifted_reason: Option<&str>,
) -> Vec<CreateComponent<'static>> {
    build_restriction_restored_dm_components_with_ask_mod(
        guild_name,
        automatic,
        lifted_reason,
        true,
    )
}

pub async fn send_restriction_imposed_dm_v2(
    http: &serenity::Http,
    user_id: UserId,
    guild_name: &str,
    restriction: &FlagRestrictionRow,
) -> bool {
    send_restriction_imposed_dm_v2_with_ask_mod(http, user_id, guild_name, restriction, true).await
}

pub async fn send_restriction_imposed_dm_v2_with_ask_mod(
    http: &serenity::Http,
    user_id: UserId,
    guild_name: &str,
    restriction: &FlagRestrictionRow,
    ask_mod_ready: bool,
) -> bool {
    let card = build_restriction_imposed_dm_components_with_ask_mod(
        guild_name,
        restriction,
        ask_mod_ready,
    );
    let Ok(dm) = user_id.create_dm_channel(http).await else {
        return false;
    };
    dm.id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await
        .is_ok()
}

pub async fn send_restriction_restored_dm_v2(
    http: &serenity::Http,
    user_id: UserId,
    guild_name: &str,
    automatic: bool,
    lifted_reason: Option<&str>,
) -> bool {
    send_restriction_restored_dm_v2_with_ask_mod(
        http,
        user_id,
        guild_name,
        automatic,
        lifted_reason,
        true,
    )
    .await
}

pub async fn send_restriction_restored_dm_v2_with_ask_mod(
    http: &serenity::Http,
    user_id: UserId,
    guild_name: &str,
    automatic: bool,
    lifted_reason: Option<&str>,
    ask_mod_ready: bool,
) -> bool {
    let card = build_restriction_restored_dm_components_with_ask_mod(
        guild_name,
        automatic,
        lifted_reason,
        ask_mod_ready,
    );
    let Ok(dm) = user_id.create_dm_channel(http).await else {
        return false;
    };
    dm.id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await
        .is_ok()
}

pub fn source_display_label(source: &str) -> &'static str {
    match source {
        SOURCE_AUTO_FALSE_ALARM => "Automatic (Repeat False Alarms)",
        SOURCE_AUTO_BURST => "Automatic (Flagging Burst)",
        _ => "Manual (Staff)",
    }
}

pub fn restrict_member_button(guild_id: u64, user_id: u64) -> CreateButton<'static> {
    CreateButton::new(format!(
        "{BTN_FLAG_ABUSE_RESTRICT_PREFIX}{guild_id}_{user_id}"
    ))
    .label("Restrict Flags")
    .style(ButtonStyle::Danger)
}

pub fn lift_restriction_button(guild_id: u64, user_id: u64) -> CreateButton<'static> {
    CreateButton::new(format!("{BTN_FLAG_ABUSE_LIFT_PREFIX}{guild_id}_{user_id}"))
        .label("Lift Restriction")
        .style(ButtonStyle::Success)
}

// ── Fail-Closed Eligibility Check ───────────────────────────────────────────

/// Fail-closed check verifying that `user_id` does not currently have an active flag restriction.
pub async fn check_active_restriction_for_member(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
) -> Result<(), String> {
    match flag_abuse::get_active_restriction(&state.pool, guild_id, user_id).await {
        Ok(Some(row)) => {
            let ask_mod_enabled = crate::bot::is_ask_mod_ready(&state.pool, guild_id).await;
            Err(format_active_restriction_block_message_with_ask_mod(
                &row,
                ask_mod_enabled,
            ))
        }
        Ok(None) => Ok(()),
        Err(err) => {
            error!(
                guild_id,
                user_id,
                error = %err,
                "Failed to verify safety flag restriction status; failing closed"
            );
            Err("Could not verify safety flag eligibility right now. Please try again in a moment, or message a moderator directly.".to_string())
        }
    }
}

/// Record a rate-limited staff visibility note when an actively restricted member attempts `/red`
/// so staff can check in if a genuine crisis occurs (without posting any public channel banner or
/// pinging staff roles). Returns `true` when recorded, or `false` if rate-limited.
pub async fn record_restricted_red_attempt(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    channel_id: u64,
    now: Instant,
) -> bool {
    let map = RESTRICTED_RED_ATTEMPT_COOLDOWNS.get_or_init(DashMap::new);
    if map.len() > MAX_RESTRICTED_RED_ATTEMPT_ENTRIES {
        map.retain(|_, ts| now.saturating_duration_since(*ts) < RESTRICTED_RED_ATTEMPT_COOLDOWN);
        if map.len() > MAX_RESTRICTED_RED_ATTEMPT_ENTRIES {
            map.clear();
        }
    }
    let key = (guild_id, user_id);
    match map.entry(key) {
        dashmap::mapref::entry::Entry::Occupied(mut occ) => {
            if now.saturating_duration_since(*occ.get()) < RESTRICTED_RED_ATTEMPT_COOLDOWN {
                return false;
            }
            *occ.get_mut() = now;
        }
        dashmap::mapref::entry::Entry::Vacant(vac) => {
            vac.insert(now);
        }
    }

    let summary = format!(
        "Restricted member attempted /red in <#{channel_id}> (blocked by active safety flag restriction; quiet staff notice for crisis visibility)."
    );
    if let Err(err) = db::moderation::record_case(
        &state.pool,
        guild_id,
        "restricted_red_attempt",
        Some(user_id),
        Some(channel_id),
        0,
        &summary,
        "conduct",
        0,
        None,
    )
    .await
    {
        warn!(
            guild_id,
            user_id,
            channel_id,
            error = %err,
            "Failed to record restricted_red_attempt moderation log entry"
        );
    }

    if let Some(handle) = state.discord_handle().await {
        let card = ModLogCard::new("ℹ️ Paused Member Attempted /red", Color::GOLD)
        .field("Member", format!("<@{user_id}> (`{user_id}`)"))
        .field("Channel", format!("<#{channel_id}>"))
        .block(
            "Details",
            "This member has an active safety flag restriction, so their `/red` command was blocked and no public notice was posted. Staff are notified quietly in case a genuine safety concern needs attention.",
        );
        post_flag_abuse_staff_card(
            &handle.http,
            Some(&handle.cache),
            state,
            GuildId::new(guild_id),
            card,
        )
        .await;
    }

    true
}

// ── Staff Channel Delivery Helpers ──────────────────────────────────────────

async fn resolve_verified_staff_channel(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    guild_id: u64,
    configured_id: Option<u64>,
) -> Option<ChannelId> {
    let ch = configured_id
        .and_then(std::num::NonZeroU64::new)
        .map(|nz| ChannelId::new(nz.get()))?;
    if crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, ch.get()).await {
        Some(ch)
    } else {
        None
    }
}

pub async fn post_flag_abuse_staff_card(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    state: &AppState,
    guild_id: GuildId,
    card: ModLogCard,
) -> Option<(ChannelId, serenity::MessageId)> {
    let gcfg = state.guild_config(guild_id.get()).await;
    let preferred =
        resolve_verified_staff_channel(http, cache, guild_id.get(), gcfg.flag_alert_channel_id)
            .await;
    let fallback =
        resolve_verified_staff_channel(http, cache, guild_id.get(), gcfg.mod_log_channel_id).await;

    if let Some(ch) = preferred {
        let msg = v2_channel_message(card.clone().into_components(), CreateAllowedMentions::new());
        match ch.widen().send_message(http, msg).await {
            Ok(sent) => return Some((ch, sent.id)),
            Err(err) => {
                warn!(
                    guild_id = guild_id.get(),
                    channel_id = ch.get(),
                    error = %err,
                    "Failed to deliver safety flag abuse card to flag alert channel; checking mod-log fallback"
                );
            }
        }
    }

    if let Some(ml) = fallback
        && Some(ml) != preferred
    {
        let msg = v2_channel_message(card.into_components(), CreateAllowedMentions::new());
        match ml.widen().send_message(http, msg).await {
            Ok(sent) => return Some((ml, sent.id)),
            Err(err) => {
                warn!(
                    guild_id = guild_id.get(),
                    channel_id = ml.get(),
                    error = %err,
                    "Failed to deliver safety flag abuse card to mod-log fallback channel"
                );
            }
        }
    }

    None
}

async fn is_user_staff_or_unverified_in_guild(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    handle: Option<&crate::state::DiscordHandle>,
) -> bool {
    if state.config.bot_owner_ids.contains(&user_id) {
        return true;
    }
    let Some(handle) = handle else {
        if state.config.discord_bot_token.is_some() {
            warn!(
                guild_id,
                user_id,
                "Discord bot is disconnected; failing closed on staff exemption check for false-alarm evaluation"
            );
            return true;
        }
        return false;
    };
    let gcfg = state.guild_config(guild_id).await;
    let gid = GuildId::new(guild_id);
    let uid = UserId::new(user_id);
    if cached_user_is_staff_moderator(&handle.cache, gid, uid, state, &gcfg) {
        return true;
    }
    match gid.member(&handle.http, uid).await {
        Ok(member) => member_is_staff_moderator(&handle.cache, gid, &member, state, &gcfg),
        Err(serenity::Error::Http(ref e))
            if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
        {
            false
        }
        Err(err) => {
            warn!(
                guild_id,
                user_id,
                error = %err,
                "Failed to verify reporter staff status with Discord; failing closed on false-alarm evaluation"
            );
            true
        }
    }
}

fn guild_name_from_cache(handle: Option<&crate::state::DiscordHandle>, guild_id: u64) -> String {
    handle
        .and_then(|h| {
            h.cache
                .guild(GuildId::new(guild_id))
                .map(|g| g.name.to_string())
        })
        .unwrap_or_else(|| "the server".to_string())
}

// ── Runtime Triggers: Velocity, Repeat Patterns & Auto-Restrict ─────────────

async fn evaluate_and_trigger_channel_velocity(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    channel_id: GenericChannelId,
    trigger_flag_id: Option<i64>,
    settings: &SafetyFlagSettings,
) {
    if !settings.velocity_escalation_enabled {
        return;
    }
    let gid = guild_id.get();
    let cid = channel_id.get();
    let now_utc = Utc::now();
    let now_inst = Instant::now();
    let window_since = now_utc - ChronoDuration::minutes(settings.velocity_window_minutes);
    let cooldown_since = now_utc - ChronoDuration::minutes(settings.velocity_cooldown_minutes);
    let last_escalation_at = match flag_abuse::get_latest_channel_abuse_event_created_at(
        &state.pool,
        gid,
        EVENT_CHANNEL_VELOCITY,
        cid,
    )
    .await
    {
        Ok(ts) => ts,
        Err(err) => {
            warn!(guild_id = gid, channel_id = cid, error = %err, "Failed to query latest channel velocity escalation watermark");
            return;
        }
    };
    let effective_window_since = compute_effective_window_since(window_since, last_escalation_at);

    let persisted = match flag_abuse::list_recent_channel_flags(
        &state.pool,
        gid,
        cid,
        effective_window_since,
    )
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            warn!(guild_id = gid, channel_id = cid, error = %err, "Failed to load channel flags for velocity check");
            return;
        }
    };
    let has_recent_escalation = flag_abuse::has_recent_channel_abuse_event(
        &state.pool,
        gid,
        EVENT_CHANNEL_VELOCITY,
        cid,
        cooldown_since,
    )
    .await
    .unwrap_or(true);
    let has_recent_red_flag =
        flag_abuse::has_recent_channel_red_flag(&state.pool, gid, cid, cooldown_since)
            .await
            .unwrap_or(true);

    let persisted_reporter_ids: Vec<u64> = persisted
        .iter()
        .filter_map(|r| from_db_id(r.moderator_id).map(|n| n.get()))
        .collect();
    let corroborating_reporter_ids = state.recent_flag_channel_velocity_attempts(
        gid,
        cid,
        now_inst,
        Duration::from_secs((settings.velocity_window_minutes.max(1) as u64) * 60),
    );

    let Some(trigger) = evaluate_channel_velocity(&VelocityEvalInput {
        enabled: settings.velocity_escalation_enabled,
        threshold: settings.velocity_threshold,
        distinct_reporters_min: settings.velocity_distinct_reporters_min,
        persisted_reporter_ids,
        corroborating_reporter_ids,
        has_recent_escalation,
        has_recent_red_flag,
    }) else {
        return;
    };

    // Clear buffered corroborating attempts immediately upon escalation so stale attempts
    // can never carry over into a later window and trigger repeat escalations (`MOD-10`).
    state.flag_channel_velocity_attempts.remove(&(gid, cid));

    let latest_flag_id = trigger_flag_id.or_else(|| persisted.first().map(|r| r.id));
    let summary = format!(
        "Channel velocity auto-escalation: {} flags from {} distinct reporters in {}m (threshold {}).",
        trigger.total_count,
        trigger.distinct_reporters,
        settings.velocity_window_minutes,
        trigger.threshold
    );

    let event_row = match flag_abuse::record_abuse_event(
        &state.pool,
        &NewFlagAbuseEvent {
            guild_id: gid,
            event_type: EVENT_CHANNEL_VELOCITY,
            channel_id: Some(cid),
            user_id: None,
            trigger_flag_id: latest_flag_id,
            window_count: trigger.total_count,
            distinct_count: trigger.distinct_reporters,
            threshold: trigger.threshold,
            summary: &summary,
            auto_restricted: false,
        },
    )
    .await
    {
        Ok(row) => Some(row),
        Err(err) => {
            error!(guild_id = gid, channel_id = cid, error = %err, "Failed to persist channel velocity escalation event");
            None
        }
    };

    let _ = db::moderation::record_case(
        &state.pool,
        gid,
        "flag_velocity_escalated",
        None,
        Some(cid),
        0,
        &summary,
        "conduct",
        0,
        None,
    )
    .await;

    // Post anonymous public Red pause notice (zero reporter identities or counts).
    let public_card = vec![container(
        Color::RED,
        vec![text(PUBLIC_RED_ESCALATED_NOTIFIED)],
    )];
    let mut public_msg = match channel_id
        .send_message(
            http,
            v2_channel_message(public_card, CreateAllowedMentions::new()),
        )
        .await
    {
        Ok(m) => Some(m),
        Err(err) => {
            warn!(guild_id = gid, channel_id = cid, error = %err, "Failed to post velocity escalation public Red card");
            None
        }
    };

    // Update channel dedup state to Red so subsequent Yellow flags respect the escalated pause.
    state
        .flag_channel_cooldowns
        .insert((gid, cid), (Instant::now(), FlagType::Red));

    let gcfg = state.guild_config(gid).await;
    let alert_channel =
        resolve_verified_staff_channel(http, Some(cache), gid, gcfg.flag_alert_channel_id).await;
    let mod_log_channel =
        resolve_verified_staff_channel(http, Some(cache), gid, gcfg.mod_log_channel_id).await;
    let mod_roles: Vec<RoleId> = gcfg
        .flag_moderator_role_ids
        .iter()
        .copied()
        .map(RoleId::new)
        .collect();

    let jump_url = public_msg
        .as_ref()
        .map(|m| m.id.link(channel_id, Some(guild_id)).to_string());

    let build_velocity_container = || {
        let mut buttons = Vec::new();
        if let Some(ref url) = jump_url {
            buttons.push(CreateButton::new_link(url.clone()).label("Jump to Notice"));
        }
        if let Some(fid) = latest_flag_id {
            buttons.push(resolve_item_button(fid, false));
        }
        let mut children = vec![
            text(format!(
                "### 🚨 Multiple Flags in Quick Succession\n\
                 <#{cid}> reached **{} flags** from **{} distinct reporters** within **{} minutes** (threshold: {}).",
                trigger.total_count,
                trigger.distinct_reporters,
                settings.velocity_window_minutes,
                trigger.threshold
            )),
            divider(),
            text(
                "An anonymous Red pause notice has been posted in the channel automatically. Reporter identities remain private.",
            ),
        ];
        if !buttons.is_empty() {
            children.push(divider());
            children.push(button_row(buttons));
        }
        container(Color::DARK_RED, children)
    };

    let build_alert_message = |with_ping: bool| {
        if with_ping && !mod_roles.is_empty() {
            let mentions = mod_roles
                .iter()
                .map(|r| format!("<@&{}>", r.get()))
                .collect::<Vec<_>>()
                .join(" ");
            let banner =
                format!("🚨 Multiple rapid flags in <#{cid}> need staff attention: {mentions}");
            v2_channel_message(
                vec![
                    CreateComponent::TextDisplay(CreateTextDisplay::new(banner)),
                    build_velocity_container(),
                ],
                CreateAllowedMentions::new().roles(mod_roles.clone()),
            )
        } else {
            v2_channel_message(
                vec![build_velocity_container()],
                CreateAllowedMentions::new(),
            )
        }
    };

    let mut channel_posted = false;
    let mut alert_target_saved: Option<(ChannelId, serenity::MessageId)> = None;
    if let Some(ch) = alert_channel {
        match ch
            .widen()
            .send_message(http, build_alert_message(true))
            .await
        {
            Ok(sent) => {
                channel_posted = true;
                alert_target_saved = Some((ch, sent.id));
            }
            Err(err) => {
                warn!(
                    guild_id = gid,
                    channel_id = ch.get(),
                    error = %err,
                    "Failed to post velocity escalation staff alert to dedicated alert channel; checking mod-log fallback"
                );
            }
        }
    }
    if !channel_posted
        && let Some(ml_ch) = mod_log_channel
        && Some(ml_ch) != alert_channel
    {
        match ml_ch
            .widen()
            .send_message(http, build_alert_message(true))
            .await
        {
            Ok(sent) => {
                channel_posted = true;
                alert_target_saved = Some((ml_ch, sent.id));
            }
            Err(err) => {
                warn!(
                    guild_id = gid,
                    channel_id = ml_ch.get(),
                    error = %err,
                    "Failed to post velocity escalation staff alert to mod-log fallback channel"
                );
            }
        }
    }

    if let (Some(ev), Some((ch, msg_id))) = (&event_row, alert_target_saved) {
        let _ = flag_abuse::set_abuse_event_alert_message(
            &state.pool,
            gid,
            ev.id,
            ch.get(),
            msg_id.get(),
        )
        .await;
    }

    let notify_ids = gcfg.flag_notify_user_ids.clone();
    let notified: usize = stream::iter(notify_ids.iter().copied())
        .map(|uid| {
            let payload = v2_channel_message(
                vec![build_velocity_container()],
                CreateAllowedMentions::new(),
            );
            async move {
                match UserId::new(uid).create_dm_channel(http).await {
                    Ok(dm) => usize::from(dm.id.widen().send_message(http, payload).await.is_ok()),
                    Err(_) => 0usize,
                }
            }
        })
        .buffer_unordered(4)
        .fold(0usize, |acc, n| async move { acc + n })
        .await;

    if !channel_posted
        && notified == 0
        && let Some(ref mut sent_pub) = public_msg
    {
        let ask_mod_ready = crate::bot::is_ask_mod_ready(&state.pool, gid).await;
        let fallback_card = vec![container(
            Color::RED,
            vec![text(public_red_escalated_unnotified_text(ask_mod_ready))],
        )];
        let _ = sent_pub
            .edit(
                http,
                EditMessage::new()
                    .flags(MessageFlags::IS_COMPONENTS_V2)
                    .components(fallback_card)
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn apply_auto_restriction(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    source: &str,
    reason: &str,
    trigger_summary: &str,
    settings: &SafetyFlagSettings,
    handle: Option<&crate::state::DiscordHandle>,
) -> Option<FlagRestrictionRow> {
    let mut created = match flag_abuse::create_restriction(
        &state.pool,
        &NewFlagRestriction {
            guild_id,
            user_id,
            source,
            moderator_id: 0,
            reason,
            trigger_summary: Some(trigger_summary),
            case_id: None,
            duration_hours: settings.auto_restrict_duration_hours,
        },
    )
    .await
    {
        Ok(row) => row,
        Err(FlagAbuseError::Conflict(_)) => return None,
        Err(err) => {
            error!(guild_id, user_id, error = %err, "Failed to insert automatic safety flag restriction");
            return None;
        }
    };

    if let Ok(case_id) = db::moderation::record_case(
        &state.pool,
        guild_id,
        "flag_restricted",
        Some(user_id),
        None,
        0,
        &format!("Automatic flag restriction ({source}): {reason}"),
        "conduct",
        0,
        Some(settings.auto_restrict_duration_hours * 60),
    )
    .await
    {
        let _ =
            flag_abuse::set_restriction_case_id(&state.pool, guild_id, created.id, case_id).await;
        created.case_id = Some(case_id);
    }

    let target_label = handle
        .and_then(|h| {
            h.cache.guild(GuildId::new(guild_id)).and_then(|g| {
                g.members
                    .get(&UserId::new(user_id))
                    .map(|m| m.display_name().to_string())
            })
        })
        .unwrap_or_else(|| format!("User {user_id}"));
    db::admin_audit::record(
        &state.pool,
        db::admin_audit::AuditEntry::new(
            guild_id,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.flag_restriction_imposed",
            format!(
                "Automatically imposed {}h safety flag restriction on {target_label}",
                settings.auto_restrict_duration_hours
            ),
        )
        .system_actor()
        .target_member(user_id, &target_label)
        .details(serde_json::json!({
            "restriction_id": created.id,
            "case_id": created.case_id,
            "duration_hours": settings.auto_restrict_duration_hours,
            "automatic": true,
            "source": source,
        })),
    )
    .await;

    if let Some(handle) = handle {
        let guild_name = guild_name_from_cache(Some(handle), guild_id);
        let ask_mod_ready = crate::bot::is_ask_mod_ready(&state.pool, guild_id).await;
        let dm_sent = if settings.dm_on_restriction_change {
            send_restriction_imposed_dm_v2_with_ask_mod(
                &handle.http,
                UserId::new(user_id),
                &guild_name,
                &created,
                ask_mod_ready,
            )
            .await
        } else {
            false
        };
        let dm_status = if !settings.dm_on_restriction_change {
            "Disabled by guild policy"
        } else if dm_sent {
            "DM sent"
        } else {
            "Could not DM (DMs off)"
        };

        let mut card = ModLogCard::new("⏸️ Channel Flag Access Paused (Automatic)", Color::RED)
            .field("Member", format!("<@{user_id}> (`{user_id}`)"))
            .field("Source", source_display_label(source))
            .field(
                "Duration",
                format!("{}h", settings.auto_restrict_duration_hours),
            )
            .field(
                "Expires",
                format_expiry_discord_timestamp(&created.expires_at),
            )
            .field("DM Notice", dm_status)
            .field("Trigger Summary", trigger_summary)
            .block("Member-Facing Reason", &created.reason)
            .button(lift_restriction_button(guild_id, user_id));
        if let Some(cid) = created.case_id {
            card = card.field("Case", format!("#{cid}"));
        }
        post_flag_abuse_staff_card(
            &handle.http,
            Some(&handle.cache),
            state,
            GuildId::new(guild_id),
            card,
        )
        .await;
    }

    Some(created)
}

fn format_channel_list(channel_ids: &[u64]) -> String {
    if channel_ids.is_empty() {
        return "None recorded".to_string();
    }
    let shown: Vec<String> = channel_ids
        .iter()
        .take(5)
        .map(|cid| format!("<#{cid}>"))
        .collect();
    if channel_ids.len() > 5 {
        format!("{} (+{} more)", shown.join(", "), channel_ids.len() - 5)
    } else {
        shown.join(", ")
    }
}

/// Evaluate velocity auto-escalation and reporter repeat-pattern detection after a channel flag persists.
#[allow(clippy::too_many_arguments)]
pub async fn on_channel_flag_persisted(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    channel_id: GenericChannelId,
    reporter_id: u64,
    flag_type: FlagType,
    flag_id: Option<i64>,
    is_staff: bool,
) {
    let gid = guild_id.get();
    let lock = state.flag_abuse_lock_for(gid);
    let _guard = lock.lock().await;

    let settings = match flag_abuse::get_settings(&state.pool, gid).await {
        Ok(s) => s,
        Err(err) => {
            warn!(guild_id = gid, error = %err, "Failed to load safety flag settings; skipping abuse checks");
            return;
        }
    };

    if flag_type == FlagType::Yellow {
        evaluate_and_trigger_channel_velocity(
            http, cache, state, guild_id, channel_id, flag_id, &settings,
        )
        .await;
    }

    if is_staff {
        return;
    }

    let now_utc = Utc::now();
    let handle = state.discord_handle().await;
    let cooldown_since = now_utc - ChronoDuration::minutes(settings.pattern_alert_cooldown_minutes);
    let already_restricted = flag_abuse::get_active_restriction(&state.pool, gid, reporter_id)
        .await
        .ok()
        .flatten()
        .is_some();
    let last_restriction_at = match flag_abuse::get_latest_restriction_created_at(
        &state.pool,
        gid,
        reporter_id,
    )
    .await
    {
        Ok(ts) => ts,
        Err(err) => {
            warn!(
                guild_id = gid,
                reporter_id,
                error = %err,
                "Failed to query latest flag restriction watermark; skipping repeat-pattern evaluation"
            );
            return;
        }
    };

    // 1. Burst detection (excludes flags predating a served or staff-lifted restriction)
    let burst_since = compute_effective_window_since(
        now_utc - ChronoDuration::minutes(settings.burst_window_minutes),
        last_restriction_at,
    );
    if let Ok(raw_burst) =
        flag_abuse::list_reporter_recent_channel_flags(&state.pool, gid, reporter_id, burst_since)
            .await
    {
        let burst_samples: Vec<ReporterFlagSample> = raw_burst
            .iter()
            .map(|r| ReporterFlagSample {
                channel_id: r.channel_id.and_then(from_db_id).map(|n| n.get()),
                warning_type: r.warning_type.clone(),
                created_at_unix: parse_rfc3339_unix(&r.created_at)
                    .unwrap_or_else(|| now_utc.timestamp()),
            })
            .collect();
        let has_recent_burst_alert = flag_abuse::has_recent_user_abuse_event(
            &state.pool,
            gid,
            EVENT_MEMBER_BURST,
            reporter_id,
            cooldown_since,
        )
        .await
        .unwrap_or(false);

        if let Some(decision) = evaluate_burst_pattern(
            &settings,
            &burst_samples,
            has_recent_burst_alert,
            already_restricted,
        ) {
            let channels: Vec<u64> = burst_samples
                .iter()
                .filter_map(|s| s.channel_id)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let trigger_summary = format!(
                "{} channel flags across {} channel(s) in {}m (alert threshold {}, auto-restrict threshold {}).",
                decision.effective_count,
                decision.distinct_channels,
                settings.burst_window_minutes,
                settings.burst_threshold,
                settings.auto_restrict_burst_threshold
            );

            let auto_restricted_row = if decision.should_auto_restrict {
                apply_auto_restriction(
                    state,
                    gid,
                    reporter_id,
                    SOURCE_AUTO_BURST,
                    "Temporarily paused after rapid repeated safety flagging.",
                    &trigger_summary,
                    &settings,
                    handle.as_ref(),
                )
                .await
            } else {
                None
            };
            let did_auto_restrict = auto_restricted_row.is_some();

            if decision.should_alert {
                let ev = flag_abuse::record_abuse_event(
                    &state.pool,
                    &NewFlagAbuseEvent {
                        guild_id: gid,
                        event_type: EVENT_MEMBER_BURST,
                        channel_id: Some(channel_id.get()),
                        user_id: Some(reporter_id),
                        trigger_flag_id: flag_id,
                        window_count: decision.effective_count,
                        distinct_count: decision.distinct_channels,
                        threshold: settings.burst_threshold,
                        summary: &trigger_summary,
                        auto_restricted: did_auto_restrict,
                    },
                )
                .await
                .ok();

                let _ = db::moderation::record_case(
                    &state.pool,
                    gid,
                    "flag_pattern_alert",
                    Some(reporter_id),
                    Some(channel_id.get()),
                    0,
                    &format!("Burst flagging pattern detected: {trigger_summary}"),
                    "conduct",
                    0,
                    None,
                )
                .await;

                let mut card = ModLogCard::new("⚠️ Repeat Flag Activity Detected", Color::ORANGE)
                    .field("Member", format!("<@{reporter_id}> (`{reporter_id}`)"))
                    .field("Pattern", "Flagging Burst")
                    .field(
                        "Activity",
                        format!(
                            "{} flags in {}m (threshold {})",
                            decision.effective_count,
                            settings.burst_window_minutes,
                            settings.burst_threshold
                        ),
                    )
                    .field("Flagged Channels", format_channel_list(&channels));
                if did_auto_restrict {
                    card = card.field(
                        "Auto-Action",
                        format!(
                            "⏸️ Automatically paused for {}h",
                            settings.auto_restrict_duration_hours
                        ),
                    );
                } else if !already_restricted {
                    card = card.button(restrict_member_button(gid, reporter_id));
                }

                if let Some((ch_id, msg_id)) =
                    post_flag_abuse_staff_card(http, Some(cache), state, guild_id, card).await
                    && let Some(ev_row) = ev
                {
                    let _ = flag_abuse::set_abuse_event_alert_message(
                        &state.pool,
                        gid,
                        ev_row.id,
                        ch_id.get(),
                        msg_id.get(),
                    )
                    .await;
                }
            }
        }
    }

    // 2. Cross-channel spread detection (excludes flags predating a served or staff-lifted restriction)
    let cross_since = compute_effective_window_since(
        now_utc - ChronoDuration::minutes(settings.cross_channel_window_minutes),
        last_restriction_at,
    );
    if let Ok(raw_cross) =
        flag_abuse::list_reporter_recent_channel_flags(&state.pool, gid, reporter_id, cross_since)
            .await
    {
        let cross_samples: Vec<ReporterFlagSample> = raw_cross
            .iter()
            .map(|r| ReporterFlagSample {
                channel_id: r.channel_id.and_then(from_db_id).map(|n| n.get()),
                warning_type: r.warning_type.clone(),
                created_at_unix: parse_rfc3339_unix(&r.created_at)
                    .unwrap_or_else(|| now_utc.timestamp()),
            })
            .collect();
        let has_recent_cross_alert = flag_abuse::has_recent_user_abuse_event(
            &state.pool,
            gid,
            EVENT_MEMBER_CROSS_CHANNEL,
            reporter_id,
            cooldown_since,
        )
        .await
        .unwrap_or(false);

        if let Some(decision) =
            evaluate_cross_channel_pattern(&settings, &cross_samples, has_recent_cross_alert)
        {
            let summary = format!(
                "Flagged {} distinct channels ({} total flags) in {}m (threshold {}).",
                decision.distinct_channels,
                decision.total_flags,
                settings.cross_channel_window_minutes,
                settings.cross_channel_threshold
            );
            let ev = flag_abuse::record_abuse_event(
                &state.pool,
                &NewFlagAbuseEvent {
                    guild_id: gid,
                    event_type: EVENT_MEMBER_CROSS_CHANNEL,
                    channel_id: Some(channel_id.get()),
                    user_id: Some(reporter_id),
                    trigger_flag_id: flag_id,
                    window_count: decision.total_flags,
                    distinct_count: decision.distinct_channels,
                    threshold: settings.cross_channel_threshold,
                    summary: &summary,
                    auto_restricted: false,
                },
            )
            .await
            .ok();

            let _ = db::moderation::record_case(
                &state.pool,
                gid,
                "flag_pattern_alert",
                Some(reporter_id),
                Some(channel_id.get()),
                0,
                &format!("Cross-channel flagging pattern detected: {summary}"),
                "conduct",
                0,
                None,
            )
            .await;

            let is_restricted_now =
                flag_abuse::get_active_restriction(&state.pool, gid, reporter_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some();

            let mut card = ModLogCard::new("⚠️ Repeat Flag Activity Detected", Color::ORANGE)
                .field("Member", format!("<@{reporter_id}> (`{reporter_id}`)"))
                .field("Pattern", "Cross-Channel Flagging")
                .field(
                    "Activity",
                    format!(
                        "{} distinct channels ({} flags) in {}m (threshold {})",
                        decision.distinct_channels,
                        decision.total_flags,
                        settings.cross_channel_window_minutes,
                        settings.cross_channel_threshold
                    ),
                )
                .field(
                    "Flagged Channels",
                    format_channel_list(&decision.channel_ids),
                );
            if !is_restricted_now {
                card = card.button(restrict_member_button(gid, reporter_id));
            }
            if let Some((ch_id, msg_id)) =
                post_flag_abuse_staff_card(http, Some(cache), state, guild_id, card).await
                && let Some(ev_row) = ev
            {
                let _ = flag_abuse::set_abuse_event_alert_message(
                    &state.pool,
                    gid,
                    ev_row.id,
                    ch_id.get(),
                    msg_id.get(),
                )
                .await;
            }
        }
    }
}

/// Record a corroborating dedup-blocked `/yellow` attempt from a non-staff member and evaluate
/// channel velocity auto-escalation under the per-guild lock.
pub async fn on_dedup_blocked_yellow_attempt(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    channel_id: GenericChannelId,
    reporter_id: u64,
) {
    let gid = guild_id.get();
    let lock = state.flag_abuse_lock_for(gid);
    let _guard = lock.lock().await;

    let settings = match flag_abuse::get_settings(&state.pool, gid).await {
        Ok(s) => s,
        Err(err) => {
            warn!(guild_id = gid, error = %err, "Failed to load safety flag settings on dedup attempt");
            return;
        }
    };
    if !settings.velocity_escalation_enabled {
        return;
    }

    let window = Duration::from_secs((settings.velocity_window_minutes.max(1) as u64) * 60);
    if !state.record_flag_channel_velocity_attempt(
        gid,
        channel_id.get(),
        reporter_id,
        Instant::now(),
        window,
    ) {
        return;
    }

    evaluate_and_trigger_channel_velocity(
        http, cache, state, guild_id, channel_id, None, &settings,
    )
    .await;
}

/// Evaluate repeat false-alarm detection and optional automatic restriction whenever a channel flag
/// is resolved with `resolution_outcome = 'false_alarm'` (Discord modal, `/resolve-flag`, or Web).
pub async fn on_channel_flag_resolved(
    state: &AppState,
    guild_id: u64,
    existing: &WarningRow,
    outcome: Option<&str>,
) {
    if existing.user_id.is_some() || outcome != Some("false_alarm") {
        return;
    }
    let Some(reporter_nz) = from_db_id(existing.moderator_id) else {
        return;
    };
    let reporter_id = reporter_nz.get();

    let handle = state.discord_handle().await;
    if is_user_staff_or_unverified_in_guild(state, guild_id, reporter_id, handle.as_ref()).await {
        return;
    }

    let lock = state.flag_abuse_lock_for(guild_id);
    let _guard = lock.lock().await;

    let settings = match flag_abuse::get_settings(&state.pool, guild_id).await {
        Ok(s) => s,
        Err(err) => {
            warn!(guild_id, error = %err, "Failed to load safety flag settings after false-alarm resolution");
            return;
        }
    };

    let now_utc = Utc::now();
    let window_since = now_utc - ChronoDuration::days(settings.false_alarm_window_days);
    let cooldown_since = now_utc - ChronoDuration::minutes(settings.pattern_alert_cooldown_minutes);
    let last_restriction_at = match flag_abuse::get_latest_restriction_created_at(
        &state.pool,
        guild_id,
        reporter_id,
    )
    .await
    {
        Ok(ts) => ts,
        Err(err) => {
            warn!(
                guild_id,
                reporter_id,
                error = %err,
                "Failed to query latest flag restriction watermark; skipping false-alarm evaluation"
            );
            return;
        }
    };
    let effective_since = compute_effective_window_since(window_since, last_restriction_at);

    let false_alarms = match flag_abuse::list_reporter_recent_false_alarms(
        &state.pool,
        guild_id,
        reporter_id,
        effective_since,
    )
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            warn!(guild_id, reporter_id, error = %err, "Failed to query reporter false-alarm history");
            return;
        }
    };
    let false_alarm_count = false_alarms.len() as i64;
    let has_recent_alert = flag_abuse::has_recent_user_abuse_event(
        &state.pool,
        guild_id,
        EVENT_MEMBER_FALSE_ALARM,
        reporter_id,
        cooldown_since,
    )
    .await
    .unwrap_or(false);
    let already_restricted = flag_abuse::get_active_restriction(&state.pool, guild_id, reporter_id)
        .await
        .ok()
        .flatten()
        .is_some();

    let Some(decision) = evaluate_false_alarm_pattern(
        &settings,
        false_alarm_count,
        has_recent_alert,
        already_restricted,
    ) else {
        return;
    };

    let channels: Vec<u64> = false_alarms
        .iter()
        .filter_map(|r| r.channel_id.and_then(from_db_id).map(|n| n.get()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let trigger_summary = format!(
        "{} channel flags resolved as False Alarm in {}d (alert threshold {}, auto-restrict threshold {}).",
        decision.false_alarm_count,
        settings.false_alarm_window_days,
        settings.false_alarm_threshold,
        settings.auto_restrict_false_alarm_threshold
    );

    let auto_restricted_row = if decision.should_auto_restrict {
        apply_auto_restriction(
            state,
            guild_id,
            reporter_id,
            SOURCE_AUTO_FALSE_ALARM,
            "Temporarily paused after multiple channel flags were resolved as false alarms.",
            &trigger_summary,
            &settings,
            handle.as_ref(),
        )
        .await
    } else {
        None
    };
    let did_auto_restrict = auto_restricted_row.is_some();

    if decision.should_alert {
        let ev = flag_abuse::record_abuse_event(
            &state.pool,
            &NewFlagAbuseEvent {
                guild_id,
                event_type: EVENT_MEMBER_FALSE_ALARM,
                channel_id: existing.channel_id.and_then(from_db_id).map(|n| n.get()),
                user_id: Some(reporter_id),
                trigger_flag_id: Some(existing.id),
                window_count: decision.false_alarm_count,
                distinct_count: channels.len() as i64,
                threshold: settings.false_alarm_threshold,
                summary: &trigger_summary,
                auto_restricted: did_auto_restrict,
            },
        )
        .await
        .ok();

        let _ = db::moderation::record_case(
            &state.pool,
            guild_id,
            "flag_pattern_alert",
            Some(reporter_id),
            existing.channel_id.and_then(from_db_id).map(|n| n.get()),
            0,
            &format!("Repeat false-alarm pattern detected: {trigger_summary}"),
            "conduct",
            0,
            None,
        )
        .await;

        if let Some(ref handle) = handle {
            let mut card = ModLogCard::new("⚠️ Repeat Flag Activity Detected", Color::ORANGE)
                .field("Member", format!("<@{reporter_id}> (`{reporter_id}`)"))
                .field("Pattern", "Repeat False Alarms")
                .field(
                    "Activity",
                    format!(
                        "{} false alarms in {}d (threshold {})",
                        decision.false_alarm_count,
                        settings.false_alarm_window_days,
                        settings.false_alarm_threshold
                    ),
                )
                .field("Flagged Channels", format_channel_list(&channels));
            if did_auto_restrict {
                card = card.field(
                    "Auto-Action",
                    format!(
                        "⏸️ Automatically paused for {}h",
                        settings.auto_restrict_duration_hours
                    ),
                );
            } else if !already_restricted {
                card = card.button(restrict_member_button(guild_id, reporter_id));
            }
            if let Some((ch_id, msg_id)) = post_flag_abuse_staff_card(
                &handle.http,
                Some(&handle.cache),
                state,
                GuildId::new(guild_id),
                card,
            )
            .await
                && let Some(ev_row) = ev
            {
                let _ = flag_abuse::set_abuse_event_alert_message(
                    &state.pool,
                    guild_id,
                    ev_row.id,
                    ch_id.get(),
                    msg_id.get(),
                )
                .await;
            }
        }
    }
}

// ── Manual Impose & Lift Helpers (Discord Flows) ────────────────────────────

pub struct ManualRestrictionOutcome {
    pub restriction: FlagRestrictionRow,
    pub dm_sent: bool,
}

async fn verify_discord_target_can_be_restricted(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    actor: &Member,
    target_user_id: UserId,
) -> Result<(), String> {
    if target_user_id == actor.user.id {
        return Err("You cannot restrict your own safety flag access.".to_string());
    }
    let bot_id = cache.current_user().id;
    if target_user_id == bot_id {
        return Err("You cannot restrict this bot.".to_string());
    }
    let target_member = match cache
        .guild(guild_id)
        .and_then(|g| g.members.get(&target_user_id).cloned())
    {
        Some(m) => Some(m),
        None => match guild_id.member(http, target_user_id).await {
            Ok(m) => Some(m),
            Err(serenity::Error::Http(ref e))
                if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
            {
                None
            }
            Err(_) => {
                return Err(
                    "Could not verify that member's server roles right now. Please try again in a moment."
                        .to_string(),
                );
            }
        },
    };

    if let Some(ref target) = target_member {
        if target.user.bot() {
            return Err("Bots cannot be placed on a safety flag restriction.".to_string());
        }
        let gcfg = state.guild_config(guild_id.get()).await;
        if member_is_staff_moderator(cache, guild_id, target, state, &gcfg) {
            return Err(
                "Staff moderators and administrators are exempt and cannot be restricted."
                    .to_string(),
            );
        }
        check_hierarchy_for_actor(cache, bot_id, guild_id, actor, target)
            .map_err(|msg| msg.to_string())?;
    } else if state.config.bot_owner_ids.contains(&target_user_id.get()) {
        return Err("Bot owners cannot be placed on a safety flag restriction.".to_string());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn impose_manual_restriction(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    actor: &Member,
    target_user_id: UserId,
    duration_hours: i64,
    reason: &str,
    dm_member: bool,
) -> Result<ManualRestrictionOutcome, String> {
    verify_discord_target_can_be_restricted(http, cache, state, guild_id, actor, target_user_id)
        .await?;

    let gid = guild_id.get();
    let tid = target_user_id.get();
    let actor_uid = actor.user.id.get();

    let mut created = flag_abuse::create_restriction(
        &state.pool,
        &NewFlagRestriction {
            guild_id: gid,
            user_id: tid,
            source: SOURCE_MANUAL,
            moderator_id: actor_uid,
            reason,
            trigger_summary: None,
            case_id: None,
            duration_hours,
        },
    )
    .await
    .map_err(|err| err.to_string())?;

    if let Ok(case_id) = db::moderation::record_case(
        &state.pool,
        gid,
        "flag_restricted",
        Some(tid),
        None,
        actor_uid,
        &format!(
            "Manual flag restriction ({duration_hours}h): {}",
            created.reason
        ),
        "conduct",
        0,
        Some(duration_hours * 60),
    )
    .await
    {
        let _ = flag_abuse::set_restriction_case_id(&state.pool, gid, created.id, case_id).await;
        created.case_id = Some(case_id);
    }

    let target_label = cache
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&target_user_id)
                .map(|m| m.display_name().to_string())
        })
        .unwrap_or_else(|| format!("User {tid}"));
    db::admin_audit::record(
        &state.pool,
        crate::bot::audit_entry_for_user(
            &actor.user,
            gid,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.flag_restriction_imposed",
            format!("Imposed {duration_hours}h safety flag restriction on {target_label}"),
        )
        .target_member(tid, &target_label)
        .details(serde_json::json!({
            "restriction_id": created.id,
            "case_id": created.case_id,
            "duration_hours": duration_hours,
            "automatic": false,
            "source": SOURCE_MANUAL,
        })),
    )
    .await;

    let guild_name = cache
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());
    let ask_mod_ready = crate::bot::is_ask_mod_ready(&state.pool, gid).await;
    let dm_sent = if dm_member {
        send_restriction_imposed_dm_v2_with_ask_mod(
            http,
            target_user_id,
            &guild_name,
            &created,
            ask_mod_ready,
        )
        .await
    } else {
        false
    };
    let dm_status = if !dm_member {
        "Skipped"
    } else if dm_sent {
        "DM sent"
    } else {
        "Could not DM (DMs off)"
    };

    let mut card = ModLogCard::new("⏸️ Channel Flag Access Paused", Color::RED)
        .field("Member", format!("<@{tid}> (`{tid}`)"))
        .field("Source", source_display_label(SOURCE_MANUAL))
        .field("Issued By", format!("<@{actor_uid}>"))
        .field("Duration", format!("{duration_hours}h"))
        .field(
            "Expires",
            format_expiry_discord_timestamp(&created.expires_at),
        )
        .field("DM Notice", dm_status)
        .block("Reason", &created.reason)
        .button(lift_restriction_button(gid, tid));
    if let Some(cid) = created.case_id {
        card = card.field("Case", format!("#{cid}"));
    }
    post_flag_abuse_staff_card(http, Some(cache), state, guild_id, card).await;

    Ok(ManualRestrictionOutcome {
        restriction: created,
        dm_sent,
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn lift_manual_restriction(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    actor: &Member,
    target_user_id: UserId,
    reason: Option<&str>,
    dm_member: bool,
) -> Result<ManualRestrictionOutcome, String> {
    let gid = guild_id.get();
    let tid = target_user_id.get();
    let actor_uid = actor.user.id.get();
    let clean_reason = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Lifted early by staff");

    let Some(lifted) =
        flag_abuse::lift_active_restriction(&state.pool, gid, tid, actor_uid, clean_reason)
            .await
            .map_err(|err| err.to_string())?
    else {
        return Err("No active safety flag restriction was found for that member.".to_string());
    };

    let _ = db::moderation::record_case(
        &state.pool,
        gid,
        "flag_unrestricted",
        Some(tid),
        None,
        actor_uid,
        &format!(
            "Flag restriction #{} lifted early: {clean_reason}",
            lifted.id
        ),
        "conduct",
        0,
        None,
    )
    .await;

    let target_label = cache
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&target_user_id)
                .map(|m| m.display_name().to_string())
        })
        .unwrap_or_else(|| format!("User {tid}"));
    db::admin_audit::record(
        &state.pool,
        crate::bot::audit_entry_for_user(
            &actor.user,
            gid,
            db::admin_audit::AuditCategory::Moderation,
            "moderation.flag_restriction_lifted",
            format!(
                "Lifted safety flag restriction #{} for {target_label}",
                lifted.id
            ),
        )
        .target_member(tid, &target_label)
        .details(serde_json::json!({
            "restriction_id": lifted.id,
            "case_id": lifted.case_id,
            "automatic": false,
        })),
    )
    .await;

    let guild_name = cache
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());
    let ask_mod_ready = crate::bot::is_ask_mod_ready(&state.pool, gid).await;
    let dm_sent = if dm_member {
        let sent = send_restriction_restored_dm_v2_with_ask_mod(
            http,
            target_user_id,
            &guild_name,
            false,
            Some(clean_reason),
            ask_mod_ready,
        )
        .await;
        if sent {
            let _ = flag_abuse::mark_restore_notified(&state.pool, gid, lifted.id).await;
        }
        sent
    } else {
        false
    };
    let dm_status = if !dm_member {
        "Skipped"
    } else if dm_sent {
        "DM sent"
    } else {
        "Could not DM (DMs off)"
    };

    let card = ModLogCard::new("✅ Channel Flag Access Restored", Color::DARK_GREEN)
        .field("Member", format!("<@{tid}> (`{tid}`)"))
        .field("Restored By", format!("<@{actor_uid}>"))
        .field("DM Notice", dm_status)
        .block("Note", clean_reason);
    send_mod_log_v2(http, state, guild_id, card).await;

    Ok(ManualRestrictionOutcome {
        restriction: lifted,
        dm_sent,
    })
}

// ── Background Auto-Restore Worker ──────────────────────────────────────────

/// Atomically sweep expired safety flag restrictions for a single guild, logging restoration
/// and delivering optional `#mod-log` / member DM notifications when Discord is connected.
pub async fn sweep_expired_restrictions_for_guild(
    state: &AppState,
    guild_id: u64,
) -> flag_abuse::FlagAbuseResult<Vec<FlagRestrictionRow>> {
    let claimed = flag_abuse::claim_expired_restrictions(&state.pool, guild_id).await?;
    if claimed.is_empty() {
        return Ok(claimed);
    }

    let settings = flag_abuse::get_settings(&state.pool, guild_id)
        .await
        .unwrap_or_else(|_| SafetyFlagSettings::defaults_for_guild(guild_id));
    let handle = state.discord_handle().await;
    let guild_name = guild_name_from_cache(handle.as_ref(), guild_id);

    for row in &claimed {
        let Some(uid_nz) = from_db_id(row.user_id) else {
            continue;
        };
        let uid = uid_nz.get();
        let _ = db::moderation::record_case(
            &state.pool,
            guild_id,
            "flag_unrestricted",
            Some(uid),
            None,
            0,
            &format!(
                "Temporary flag restriction #{} expired automatically",
                row.id
            ),
            "conduct",
            0,
            None,
        )
        .await;

        let target_label = handle
            .as_ref()
            .and_then(|h| {
                h.cache.guild(GuildId::new(guild_id)).and_then(|g| {
                    g.members
                        .get(&UserId::new(uid))
                        .map(|m| m.display_name().to_string())
                })
            })
            .unwrap_or_else(|| format!("User {uid}"));
        db::admin_audit::record(
            &state.pool,
            db::admin_audit::AuditEntry::new(
                guild_id,
                db::admin_audit::AuditCategory::Moderation,
                "moderation.flag_restriction_expired",
                format!(
                    "Safety flag restriction #{} expired automatically for {target_label}",
                    row.id
                ),
            )
            .system_actor()
            .target_member(uid, &target_label)
            .details(serde_json::json!({
                "restriction_id": row.id,
                "case_id": row.case_id,
                "automatic": true,
                "source": row.source,
            })),
        )
        .await;

        if let Some(ref handle) = handle {
            let ask_mod_ready = crate::bot::is_ask_mod_ready(&state.pool, guild_id).await;
            let dm_sent = if settings.dm_on_restriction_change {
                let sent = send_restriction_restored_dm_v2_with_ask_mod(
                    &handle.http,
                    UserId::new(uid),
                    &guild_name,
                    true,
                    None,
                    ask_mod_ready,
                )
                .await;
                if sent {
                    let _ = flag_abuse::mark_restore_notified(&state.pool, guild_id, row.id).await;
                }
                sent
            } else {
                false
            };
            let dm_status = if !settings.dm_on_restriction_change {
                "Disabled by guild policy"
            } else if dm_sent {
                "DM sent"
            } else {
                "Could not DM (DMs off)"
            };
            let card = ModLogCard::new(
                "✅ Channel Flag Access Restored (Expired)",
                Color::DARK_GREEN,
            )
            .field("Member", format!("<@{uid}> (`{uid}`)"))
            .field("Restored By", "Automatic Expiry")
            .field("DM Notice", dm_status)
            .block("Original Reason", &row.reason);
            send_mod_log_v2(&handle.http, state, GuildId::new(guild_id), card).await;
            info!(
                guild_id,
                user_id = uid,
                restriction_id = row.id,
                "Restored expired safety flag restriction"
            );
        }
    }

    Ok(claimed)
}

/// Background worker ticking every 60 seconds to automatically mark expired safety flag
/// restrictions as lifted, post `#mod-log` restoration cards, and notify members.
pub fn spawn_flag_restriction_expiry_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = interval.tick() => {
                    if state.discord_handle().await.is_none() {
                        continue;
                    }
                    let active_guilds = state.active_guild_ids().await;
                    for gid in active_guilds {
                        if state.shutdown.is_cancelled() {
                            break;
                        }
                        if let Err(err) = sweep_expired_restrictions_for_guild(&state, gid).await {
                            warn!(guild_id = gid, error = %err, "Flag restriction expiry sweep failed");
                        }
                        let _ = db::jobs::record_run(&state.pool, gid, JOB_FLAG_RESTRICTION_EXPIRY).await;
                    }
                }
            }
        }
    });
}

// ── Interactive Staff Card Buttons & Modals V2 ──────────────────────────────

async fn resolve_staff_actor(
    ctx: &serenity::Context,
    guild_id: GuildId,
    user_id: UserId,
    interaction_member: Option<&Member>,
    state: &AppState,
) -> Option<Member> {
    let member = if let Some(m) = interaction_member
        && m.user.id == user_id
        && m.guild_id == guild_id
    {
        m.clone()
    } else if let Some(cached) = ctx
        .cache
        .guild(guild_id)
        .and_then(|g| g.members.get(&user_id).cloned())
    {
        cached
    } else {
        guild_id.member(&ctx.http, user_id).await.ok()?
    };
    let gcfg = state.guild_config(guild_id.get()).await;
    member_is_staff_moderator(&ctx.cache, guild_id, &member, state, &gcfg).then_some(member)
}

fn parse_guild_user_pair(raw: &str) -> Option<(u64, u64)> {
    let (g, u) = raw.split_once('_')?;
    let gid = g.parse::<u64>().ok().filter(|&v| v > 0)?;
    let uid = u.parse::<u64>().ok().filter(|&v| v > 0)?;
    Some((gid, uid))
}

async fn reply_comp_ephemeral(
    http: &serenity::Http,
    comp: &ComponentInteraction,
    msg: impl Into<String>,
) {
    let _ = comp
        .create_response(
            http,
            CreateInteractionResponse::Message(
                CreateInteractionResponseMessage::new()
                    .content(msg.into())
                    .ephemeral(true)
                    .allowed_mentions(CreateAllowedMentions::new()),
            ),
        )
        .await;
}

async fn disable_card_button(
    http: &serenity::Http,
    msg: &Message,
    target_id: &str,
    done_id: &str,
    label: &str,
    accent: Option<Color>,
) {
    let is_v2 = msg
        .flags
        .is_some_and(|f| f.contains(MessageFlags::IS_COMPONENTS_V2));
    if let Some(updated) = disable_button_in_v2_components(
        &msg.components,
        target_id,
        done_id,
        label,
        is_v2.then_some(accent).flatten(),
    ) {
        let mut edit = EditMessage::new().components(updated);
        if is_v2 {
            edit = edit
                .flags(MessageFlags::IS_COMPONENTS_V2)
                .allowed_mentions(CreateAllowedMentions::new());
        }
        let _ = msg.clone().edit(http, edit).await;
    }
}

/// Dispatcher for `flag_abuse_restrict_*` and `flag_abuse_lift_*` buttons and Modals V2.
/// Returns `true` when the interaction was handled.
pub async fn handle_flag_abuse_interaction(
    ctx: &serenity::Context,
    interaction: &Interaction,
    state: &AppState,
) -> bool {
    match interaction {
        Interaction::Component(comp) => {
            if let Some(rest) = comp
                .data
                .custom_id
                .strip_prefix(BTN_FLAG_ABUSE_RESTRICT_PREFIX)
            {
                handle_restrict_button(ctx, comp, rest, state).await;
                return true;
            }
            if let Some(rest) = comp.data.custom_id.strip_prefix(BTN_FLAG_ABUSE_LIFT_PREFIX) {
                handle_lift_button(ctx, comp, rest, state).await;
                return true;
            }
            false
        }
        Interaction::Modal(modal) => {
            if let Some(rest) = modal
                .data
                .custom_id
                .strip_prefix(MODAL_FLAG_ABUSE_RESTRICT_PREFIX)
            {
                handle_restrict_modal(ctx, modal, rest, state).await;
                return true;
            }
            if let Some(rest) = modal
                .data
                .custom_id
                .strip_prefix(MODAL_FLAG_ABUSE_LIFT_PREFIX)
            {
                handle_lift_modal(ctx, modal, rest, state).await;
                return true;
            }
            false
        }
        _ => false,
    }
}

async fn handle_restrict_button(
    ctx: &serenity::Context,
    comp: &ComponentInteraction,
    rest: &str,
    state: &AppState,
) {
    let Some((gid, target_uid)) = parse_guild_user_pair(rest) else {
        reply_comp_ephemeral(&ctx.http, comp, "That button is no longer valid.").await;
        return;
    };
    if comp.guild_id.is_some_and(|g| g.get() != gid) || !state.is_guild_allowed(gid) {
        reply_comp_ephemeral(&ctx.http, comp, "This action belongs to another server.").await;
        return;
    }
    let guild_id = GuildId::new(gid);
    let Some(actor) =
        resolve_staff_actor(ctx, guild_id, comp.user.id, comp.member.as_deref(), state).await
    else {
        reply_comp_ephemeral(
            &ctx.http,
            comp,
            "Only moderators can restrict safety flag access.",
        )
        .await;
        return;
    };

    if let Err(msg) = verify_discord_target_can_be_restricted(
        &ctx.http,
        &ctx.cache,
        state,
        guild_id,
        &actor,
        UserId::new(target_uid),
    )
    .await
    {
        reply_comp_ephemeral(&ctx.http, comp, msg).await;
        return;
    }

    if let Ok(Some(existing)) =
        flag_abuse::get_active_restriction(&state.pool, gid, target_uid).await
    {
        let until = format_expiry_discord_timestamp(&existing.expires_at);
        reply_comp_ephemeral(
            &ctx.http,
            comp,
            format!("⏸️ <@{target_uid}> already has channel flag access paused until {until}."),
        )
        .await;
        return;
    }

    let settings = flag_abuse::get_settings(&state.pool, gid)
        .await
        .unwrap_or_else(|_| SafetyFlagSettings::defaults_for_guild(gid));

    let modal = CreateModal::new(
        format!("{MODAL_FLAG_ABUSE_RESTRICT_PREFIX}{gid}_{target_uid}"),
        "Restrict Safety Flag Access",
    )
    .components(vec![
        modal_note(format!(
            "Temporarily pause `/yellow` and `/red` access for <@{target_uid}>. They can still reach moderators via `/ask-a-mod open`."
        )),
        modal_text_input(
            "Duration (Hours)",
            "Enter a number between 1 and 720 hours.",
            FIELD_DURATION_HOURS,
            InputTextStyle::Short,
            Some("24".into()),
            Some(settings.default_manual_restriction_hours.to_string()),
            true,
            4,
        ),
        modal_text_input(
            "Member-Facing Reason",
            "Shown calmly to the member in their restriction notice.",
            FIELD_REASON,
            InputTextStyle::Paragraph,
            Some("Explain clearly why safety flag access is temporarily paused...".into()),
            None,
            true,
            450,
        ),
        modal_checkbox(
            "Send Member DM Notice",
            "Let the member know about the temporary pause and `/ask-a-mod open` fallback.",
            FIELD_DM_MEMBER,
            settings.dm_on_restriction_change,
        ),
    ]);

    if let Err(err) = comp
        .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
        .await
    {
        warn!(guild_id = gid, target_uid, error = %err, "Failed to open flag restriction modal");
    }
}

async fn handle_restrict_modal(
    ctx: &serenity::Context,
    modal: &ModalInteraction,
    rest: &str,
    state: &AppState,
) {
    if modal
        .create_response(
            &ctx.http,
            CreateInteractionResponse::Defer(
                CreateInteractionResponseMessage::new().ephemeral(true),
            ),
        )
        .await
        .is_err()
    {
        return;
    }

    let reply = |msg: String| {
        EditInteractionResponse::new()
            .content(msg)
            .allowed_mentions(CreateAllowedMentions::new())
    };

    let Some((gid, target_uid)) = parse_guild_user_pair(rest) else {
        let _ = modal
            .edit_response(&ctx.http, reply("That form is no longer valid.".into()))
            .await;
        return;
    };
    if modal.guild_id.is_some_and(|g| g.get() != gid) || !state.is_guild_allowed(gid) {
        let _ = modal
            .edit_response(
                &ctx.http,
                reply("This action belongs to another server.".into()),
            )
            .await;
        return;
    }
    let guild_id = GuildId::new(gid);
    let Some(actor) =
        resolve_staff_actor(ctx, guild_id, modal.user.id, modal.member.as_deref(), state).await
    else {
        let _ = modal
            .edit_response(
                &ctx.http,
                reply("Only moderators can restrict safety flag access.".into()),
            )
            .await;
        return;
    };

    let vals = ModalValues::extract(&modal.data.components);
    let duration_hours = match vals
        .text(FIELD_DURATION_HOURS)
        .and_then(|s| s.trim().parse::<i64>().ok())
    {
        Some(h) if (MIN_RESTRICTION_HOURS..=MAX_RESTRICTION_HOURS).contains(&h) => h,
        _ => {
            let _ = modal
                .edit_response(
                    &ctx.http,
                    reply(format!(
                        "Duration must be a whole number between {MIN_RESTRICTION_HOURS} and {MAX_RESTRICTION_HOURS} hours."
                    )),
                )
                .await;
            return;
        }
    };
    let reason = vals.text(FIELD_REASON).unwrap_or("").trim();
    let dm_member = vals.checkbox(FIELD_DM_MEMBER).unwrap_or(true);

    match impose_manual_restriction(
        &ctx.http,
        &ctx.cache,
        state,
        guild_id,
        &actor,
        UserId::new(target_uid),
        duration_hours,
        reason,
        dm_member,
    )
    .await
    {
        Ok(outcome) => {
            if let Some(msg) = modal.message.as_ref() {
                let target_btn = format!("{BTN_FLAG_ABUSE_RESTRICT_PREFIX}{gid}_{target_uid}");
                let done_btn = format!("{target_btn}_done");
                disable_card_button(
                    &ctx.http,
                    msg,
                    &target_btn,
                    &done_btn,
                    &format!("⛔ Restricted by {}", actor.display_name()),
                    Some(Color::RED),
                )
                .await;
            }
            let until = format_expiry_discord_timestamp(&outcome.restriction.expires_at);
            let dm_note = if !dm_member {
                "DM skipped."
            } else if outcome.dm_sent {
                "Member was notified by DM."
            } else {
                "Could not DM member (DMs off)."
            };
            let _ = modal
                .edit_response(
                    &ctx.http,
                    reply(format!(
                        "⏸️ Channel flag access paused for <@{target_uid}> until {until}. {dm_note}"
                    )),
                )
                .await;
        }
        Err(err) => {
            let _ = modal.edit_response(&ctx.http, reply(err)).await;
        }
    }
}

async fn handle_lift_button(
    ctx: &serenity::Context,
    comp: &ComponentInteraction,
    rest: &str,
    state: &AppState,
) {
    let Some((gid, target_uid)) = parse_guild_user_pair(rest) else {
        reply_comp_ephemeral(&ctx.http, comp, "That button is no longer valid.").await;
        return;
    };
    if comp.guild_id.is_some_and(|g| g.get() != gid) || !state.is_guild_allowed(gid) {
        reply_comp_ephemeral(&ctx.http, comp, "This action belongs to another server.").await;
        return;
    }
    let guild_id = GuildId::new(gid);
    let Some(_actor) =
        resolve_staff_actor(ctx, guild_id, comp.user.id, comp.member.as_deref(), state).await
    else {
        reply_comp_ephemeral(
            &ctx.http,
            comp,
            "Only moderators can lift safety flag restrictions.",
        )
        .await;
        return;
    };

    let active = match flag_abuse::get_active_restriction(&state.pool, gid, target_uid).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            let target_btn = format!("{BTN_FLAG_ABUSE_LIFT_PREFIX}{gid}_{target_uid}");
            let done_btn = format!("{target_btn}_done");
            disable_card_button(
                &ctx.http,
                &comp.message,
                &target_btn,
                &done_btn,
                "✅ Already Restored",
                Some(Color::DARK_GREEN),
            )
            .await;
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                format!("✅ <@{target_uid}> has no active safety flag restriction."),
            )
            .await;
            return;
        }
        Err(_) => {
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                "Could not check restriction status right now. Please try again.",
            )
            .await;
            return;
        }
    };

    let settings = flag_abuse::get_settings(&state.pool, gid)
        .await
        .unwrap_or_else(|_| SafetyFlagSettings::defaults_for_guild(gid));

    let modal = CreateModal::new(
        format!("{MODAL_FLAG_ABUSE_LIFT_PREFIX}{gid}_{target_uid}"),
        "Lift Flag Restriction",
    )
    .components(vec![
        modal_note(format!(
            "Restore `/yellow` and `/red` access for <@{target_uid}> early (currently expires {}).",
            format_expiry_discord_timestamp(&active.expires_at)
        )),
        modal_text_input(
            "Reason (Optional)",
            "Saved to moderation history and #mod-log.",
            FIELD_LIFT_REASON,
            InputTextStyle::Paragraph,
            Some("e.g. Resolved after chatting with the member.".into()),
            None,
            false,
            450,
        ),
        modal_checkbox(
            "Send Member DM Notice",
            "Let the member know their safety flag access has been restored.",
            FIELD_LIFT_DM,
            settings.dm_on_restriction_change,
        ),
    ]);

    if let Err(err) = comp
        .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
        .await
    {
        warn!(guild_id = gid, target_uid, error = %err, "Failed to open lift restriction modal");
    }
}

async fn handle_lift_modal(
    ctx: &serenity::Context,
    modal: &ModalInteraction,
    rest: &str,
    state: &AppState,
) {
    if modal
        .create_response(
            &ctx.http,
            CreateInteractionResponse::Defer(
                CreateInteractionResponseMessage::new().ephemeral(true),
            ),
        )
        .await
        .is_err()
    {
        return;
    }

    let reply = |msg: String| {
        EditInteractionResponse::new()
            .content(msg)
            .allowed_mentions(CreateAllowedMentions::new())
    };

    let Some((gid, target_uid)) = parse_guild_user_pair(rest) else {
        let _ = modal
            .edit_response(&ctx.http, reply("That form is no longer valid.".into()))
            .await;
        return;
    };
    if modal.guild_id.is_some_and(|g| g.get() != gid) || !state.is_guild_allowed(gid) {
        let _ = modal
            .edit_response(
                &ctx.http,
                reply("This action belongs to another server.".into()),
            )
            .await;
        return;
    }
    let guild_id = GuildId::new(gid);
    let Some(actor) =
        resolve_staff_actor(ctx, guild_id, modal.user.id, modal.member.as_deref(), state).await
    else {
        let _ = modal
            .edit_response(
                &ctx.http,
                reply("Only moderators can lift safety flag restrictions.".into()),
            )
            .await;
        return;
    };

    let vals = ModalValues::extract(&modal.data.components);
    let lift_reason = vals.text(FIELD_LIFT_REASON);
    let dm_member = vals.checkbox(FIELD_LIFT_DM).unwrap_or(true);

    match lift_manual_restriction(
        &ctx.http,
        &ctx.cache,
        state,
        guild_id,
        &actor,
        UserId::new(target_uid),
        lift_reason,
        dm_member,
    )
    .await
    {
        Ok(outcome) => {
            if let Some(msg) = modal.message.as_ref() {
                let target_btn = format!("{BTN_FLAG_ABUSE_LIFT_PREFIX}{gid}_{target_uid}");
                let done_btn = format!("{target_btn}_done");
                disable_card_button(
                    &ctx.http,
                    msg,
                    &target_btn,
                    &done_btn,
                    &format!("✅ Restored by {}", actor.display_name()),
                    Some(Color::DARK_GREEN),
                )
                .await;
            }
            let dm_note = if !dm_member {
                "DM skipped."
            } else if outcome.dm_sent {
                "Member was notified by DM."
            } else {
                "Could not DM member (DMs off)."
            };
            let _ = modal
                .edit_response(
                    &ctx.http,
                    reply(format!(
                        "✅ Channel flag access restored for <@{target_uid}>. {dm_note}"
                    )),
                )
                .await;
        }
        Err(err) => {
            let _ = modal.edit_response(&ctx.http, reply(err)).await;
        }
    }
}

// ── Slash Command `/flag-restrict` ──────────────────────────────────────────

/// Manage temporary member restrictions for `/yellow` and `/red` safety flags.
#[poise::command(
    slash_command,
    guild_only,
    rename = "flag-restrict",
    subcommands("impose", "lift", "status", "list")
)]
pub async fn flag_restrict(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Temporarily pause a member's access to `/yellow` and `/red` channel flags.
#[poise::command(slash_command, guild_only)]
pub async fn impose(
    ctx: BotContext<'_>,
    #[description = "Member to restrict from raising channel flags"] user: User,
    #[description = "Restriction duration in hours (1 to 720)"]
    #[min = 1]
    #[max = 720]
    duration_hours: i64,
    #[description = "Calm, clear reason shown to the member"]
    #[min_length = 3]
    #[max_length = 450]
    reason: String,
    #[description = "Send a private DM explaining the pause (defaults to guild setting)"]
    dm_member: Option<bool>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can manage safety flag restrictions.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let Some(actor) = resolve_live_member(ctx, guild_id, ctx.author().id, None).await else {
        ctx.say("Could not verify your server roles right now.")
            .await?;
        return Ok(());
    };
    let state = ctx.data();
    let settings = flag_abuse::get_settings(&state.pool, guild_id.get())
        .await
        .unwrap_or_else(|_| SafetyFlagSettings::defaults_for_guild(guild_id.get()));
    let should_dm = dm_member.unwrap_or(settings.dm_on_restriction_change);

    match impose_manual_restriction(
        ctx.http(),
        ctx.cache(),
        &state,
        guild_id,
        &actor,
        user.id,
        duration_hours,
        &reason,
        should_dm,
    )
    .await
    {
        Ok(outcome) => {
            let until = format_expiry_discord_timestamp(&outcome.restriction.expires_at);
            let dm_note = if !should_dm {
                "DM skipped"
            } else if outcome.dm_sent {
                "DM sent"
            } else {
                "Could not DM (DMs off)"
            };
            let card = ModLogCard::new("⏸️ Channel Flag Access Paused", Color::RED)
                .field(
                    "Member",
                    format!("<@{}> (`{}`)", user.id.get(), user.id.get()),
                )
                .field("Duration", format!("{duration_hours}h"))
                .field("Expires", until)
                .field("DM Notice", dm_note)
                .block("Reason", &outcome.restriction.reason);
            send_v2_deferred(ctx, card.into_components(), CreateAllowedMentions::new()).await?;
        }
        Err(msg) => {
            ctx.say(msg).await?;
        }
    }
    Ok(())
}

/// Lift a member's active safety flag restriction early.
#[poise::command(slash_command, guild_only)]
pub async fn lift(
    ctx: BotContext<'_>,
    #[description = "Member whose restriction should be lifted"] user: User,
    #[description = "Optional reason for restoring access early"]
    #[max_length = 450]
    reason: Option<String>,
    #[description = "Send a private DM confirming restoration (defaults to guild setting)"]
    dm_member: Option<bool>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can manage safety flag restrictions.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let Some(actor) = resolve_live_member(ctx, guild_id, ctx.author().id, None).await else {
        ctx.say("Could not verify your server roles right now.")
            .await?;
        return Ok(());
    };
    let state = ctx.data();
    let settings = flag_abuse::get_settings(&state.pool, guild_id.get())
        .await
        .unwrap_or_else(|_| SafetyFlagSettings::defaults_for_guild(guild_id.get()));
    let should_dm = dm_member.unwrap_or(settings.dm_on_restriction_change);

    match lift_manual_restriction(
        ctx.http(),
        ctx.cache(),
        &state,
        guild_id,
        &actor,
        user.id,
        reason.as_deref(),
        should_dm,
    )
    .await
    {
        Ok(outcome) => {
            let actor_name = invoker_display_name(ctx).await;
            let dm_note = if !should_dm {
                "DM skipped"
            } else if outcome.dm_sent {
                "DM sent"
            } else {
                "Could not DM (DMs off)"
            };
            let card = ModLogCard::new("✅ Channel Flag Access Restored", Color::DARK_GREEN)
                .field(
                    "Member",
                    format!("<@{}> (`{}`)", user.id.get(), user.id.get()),
                )
                .field("Restored By", actor_name)
                .field("DM Notice", dm_note)
                .block(
                    "Note",
                    outcome
                        .restriction
                        .lifted_reason
                        .as_deref()
                        .unwrap_or("Lifted early by staff"),
                );
            send_v2_deferred(ctx, card.into_components(), CreateAllowedMentions::new()).await?;
        }
        Err(msg) => {
            ctx.say(msg).await?;
        }
    }
    Ok(())
}

/// Check a member's current safety flag restriction status and recent anti-abuse history.
#[poise::command(slash_command, guild_only)]
pub async fn status(
    ctx: BotContext<'_>,
    #[description = "Member to inspect"] user: User,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can inspect safety flag restriction status.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let state = ctx.data();
    let gid = guild_id.get();
    let uid = user.id.get();

    let active = flag_abuse::get_active_restriction(&state.pool, gid, uid).await?;
    let (history, total_restrictions) =
        flag_abuse::list_restrictions(&state.pool, gid, Some("all"), Some(uid), 5, 0).await?;
    let recent_events = flag_abuse::count_user_recent_abuse_events(
        &state.pool,
        gid,
        uid,
        Utc::now() - ChronoDuration::days(30),
    )
    .await
    .unwrap_or(0);

    let card = if let Some(ref row) = active {
        let mut c = ModLogCard::new("⏸️ Channel Flag Access Status", Color::RED)
            .field("Member", format!("<@{uid}> (`{uid}`)"))
            .field("State", "⏸️ Paused")
            .field("Source", source_display_label(&row.source))
            .field("Expires", format_expiry_discord_timestamp(&row.expires_at))
            .field("30d Abuse Signals", recent_events.to_string())
            .field("Total Restrictions", total_restrictions.to_string())
            .block("Reason", &row.reason)
            .button(lift_restriction_button(gid, uid));
        if let Some(ref ts) = row.trigger_summary {
            c = c.field("Trigger Summary", ts);
        }
        c
    } else {
        let last_note = history
            .first()
            .map(|r| {
                format!(
                    "Last restriction ended {} ({})",
                    r.lifted_at
                        .as_deref()
                        .map(format_expiry_discord_timestamp)
                        .unwrap_or_else(|| format_expiry_discord_timestamp(&r.expires_at)),
                    truncate_chars(&r.reason, 100)
                )
            })
            .unwrap_or_else(|| "No prior safety flag restrictions on record.".to_string());
        ModLogCard::new("✅ Channel Flag Access Status", Color::DARK_GREEN)
            .field("Member", format!("<@{uid}> (`{uid}`)"))
            .field("State", "✅ Active (eligible to flag)")
            .field("30d Abuse Signals", recent_events.to_string())
            .field("Historical Restrictions", total_restrictions.to_string())
            .block("History", last_note)
            .button(restrict_member_button(gid, uid))
    };

    send_v2_deferred(ctx, card.into_components(), CreateAllowedMentions::new()).await?;
    Ok(())
}

/// List active (or historical) safety flag restrictions in this server.
#[poise::command(slash_command, guild_only)]
pub async fn list(
    ctx: BotContext<'_>,
    #[description = "Include lifted and expired restrictions (default: active only)"]
    include_history: Option<bool>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can list safety flag restrictions.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let state = ctx.data();
    let gid = guild_id.get();
    let show_all = include_history.unwrap_or(false);
    let status_filter = if show_all { "all" } else { "active" };
    let (rows, total) =
        flag_abuse::list_restrictions(&state.pool, gid, Some(status_filter), None, 15, 0).await?;
    let now = Utc::now();

    let (title, color) = if rows.is_empty() {
        ("✅ Safety Flag Restrictions", Color::DARK_GREEN)
    } else if show_all {
        ("⏸️ Safety Flag Restrictions (All)", Color::ORANGE)
    } else {
        ("⏸️ Active Safety Flag Restrictions", Color::RED)
    };

    let body = if rows.is_empty() {
        if show_all {
            "No safety flag restrictions have been recorded in this server.".to_string()
        } else {
            "No members are currently restricted from raising safety flags.".to_string()
        }
    } else {
        rows.iter()
            .map(|r| {
                let is_active = r.is_currently_active(now);
                let badge = if is_active {
                    "⏸️ Paused"
                } else {
                    "✅ Restored"
                };
                let time_part = if is_active {
                    format!("expires {}", format_expiry_discord_timestamp(&r.expires_at))
                } else {
                    format!(
                        "restored {}",
                        r.lifted_at
                            .as_deref()
                            .map(format_expiry_discord_timestamp)
                            .unwrap_or_else(|| format_expiry_discord_timestamp(&r.expires_at))
                    )
                };
                format!(
                    "• {badge} <@{}> ({}, {time_part})\n  {}",
                    r.user_id,
                    source_display_label(&r.source),
                    truncate_chars(&r.reason, 120)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let card = ModLogCard::new(title, color)
        .summary(format!(
            "Showing {} of {total} matching record(s).",
            rows.len()
        ))
        .block("Restrictions", body);
    send_v2_deferred(ctx, card.into_components(), CreateAllowedMentions::new()).await?;
    Ok(())
}

// ── Unit Tests ──────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_restriction(trigger_summary: Option<&str>) -> FlagRestrictionRow {
        FlagRestrictionRow {
            id: 7,
            guild_id: 100,
            user_id: 200,
            source: SOURCE_AUTO_FALSE_ALARM.to_string(),
            moderator_id: 0,
            reason: "Temporarily paused after repeated false alarms.".to_string(),
            trigger_summary: trigger_summary.map(str::to_string),
            case_id: Some(12),
            expires_at: "2026-12-10T18:00:00Z".to_string(),
            lifted_at: None,
            lifted_by: None,
            lifted_reason: None,
            restore_notified: false,
            created_at: "2026-12-09T18:00:00Z".to_string(),
            updated_at: "2026-12-09T18:00:00Z".to_string(),
        }
    }

    #[test]
    fn velocity_evaluation_enforces_threshold_distinct_reporters_and_suppressions() {
        let base = VelocityEvalInput {
            enabled: true,
            threshold: 3,
            distinct_reporters_min: 2,
            persisted_reporter_ids: vec![10, 20],
            corroborating_reporter_ids: vec![30],
            has_recent_escalation: false,
            has_recent_red_flag: false,
        };
        assert_eq!(
            evaluate_channel_velocity(&base),
            Some(VelocityTrigger {
                total_count: 3,
                distinct_reporters: 3,
                threshold: 3,
            })
        );

        // Single-user spam cannot cross distinct_reporters_min = 2.
        let single_user = VelocityEvalInput {
            persisted_reporter_ids: vec![10],
            corroborating_reporter_ids: vec![10, 10, 10],
            ..base.clone()
        };
        assert_eq!(evaluate_channel_velocity(&single_user), None);

        // Below total count threshold does not trigger.
        let below_threshold = VelocityEvalInput {
            persisted_reporter_ids: vec![10],
            corroborating_reporter_ids: vec![20],
            ..base.clone()
        };
        assert_eq!(evaluate_channel_velocity(&below_threshold), None);

        // Cooldown suppression prevents duplicate escalations.
        let on_cooldown = VelocityEvalInput {
            has_recent_escalation: true,
            ..base.clone()
        };
        assert_eq!(evaluate_channel_velocity(&on_cooldown), None);

        // Recent Red flag in channel suppresses redundant velocity escalation.
        let recent_red = VelocityEvalInput {
            has_recent_red_flag: true,
            ..base.clone()
        };
        assert_eq!(evaluate_channel_velocity(&recent_red), None);

        // Disabled policy never triggers.
        let disabled = VelocityEvalInput {
            enabled: false,
            ..base
        };
        assert_eq!(evaluate_channel_velocity(&disabled), None);
    }

    #[test]
    fn repeat_pattern_burst_exempts_single_channel_yellow_to_red_within_5m() {
        let mut settings = SafetyFlagSettings::defaults_for_guild(100);
        settings.burst_threshold = 2;

        // Yellow -> Red in the same channel 120s apart counts as 1 effective incident.
        let escalation_pair = vec![
            ReporterFlagSample {
                channel_id: Some(500),
                warning_type: "yellow".to_string(),
                created_at_unix: 1_000,
            },
            ReporterFlagSample {
                channel_id: Some(500),
                warning_type: "red".to_string(),
                created_at_unix: 1_120,
            },
        ];
        assert_eq!(count_effective_burst_flags(&escalation_pair), 1);
        assert_eq!(
            evaluate_burst_pattern(&settings, &escalation_pair, false, false),
            None
        );

        // Two Yellow flags in the same channel DO count as 2 and trigger when threshold = 2.
        let two_yellows = vec![
            ReporterFlagSample {
                channel_id: Some(500),
                warning_type: "yellow".to_string(),
                created_at_unix: 1_000,
            },
            ReporterFlagSample {
                channel_id: Some(500),
                warning_type: "yellow".to_string(),
                created_at_unix: 1_200,
            },
        ];
        let hit = evaluate_burst_pattern(&settings, &two_yellows, false, false).unwrap();
        assert_eq!(hit.effective_count, 2);
        assert!(hit.should_alert);
        assert!(!hit.should_auto_restrict);
    }

    #[test]
    fn repeat_pattern_cross_channel_false_alarm_and_cooldown_bypass_on_auto_restrict() {
        let settings = SafetyFlagSettings::defaults_for_guild(100);

        // Cross-channel: 3 distinct channels triggers alert; cooldown suppresses duplicate.
        let spread = vec![
            ReporterFlagSample {
                channel_id: Some(1),
                warning_type: "yellow".to_string(),
                created_at_unix: 100,
            },
            ReporterFlagSample {
                channel_id: Some(2),
                warning_type: "yellow".to_string(),
                created_at_unix: 200,
            },
            ReporterFlagSample {
                channel_id: Some(3),
                warning_type: "yellow".to_string(),
                created_at_unix: 300,
            },
        ];
        let cross = evaluate_cross_channel_pattern(&settings, &spread, false).unwrap();
        assert_eq!(cross.distinct_channels, 3);
        assert_eq!(
            evaluate_cross_channel_pattern(&settings, &spread, true),
            None
        );

        // False alarms: 3 triggers alert (suppressed on cooldown), 5 bypasses cooldown & auto-restricts.
        let fa3 = evaluate_false_alarm_pattern(&settings, 3, false, false).unwrap();
        assert!(fa3.should_alert);
        assert!(!fa3.should_auto_restrict);
        assert_eq!(
            evaluate_false_alarm_pattern(&settings, 3, true, false),
            None
        );

        let fa5_on_cooldown = evaluate_false_alarm_pattern(&settings, 5, true, false).unwrap();
        assert!(fa5_on_cooldown.should_auto_restrict);
        assert!(fa5_on_cooldown.should_alert);

        // Auto-burst requires distinct_channels >= 2 OR effective_count >= daily_flag_cap.
        let burst5: Vec<ReporterFlagSample> = (0..5)
            .map(|i| ReporterFlagSample {
                channel_id: Some(if i < 3 { 10 } else { 11 }),
                warning_type: "yellow".to_string(),
                created_at_unix: 1_000 + i * 200,
            })
            .collect();
        let auto_burst = evaluate_burst_pattern(&settings, &burst5, true, false).unwrap();
        assert!(auto_burst.should_auto_restrict);
        assert!(auto_burst.should_alert);
    }

    #[test]
    fn restriction_messages_include_ask_a_mod_fallback_glyphs_and_never_leak_trigger_summary() {
        let secret_summary = "INTERNAL_HEURISTIC_TOKEN_5_FALSE_ALARMS_14D";
        let row = sample_restriction(Some(secret_summary));

        let block_msg = format_active_restriction_block_message(&row);
        assert!(block_msg.contains("⏸️ **Channel Flag Access Paused**"));
        assert!(!block_msg.contains("[RESTRICTED]"));
        assert!(block_msg.contains("/ask-a-mod open"));
        assert!(block_msg.contains("<t:"));
        assert!(!block_msg.contains(secret_summary));
        assert!(!block_msg.contains('—'));

        let imposed_dm_json = serde_json::to_string(&build_restriction_imposed_dm_components(
            "WLMN Community",
            &row,
        ))
        .expect("serialize imposed DM");
        assert!(imposed_dm_json.contains("⏸️ Channel Flag Access Paused in WLMN Community"));
        assert!(!imposed_dm_json.contains("[RESTRICTED]"));
        assert!(imposed_dm_json.contains("/ask-a-mod open"));
        assert!(!imposed_dm_json.contains(secret_summary));
        assert!(!imposed_dm_json.contains('—'));

        let restored_dm_json = serde_json::to_string(&build_restriction_restored_dm_components(
            "WLMN Community",
            true,
            None,
        ))
        .expect("serialize restored DM");
        assert!(restored_dm_json.contains("✅ Channel Flag Access Restored in WLMN Community"));
        assert!(!restored_dm_json.contains("[RESTORED]"));
        assert!(restored_dm_json.contains("/ask-a-mod open"));
        assert!(!restored_dm_json.contains('—'));
    }
}

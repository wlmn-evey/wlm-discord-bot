use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use dashmap::DashMap;
use futures_util::stream::{self, StreamExt};
use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, ChannelType, Color, CreateAllowedMentions, CreateButton, CreateComponent,
    CreateModal, CreateTextDisplay, EditMessage, GenericChannelId, GuildId, GuildMemberFlags,
    InputTextStyle, Member, MessageFlags, ModalInteraction, Permissions, RoleId, UserId,
};
use tracing::{error, warn};

use crate::bot::action::ActionCtx;
use crate::bot::moderation::{
    ModLogCard, member_is_staff_moderator, resolve_item_button, resolve_live_member,
};
use crate::bot::ui::{
    ModalValues, button_row, container, defer_modal_ephemeral, divider, modal_checkbox, modal_note,
    modal_text_input, open_command_modal, reply_modal_ephemeral, safe_v2_text, text,
    v2_channel_message,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::guilds::ResolvedGuildConfig;
use crate::db::warnings::FlagType;
use crate::serde_snowflake::normalize_reason;
use crate::state::AppState;

const FIELD_FLAG_REASON: &str = "flag_modal_reason";
const FIELD_RED_PING: &str = "flag_modal_ping_roles";
const FLAG_MODAL_WAIT_SECS: u64 = 120;

/// Per-member cooldown between channel flags in the same server (immediate `/yellow` -> `/red`
/// escalation always bypasses this cooldown). Staff moderators are exempt.
pub const MEMBER_FLAG_USER_COOLDOWN: Duration = Duration::from_secs(120);
/// Brief per-channel dedup window preventing duplicate public flag cards (immediate `/yellow` ->
/// `/red` escalation always bypasses this window). Staff moderators are exempt.
pub const MEMBER_FLAG_CHANNEL_DEDUP: Duration = Duration::from_secs(60);
/// Rolling 24-hour per-member channel flag cap per server. Staff moderators are exempt.
pub const MEMBER_FLAG_DAILY_CAP: i64 = 5;
/// Same-channel `Yellow -> Red` crisis escalation window (matches `count_effective_burst_flags`).
pub const CRISIS_ESCALATION_WINDOW_SECS: i64 = 300;
const MAX_FLAG_COOLDOWN_ENTRIES: usize = 1_000;

type FlagUserCooldownChannelMap = DashMap<(u64, u64), (Instant, FlagType, u64)>;
type FlagUserSubmissionLockMap = DashMap<(u64, u64), Arc<tokio::sync::Mutex<()>>>;

/// Bounded per-`(guild_id, user_id)` last flag channel tracker `(raised_at, flag_type, channel_id)`
/// paired with `state.flag_user_cooldowns` so `Yellow -> Red` only bypasses the 120s per-user
/// cooldown when escalating in the **same** channel.
static FLAG_USER_COOLDOWN_CHANNELS: OnceLock<FlagUserCooldownChannelMap> = OnceLock::new();

/// Bounded per-`(guild_id, user_id)` async locks serializing member daily-cap checks, cooldown
/// claims, and DB warning inserts so concurrent `/yellow`/`/red` commands cannot race past
/// `daily_flag_cap`.
static FLAG_USER_SUBMISSION_LOCKS: OnceLock<FlagUserSubmissionLockMap> = OnceLock::new();

/// Purge guild-keyed safety flag in-memory trackers when the bot leaves a guild.
pub fn cleanup_guild_state(guild_id: u64) {
    if let Some(map) = FLAG_USER_COOLDOWN_CHANNELS.get() {
        map.retain(|(g, _), _| *g != guild_id);
    }
    if let Some(locks) = FLAG_USER_SUBMISSION_LOCKS.get() {
        locks.retain(|(g, _), lock| *g != guild_id || Arc::strong_count(lock) > 1);
    }
}

/// Return the per-`(guild_id, user_id)` async mutex serializing safety flag cap checks and inserts.
pub fn flag_submission_lock_for(guild_id: u64, user_id: u64) -> Arc<tokio::sync::Mutex<()>> {
    let map = FLAG_USER_SUBMISSION_LOCKS.get_or_init(DashMap::new);
    if map.len() > MAX_FLAG_COOLDOWN_ENTRIES {
        map.retain(|_, lock| Arc::strong_count(lock) > 1);
    }
    Arc::clone(
        map.entry((guild_id, user_id))
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .value(),
    )
}

const PUBLIC_YELLOW_NOTIFIED: &str = "### 🟨 Gentle Reminder\nHey everyone, quick reminder to keep things kind and respectful in here. Let's take a breath and get the conversation back to a good place. Moderators have also been given a heads-up. Thanks!";
const PUBLIC_YELLOW_UNNOTIFIED: &str = "### 🟨 Gentle Reminder\nHey everyone, quick reminder to keep things kind and respectful in here. Let's take a breath and get the conversation back to a good place. Thanks!";
const PUBLIC_RED_NOTIFIED: &str = "### 🚨 Please Stop This Conversation\nThis conversation needs to stop right now. Staff have been alerted and a moderator will be here shortly.";
fn public_red_unnotified_text(ask_mod_ready: bool) -> &'static str {
    if ask_mod_ready {
        "### 🚨 Please Pause This Conversation\nPlease stop this conversation right now. Automatic staff alerts couldn't be delivered—please reach out to a moderator directly or use `/ask-a-mod open`."
    } else {
        "### 🚨 Please Pause This Conversation\nPlease stop this conversation right now. Automatic staff alerts couldn't be delivered—please reach out to a moderator directly."
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct MemberFlagEligibilityInput {
    pub is_staff: bool,
    pub is_bot: bool,
    pub is_timed_out: bool,
    pub is_pending: bool,
    pub is_guest: bool,
    pub approval_enabled: bool,
    pub has_unapproved_role: bool,
    pub is_waiting_room_channel: bool,
}

pub(crate) fn evaluate_member_flag_eligibility(
    input: MemberFlagEligibilityInput,
) -> Result<(), &'static str> {
    if input.is_bot {
        return Err("Bots can't raise channel flags.");
    }
    if input.is_staff {
        return Ok(());
    }
    if input.is_timed_out {
        return Err("You can't raise a channel flag while timed out.");
    }
    if input.is_pending || input.is_guest {
        return Err(
            "Complete server onboarding before using `/yellow` or `/red`. If you need help right now, please message a moderator.",
        );
    }
    if input.approval_enabled && input.has_unapproved_role {
        return Err(
            "Finish getting approved in the waiting room before using `/yellow` or `/red`. If you need help right now, please message a moderator.",
        );
    }
    if input.approval_enabled && input.is_waiting_room_channel {
        return Err(
            "Channel flags can't be posted in the waiting room. If you need help right now, please message a moderator.",
        );
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ChannelFlagAccessInput {
    pub is_staff: bool,
    pub is_owner_or_admin: bool,
    pub can_view: bool,
    pub can_send: bool,
    pub is_thread: bool,
    pub is_private_thread: bool,
    pub is_current_channel: bool,
    pub thread_locked_or_archived: bool,
    pub can_manage_threads: bool,
}

pub(crate) fn evaluate_channel_flag_access(
    input: ChannelFlagAccessInput,
) -> Result<(), &'static str> {
    if input.is_owner_or_admin {
        return Ok(());
    }
    if !input.can_view {
        return Err(if input.is_thread {
            "You don't have access to view that thread."
        } else {
            "You don't have access to view that channel."
        });
    }
    if input.is_staff {
        return Ok(());
    }
    if input.is_thread {
        if input.is_private_thread && !input.is_current_channel && !input.can_manage_threads {
            return Err("Run this command directly inside that private thread to flag it.");
        }
        if input.thread_locked_or_archived && !input.can_manage_threads {
            return Err("That thread is locked or archived, so it can't be flagged right now.");
        }
        if !input.can_send {
            return Err("You can only flag threads where you have permission to chat.");
        }
    } else if !input.can_send {
        return Err("You can only flag channels where you have permission to chat.");
    }
    Ok(())
}

pub(crate) fn check_flag_cooldown_window(
    previous: Option<(Instant, FlagType)>,
    requested: FlagType,
    window: Duration,
    now: Instant,
) -> Result<(), (u64, FlagType)> {
    let Some((raised_at, prev_type)) = previous else {
        return Ok(());
    };
    let elapsed = now.saturating_duration_since(raised_at);
    if elapsed >= window {
        return Ok(());
    }
    // Always allow immediate Yellow -> Red escalation when a situation worsens.
    if prev_type == FlagType::Yellow && requested == FlagType::Red {
        return Ok(());
    }
    let remaining_secs = window.saturating_sub(elapsed).as_secs().max(1);
    Err((remaining_secs, prev_type))
}

/// Evaluate the per-user flag cooldown window, allowing immediate `Yellow -> Red` escalation
/// **only** when the `/red` flag targets the same `channel_id` as the preceding `/yellow` flag.
pub fn check_user_flag_cooldown_window(
    previous: Option<(Instant, FlagType, Option<u64>)>,
    requested: FlagType,
    requested_channel_id: u64,
    window: Duration,
    now: Instant,
) -> Result<(), (u64, FlagType)> {
    let Some((raised_at, prev_type, prev_channel_id)) = previous else {
        return Ok(());
    };
    let elapsed = now.saturating_duration_since(raised_at);
    if elapsed >= window {
        return Ok(());
    }
    if prev_type == FlagType::Yellow
        && requested == FlagType::Red
        && prev_channel_id == Some(requested_channel_id)
    {
        return Ok(());
    }
    let remaining_secs = window.saturating_sub(elapsed).as_secs().max(1);
    Err((remaining_secs, prev_type))
}

fn format_user_cooldown_message_with_ask_mod(
    remaining_secs: u64,
    prev_type: FlagType,
    ask_mod_ready: bool,
) -> String {
    match prev_type {
        FlagType::Yellow => format!(
            "You raised a yellow flag just a moment ago — please wait {remaining_secs}s before flagging another channel (you can still run `/red` right away in that same channel if things got urgent)."
        ),
        FlagType::Red => {
            if ask_mod_ready {
                format!(
                    "You raised a red flag just a moment ago — moderators have already been alerted. Please wait {remaining_secs}s before flagging again, or use `/ask-a-mod open` to share more details privately."
                )
            } else {
                format!(
                    "You raised a red flag just a moment ago — moderators have already been alerted. Please wait {remaining_secs}s before flagging again, or message a moderator directly to share more details."
                )
            }
        }
    }
}

fn format_user_cooldown_message(remaining_secs: u64, prev_type: FlagType) -> String {
    format_user_cooldown_message_with_ask_mod(remaining_secs, prev_type, true)
}

fn format_channel_dedup_message_with_ask_mod(
    channel_id: u64,
    prev_type: FlagType,
    ask_mod_ready: bool,
) -> String {
    match prev_type {
        FlagType::Yellow => format!(
            "A gentle reminder was just posted in <#{channel_id}> and moderators were already notified. If things are urgent and need to stop right now, run `/red`."
        ),
        FlagType::Red => {
            if ask_mod_ready {
                format!(
                    "An urgent red flag was just posted in <#{channel_id}> and moderators have already been alerted. Use `/ask-a-mod open` if you want to share more context privately with staff."
                )
            } else {
                format!(
                    "An urgent red flag was just posted in <#{channel_id}> and moderators have already been alerted. Message a moderator directly if you want to share more context privately with staff."
                )
            }
        }
    }
}

fn format_channel_dedup_message(channel_id: u64, prev_type: FlagType) -> String {
    format_channel_dedup_message_with_ask_mod(channel_id, prev_type, true)
}

#[derive(Debug)]
pub struct FlagCooldownClaim {
    guild_id: u64,
    user_id: u64,
    channel_id: u64,
    claimed_at: Instant,
    prev_user: Option<(Instant, FlagType)>,
    prev_user_channel: Option<(Instant, FlagType, u64)>,
    prev_channel: Option<(Instant, FlagType)>,
}

impl FlagCooldownClaim {
    pub fn rollback(self, state: &AppState) {
        restore_cooldown_slot(
            &state.flag_user_cooldowns,
            (self.guild_id, self.user_id),
            self.claimed_at,
            self.prev_user,
        );
        restore_user_channel_slot(
            (self.guild_id, self.user_id),
            self.claimed_at,
            self.prev_user_channel,
        );
        restore_cooldown_slot(
            &state.flag_channel_cooldowns,
            (self.guild_id, self.channel_id),
            self.claimed_at,
            self.prev_channel,
        );
    }
}

fn restore_cooldown_slot(
    map: &dashmap::DashMap<(u64, u64), (Instant, FlagType)>,
    key: (u64, u64),
    claimed_at: Instant,
    previous: Option<(Instant, FlagType)>,
) {
    match map.entry(key) {
        dashmap::mapref::entry::Entry::Occupied(mut occ) if occ.get().0 == claimed_at => {
            match previous {
                Some(prev) => *occ.get_mut() = prev,
                None => {
                    occ.remove();
                }
            }
        }
        _ => {}
    }
}

fn restore_user_channel_slot(
    key: (u64, u64),
    claimed_at: Instant,
    previous: Option<(Instant, FlagType, u64)>,
) {
    let Some(map) = FLAG_USER_COOLDOWN_CHANNELS.get() else {
        return;
    };
    match map.entry(key) {
        dashmap::mapref::entry::Entry::Occupied(mut occ) if occ.get().0 == claimed_at => {
            match previous {
                Some(prev) => *occ.get_mut() = prev,
                None => {
                    occ.remove();
                }
            }
        }
        _ => {}
    }
}

fn lookup_prev_user_channel_id(
    user_key: (u64, u64),
    prev_ts: Instant,
    prev_type: FlagType,
) -> Option<u64> {
    FLAG_USER_COOLDOWN_CHANNELS
        .get()
        .and_then(|map| map.get(&user_key).map(|entry| *entry.value()))
        .and_then(|(ts, ty, ch)| (ts == prev_ts && ty == prev_type).then_some(ch))
}

#[derive(Debug, PartialEq, Eq)]
pub enum CooldownBlock {
    UserCooldown(String),
    ChannelDedup {
        message: String,
        prev_type: FlagType,
    },
}

pub fn peek_member_flag_cooldown(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    channel_id: u64,
    requested: FlagType,
    now: Instant,
) -> Result<(), CooldownBlock> {
    let user_key = (guild_id, user_id);
    let prev_user = state.flag_user_cooldowns.get(&user_key).map(|entry| {
        let (ts, prev_type) = *entry.value();
        let prev_ch = lookup_prev_user_channel_id(user_key, ts, prev_type);
        (ts, prev_type, prev_ch)
    });
    if let Err((secs, prev_type)) = check_user_flag_cooldown_window(
        prev_user,
        requested,
        channel_id,
        MEMBER_FLAG_USER_COOLDOWN,
        now,
    ) {
        return Err(CooldownBlock::UserCooldown(format_user_cooldown_message(
            secs, prev_type,
        )));
    }

    let prev_channel = state
        .flag_channel_cooldowns
        .get(&(guild_id, channel_id))
        .map(|entry| *entry.value());
    if let Err((_, prev_type)) =
        check_flag_cooldown_window(prev_channel, requested, MEMBER_FLAG_CHANNEL_DEDUP, now)
    {
        return Err(CooldownBlock::ChannelDedup {
            message: format_channel_dedup_message(channel_id, prev_type),
            prev_type,
        });
    }

    Ok(())
}

pub fn claim_member_flag_cooldown(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    channel_id: u64,
    requested: FlagType,
    now: Instant,
) -> Result<FlagCooldownClaim, CooldownBlock> {
    if state.flag_user_cooldowns.len() > MAX_FLAG_COOLDOWN_ENTRIES {
        state
            .flag_user_cooldowns
            .retain(|_, (ts, _)| now.saturating_duration_since(*ts) < MEMBER_FLAG_USER_COOLDOWN);
    }
    let ch_tracker = FLAG_USER_COOLDOWN_CHANNELS.get_or_init(DashMap::new);
    if ch_tracker.len() > MAX_FLAG_COOLDOWN_ENTRIES {
        ch_tracker
            .retain(|_, (ts, _, _)| now.saturating_duration_since(*ts) < MEMBER_FLAG_USER_COOLDOWN);
        if ch_tracker.len() > MAX_FLAG_COOLDOWN_ENTRIES {
            ch_tracker.clear();
        }
    }
    if state.flag_channel_cooldowns.len() > MAX_FLAG_COOLDOWN_ENTRIES {
        state
            .flag_channel_cooldowns
            .retain(|_, (ts, _)| now.saturating_duration_since(*ts) < MEMBER_FLAG_CHANNEL_DEDUP);
    }

    let user_key = (guild_id, user_id);
    let prev_user = match state.flag_user_cooldowns.entry(user_key) {
        dashmap::mapref::entry::Entry::Occupied(mut occ) => {
            let prev = *occ.get();
            let prev_ch = lookup_prev_user_channel_id(user_key, prev.0, prev.1);
            if let Err((secs, prev_type)) = check_user_flag_cooldown_window(
                Some((prev.0, prev.1, prev_ch)),
                requested,
                channel_id,
                MEMBER_FLAG_USER_COOLDOWN,
                now,
            ) {
                return Err(CooldownBlock::UserCooldown(format_user_cooldown_message(
                    secs, prev_type,
                )));
            }
            *occ.get_mut() = (now, requested);
            Some(prev)
        }
        dashmap::mapref::entry::Entry::Vacant(vac) => {
            vac.insert((now, requested));
            None
        }
    };
    let prev_user_channel = ch_tracker.insert(user_key, (now, requested, channel_id));

    let ch_key = (guild_id, channel_id);
    let prev_channel = match state.flag_channel_cooldowns.entry(ch_key) {
        dashmap::mapref::entry::Entry::Occupied(mut occ) => {
            let prev = *occ.get();
            if let Err((_, prev_type)) =
                check_flag_cooldown_window(Some(prev), requested, MEMBER_FLAG_CHANNEL_DEDUP, now)
            {
                restore_cooldown_slot(&state.flag_user_cooldowns, user_key, now, prev_user);
                restore_user_channel_slot(user_key, now, prev_user_channel);
                return Err(CooldownBlock::ChannelDedup {
                    message: format_channel_dedup_message(channel_id, prev_type),
                    prev_type,
                });
            }
            *occ.get_mut() = (now, requested);
            Some(prev)
        }
        dashmap::mapref::entry::Entry::Vacant(vac) => {
            vac.insert((now, requested));
            None
        }
    };

    Ok(FlagCooldownClaim {
        guild_id,
        user_id,
        channel_id,
        claimed_at: now,
        prev_user,
        prev_user_channel,
        prev_channel,
    })
}

fn record_staff_channel_flag(
    state: &AppState,
    guild_id: u64,
    channel_id: u64,
    flag_type: FlagType,
    now: Instant,
) {
    if state.flag_channel_cooldowns.len() > MAX_FLAG_COOLDOWN_ENTRIES {
        state
            .flag_channel_cooldowns
            .retain(|_, (ts, _)| now.saturating_duration_since(*ts) < MEMBER_FLAG_CHANNEL_DEDUP);
    }
    match state.flag_channel_cooldowns.entry((guild_id, channel_id)) {
        dashmap::mapref::entry::Entry::Occupied(mut occ) => {
            let (prev_ts, prev_type) = *occ.get();
            let prev_active = now.saturating_duration_since(prev_ts) < MEMBER_FLAG_CHANNEL_DEDUP;
            // Never downgrade a still-active Red dedup entry to Yellow.
            if !(prev_active && prev_type == FlagType::Red && flag_type == FlagType::Yellow) {
                *occ.get_mut() = (now, flag_type);
            }
        }
        dashmap::mapref::entry::Entry::Vacant(vac) => {
            vac.insert((now, flag_type));
        }
    }
}

pub async fn check_member_daily_cap(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    channel_id: u64,
    flag_type: FlagType,
) -> Result<(), String> {
    let settings = db::flag_abuse::get_settings(&state.pool, guild_id)
        .await
        .map_err(|err| {
            error!(guild_id, user_id, error = %err, "Failed to load guild safety flag settings");
            "Could not check flag limits right now. Please try again in a moment.".to_string()
        })?;
    let daily_cap = settings.daily_flag_cap.max(1);
    let now_utc = Utc::now();
    let since = now_utc - chrono::Duration::hours(24);
    let count = db::warnings::count_user_channel_flags_since(&state.pool, guild_id, user_id, since)
        .await
        .map_err(|err| {
            error!(guild_id, user_id, error = %err, "Failed to check member daily flag cap");
            "Could not check flag limits right now. Please try again in a moment.".to_string()
        })?;
    if count >= daily_cap {
        // Explicit 5-minute same-channel Yellow -> Red crisis escalation exemption: a member who
        // hit their daily cap on `/yellow` in this channel can still escalate that active incident
        // to `/red` (one escalation per yellow; repeat `/red` does not qualify).
        if flag_type == FlagType::Red {
            let escalation_since =
                now_utc - chrono::Duration::seconds(CRISIS_ESCALATION_WINDOW_SECS);
            match db::flag_abuse::has_escalatable_yellow_flag(
                &state.pool,
                guild_id,
                user_id,
                channel_id,
                escalation_since,
            )
            .await
            {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(err) => {
                    warn!(
                        guild_id,
                        user_id,
                        channel_id,
                        error = %err,
                        "Failed to verify same-channel crisis escalation exemption; enforcing daily cap"
                    );
                }
            }
        }
        let ask_mod_enabled = crate::bot::is_ask_mod_ready(&state.pool, guild_id).await;
        let help_clause = if ask_mod_enabled {
            "please use `/ask-a-mod open` or message a moderator directly."
        } else {
            "please message a moderator directly."
        };
        return Err(format!(
            "You have reached the daily limit of {daily_cap} channel flags in the past 24 hours. If something urgent needs moderator attention right now, {help_clause}"
        ));
    }
    Ok(())
}

pub enum MemberFlagPrecheck {
    Allowed {
        claim: FlagCooldownClaim,
        _submission_guard: tokio::sync::OwnedMutexGuard<()>,
    },
    Restricted(String),
    Blocked(String),
    ChannelDedup {
        message: String,
        prev_type: FlagType,
    },
}

/// Acquire the per-`(guild_id, user_id)` submission lock and verify active restriction,
/// daily cap (with 5-minute same-channel `Yellow -> Red` crisis exemption), and user/channel
/// cooldowns atomically. Callers must hold the returned `_submission_guard` until after the
/// `warnings` row has been inserted so concurrent commands cannot race past `daily_flag_cap`.
pub async fn acquire_member_flag_submission(
    state: &AppState,
    guild_id: u64,
    user_id: u64,
    channel_id: u64,
    flag_type: FlagType,
    now: Instant,
) -> MemberFlagPrecheck {
    let submission_guard = flag_submission_lock_for(guild_id, user_id)
        .lock_owned()
        .await;
    if let Err(msg) =
        crate::bot::flag_abuse::check_active_restriction_for_member(state, guild_id, user_id).await
    {
        return MemberFlagPrecheck::Restricted(msg);
    }
    if let Err(msg) = check_member_daily_cap(state, guild_id, user_id, channel_id, flag_type).await
    {
        return MemberFlagPrecheck::Blocked(msg);
    }
    let ask_mod_ready = crate::bot::is_ask_mod_ready(&state.pool, guild_id).await;
    match claim_member_flag_cooldown(state, guild_id, user_id, channel_id, flag_type, now) {
        Ok(claim) => MemberFlagPrecheck::Allowed {
            claim,
            _submission_guard: submission_guard,
        },
        Err(CooldownBlock::UserCooldown(msg)) => {
            let final_msg = if ask_mod_ready {
                msg
            } else {
                msg.replace(
                    "or use `/ask-a-mod open` to share more details privately.",
                    "or message a moderator directly to share more details.",
                )
            };
            MemberFlagPrecheck::Blocked(final_msg)
        }
        Err(CooldownBlock::ChannelDedup { message, prev_type }) => {
            let final_msg = if ask_mod_ready {
                message
            } else {
                format_channel_dedup_message_with_ask_mod(channel_id, prev_type, false)
            };
            MemberFlagPrecheck::ChannelDedup {
                message: final_msg,
                prev_type,
            }
        }
    }
}

async fn check_member_can_flag_channel(
    ctx: ActionCtx<'_>,
    guild_id: GuildId,
    member: &Member,
    target: GenericChannelId,
    is_staff: bool,
    gcfg: &ResolvedGuildConfig,
) -> Result<(), &'static str> {
    let now_unix = Utc::now().timestamp();
    let is_timed_out = member
        .communication_disabled_until
        .is_some_and(|until| until.unix_timestamp() > now_unix);
    let has_unapproved_role = gcfg
        .approval_unapproved_role_id
        .is_some_and(|rid| member.roles.contains(&RoleId::new(rid)));
    let is_waiting_room_channel = gcfg.approval_waiting_room_channel_id == Some(target.get());

    evaluate_member_flag_eligibility(MemberFlagEligibilityInput {
        is_staff,
        is_bot: member.user.bot(),
        is_timed_out,
        is_pending: member.pending(),
        is_guest: member.flags.contains(GuildMemberFlags::IS_GUEST),
        approval_enabled: gcfg.approval_enabled,
        has_unapproved_role,
        is_waiting_room_channel,
    })?;

    let is_current_channel = target == ctx.channel_id();

    let eval_channel = |guild: &serenity::Guild, ch: &serenity::GuildChannel| {
        if !matches!(
            ch.base.kind,
            ChannelType::Text | ChannelType::News | ChannelType::Voice
        ) {
            return Err("Pick a text channel, announcement channel, or thread.");
        }
        let perms = guild.user_permissions_in(ch, member);
        evaluate_channel_flag_access(ChannelFlagAccessInput {
            is_staff,
            is_owner_or_admin: guild.owner_id == member.user.id || perms.administrator(),
            can_view: perms.contains(Permissions::VIEW_CHANNEL),
            can_send: perms.contains(Permissions::SEND_MESSAGES),
            is_thread: false,
            is_private_thread: false,
            is_current_channel,
            thread_locked_or_archived: false,
            can_manage_threads: false,
        })
    };

    let eval_thread = |guild: &serenity::Guild, th: &serenity::GuildThread| {
        let Some(parent) = guild.viewable_channels.get(&th.parent_id) else {
            return Err("Couldn't verify permissions on that thread's channel.");
        };
        let perms = guild.user_permissions_in(parent, member);
        evaluate_channel_flag_access(ChannelFlagAccessInput {
            is_staff,
            is_owner_or_admin: guild.owner_id == member.user.id || perms.administrator(),
            can_view: perms.contains(Permissions::VIEW_CHANNEL),
            can_send: perms.contains(Permissions::SEND_MESSAGES_IN_THREADS),
            is_thread: true,
            is_private_thread: th.base.kind == ChannelType::PrivateThread,
            is_current_channel,
            thread_locked_or_archived: th.thread_metadata.locked() || th.thread_metadata.archived(),
            can_manage_threads: perms.contains(Permissions::MANAGE_THREADS),
        })
    };

    let cached_check = ctx.cache().guild(guild_id).and_then(|guild| {
        if let Some(ch) = guild.viewable_channels.get(&ChannelId::new(target.get())) {
            return Some(eval_channel(&guild, ch));
        }
        let th = guild.threads.iter().find(|t| t.id.get() == target.get())?;
        Some(eval_thread(&guild, th))
    });
    if let Some(res) = cached_check {
        return res;
    }

    match ctx.http().get_channel(target).await {
        Ok(serenity::Channel::GuildViewable(ch)) if ch.base.guild_id == guild_id => ctx
            .cache()
            .guild(guild_id)
            .map(|g| eval_channel(&g, &ch))
            .unwrap_or(Err(
                "Couldn't verify your permissions in that channel right now.",
            )),
        Ok(serenity::Channel::GuildThread(th)) if th.base.guild_id == guild_id => ctx
            .cache()
            .guild(guild_id)
            .map(|g| eval_thread(&g, &th))
            .unwrap_or(Err(
                "Couldn't verify your permissions in that thread right now.",
            )),
        _ => Err(if is_staff {
            "Pick a text channel or thread in this server that you can view."
        } else {
            "Pick a text channel or thread in this server where you can chat."
        }),
    }
}

struct ModalFlagSubmission {
    modal_sub: ModalInteraction,
    reason: String,
    allow_role_ping: bool,
    is_staff: bool,
}

async fn prompt_flag_modal(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    target_channel: GenericChannelId,
    is_red: bool,
    initial_is_staff: bool,
) -> Result<Option<ModalFlagSubmission>, BotError> {
    let modal_id = format!(
        "flag_{}_modal_{}",
        if is_red { "red" } else { "yellow" },
        ctx.id()
    );
    let title = if is_red {
        "Raise Red Flag"
    } else {
        "Raise Yellow Flag"
    };
    let mut fields = vec![modal_note(format!(
        "Posting an anonymous {} in <#{}> and alerting moderators{}. Your name and note are private to moderators and never shown in chat.",
        if is_red {
            "urgent stop notice"
        } else {
            "gentle reminder"
        },
        target_channel.get(),
        if is_red { " right away" } else { "" },
    ))];
    if is_red && initial_is_staff {
        fields.push(modal_checkbox(
            "Ping Staff Roles",
            "Notify moderator roles in the staff alert channel right away.",
            FIELD_RED_PING,
            true,
        ));
    }
    fields.push(modal_text_input(
        "Private Note for Moderators (Optional)",
        "Optional — only moderators see this, never shown in chat.",
        FIELD_FLAG_REASON,
        InputTextStyle::Paragraph,
        Some(
            if is_red {
                "Optional: what's happening that needs moderators right away?"
            } else {
                "Optional: what's making this channel feel tense or uncomfortable?"
            }
            .into(),
        ),
        None,
        false,
        450,
    ));

    let modal = CreateModal::new(modal_id.clone(), title).components(fields);
    let Some(modal_sub) = open_command_modal(ctx, &modal_id, modal, FLAG_MODAL_WAIT_SECS).await?
    else {
        return Ok(None);
    };

    if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
        return Ok(None);
    }

    let state = ctx.data();
    let gcfg = state.guild_config(guild_id.get()).await;
    let live_member = if modal_sub.guild_id == Some(guild_id) {
        resolve_live_member(ctx, guild_id, ctx.author().id, modal_sub.member.as_deref()).await
    } else {
        None
    };
    let Some(member) = live_member else {
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            "Couldn't verify your server membership right now, so nothing was posted.",
        )
        .await;
        return Ok(None);
    };

    let is_staff = member_is_staff_moderator(ctx.cache(), guild_id, &member, &state, &gcfg);
    if let Err(msg) = check_member_can_flag_channel(
        ActionCtx::from_command(ctx, &state),
        guild_id,
        &member,
        target_channel,
        is_staff,
        &gcfg,
    )
    .await
    {
        reply_modal_ephemeral(ctx.http(), &modal_sub, msg).await;
        return Ok(None);
    }

    let vals = ModalValues::extract(&modal_sub.data.components);
    let reason = vals.text(FIELD_FLAG_REASON).unwrap_or("").to_string();
    let allow_role_ping = if is_staff {
        vals.checkbox(FIELD_RED_PING).unwrap_or(true)
    } else {
        true
    };

    Ok(Some(ModalFlagSubmission {
        modal_sub,
        reason,
        allow_role_ping,
        is_staff,
    }))
}

async fn resolve_verified_guild_channel(
    ctx: ActionCtx<'_>,
    guild_id: GuildId,
    configured_id: Option<u64>,
    label: &str,
) -> Option<ChannelId> {
    let ch = configured_id
        .and_then(std::num::NonZeroU64::new)
        .map(|nz| ChannelId::new(nz.get()))?;
    if crate::bot::verify_channel_belongs_to_guild(
        ctx.http(),
        Some(ctx.cache()),
        guild_id.get(),
        ch.get(),
    )
    .await
    {
        Some(ch)
    } else {
        warn!(
            guild_id = guild_id.get(),
            channel_id = ch.get(),
            channel_kind = label,
            "Ignoring configured flag channel outside guild"
        );
        None
    }
}

pub(crate) fn format_yellow_reply_with_ask_mod(
    flag_id: Option<i64>,
    target_channel_id: u64,
    channel_posted: bool,
    is_staff: bool,
    ask_mod_ready: bool,
) -> String {
    if is_staff {
        let id_tag = flag_id.map(|id| format!(" **#{id}**")).unwrap_or_default();
        let db_note = if flag_id.is_none() {
            " ⚠️ Note: database logging failed — check server logs."
        } else {
            ""
        };
        if channel_posted {
            format!(
                "🟨 Posted yellow flag{id_tag} in <#{target_channel_id}> and notified staff.{db_note}"
            )
        } else {
            let logged_phrase = if flag_id.is_some() {
                " and logged it"
            } else {
                ""
            };
            format!(
                "🟨 Posted yellow flag{id_tag} in <#{target_channel_id}>{logged_phrase}. ⚠️ Heads up: no Flag Alerts or Mod Log channel could be reached.{db_note}"
            )
        }
    } else if channel_posted {
        format!(
            "🟨 Thank you for speaking up. An anonymous gentle reminder was posted in <#{target_channel_id}> and moderators have been notified privately (your name and note are never shown in chat). If things escalate, run `/red`."
        )
    } else if ask_mod_ready {
        format!(
            "🟨 An anonymous gentle reminder was posted in <#{target_channel_id}>, but I couldn't reach a moderator alert channel automatically. If you need staff attention right away, please use `/ask-a-mod open` or message a moderator directly."
        )
    } else {
        format!(
            "🟨 An anonymous gentle reminder was posted in <#{target_channel_id}>, but I couldn't reach a moderator alert channel automatically. If you need staff attention right away, please message a moderator directly."
        )
    }
}

#[cfg(test)]
pub(crate) fn format_yellow_reply(
    flag_id: Option<i64>,
    target_channel_id: u64,
    channel_posted: bool,
    is_staff: bool,
) -> String {
    format_yellow_reply_with_ask_mod(flag_id, target_channel_id, channel_posted, is_staff, true)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn format_red_reply_with_ask_mod(
    flag_id: Option<i64>,
    target_channel_id: u64,
    notify_total: usize,
    notified: usize,
    channel_posted: bool,
    role_pinged: bool,
    is_staff: bool,
    ask_mod_ready: bool,
) -> String {
    if !is_staff {
        return if channel_posted || notified > 0 {
            if ask_mod_ready {
                format!(
                    "🚨 Thank you for speaking up. An anonymous stop notice was posted in <#{target_channel_id}> and moderators have been alerted right away (your name and note are private to moderators). You can also run `/ask-a-mod open` if you'd like to talk privately with staff."
                )
            } else {
                format!(
                    "🚨 Thank you for speaking up. An anonymous stop notice was posted in <#{target_channel_id}> and moderators have been alerted right away (your name and note are private to moderators)."
                )
            }
        } else if ask_mod_ready {
            format!(
                "🚨 An anonymous stop notice was posted in <#{target_channel_id}>, but I couldn't reach a moderator alert channel or staff DMs automatically. Please message a moderator directly or use `/ask-a-mod open` right away."
            )
        } else {
            format!(
                "🚨 An anonymous stop notice was posted in <#{target_channel_id}>, but I couldn't reach a moderator alert channel or staff DMs automatically. Please message a moderator directly right away."
            )
        };
    }

    format_red_reply(
        flag_id,
        target_channel_id,
        notify_total,
        notified,
        channel_posted,
        role_pinged,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn format_red_reply(
    flag_id: Option<i64>,
    target_channel_id: u64,
    notify_total: usize,
    notified: usize,
    channel_posted: bool,
    role_pinged: bool,
    is_staff: bool,
) -> String {
    if !is_staff {
        return format_red_reply_with_ask_mod(
            flag_id,
            target_channel_id,
            notify_total,
            notified,
            channel_posted,
            role_pinged,
            false,
            true,
        );
    }

    let id_tag = flag_id.map(|id| format!(" **#{id}**")).unwrap_or_default();
    let db_note = if flag_id.is_none() {
        " ⚠️ Note: database logging failed — check server logs."
    } else {
        ""
    };
    let logged_clause = if flag_id.is_some() { ", logged," } else { "" };

    if notify_total == 0 {
        return if channel_posted {
            if role_pinged {
                format!(
                    "🚨 Red flag{id_tag} posted in <#{target_channel_id}>{logged_clause} and pinged staff in the alert channel.{db_note}"
                )
            } else {
                format!(
                    "🚨 Red flag{id_tag} posted in <#{target_channel_id}> and posted in the staff channel.{db_note}"
                )
            }
        } else {
            let logged_phrase = if flag_id.is_some() { " and logged" } else { "" };
            format!(
                "🚨 Red flag{id_tag} posted in <#{target_channel_id}>{logged_phrase}. ⚠️ Heads up: no staff DM recipients or staff alert channels are configured.{db_note}"
            )
        };
    }

    let fallback_note = if channel_posted && notified < notify_total {
        if role_pinged {
            " Pinged the staff channel too so it doesn't get missed."
        } else {
            " Posted in the staff channel too so it doesn't get missed."
        }
    } else if !channel_posted && notified == 0 {
        " ⚠️ Heads up: none of the staff DMs went through, and I couldn't reach a staff alert or mod-log channel."
    } else {
        ""
    };

    let staff_word = if notify_total == 1 {
        "staff member"
    } else {
        "staff members"
    };
    format!(
        "🚨 Red flag{id_tag} posted in <#{target_channel_id}>{logged_clause} and sent to {notified}/{notify_total} {staff_word}.{fallback_note}{db_note}"
    )
}

enum FlagExecution {
    Posted { reply: String, flag_id: Option<i64> },
    SendFailed(String),
}

async fn execute_yellow_flag(
    ctx: ActionCtx<'_>,
    guild_id: GuildId,
    actor: &Member,
    target_channel: GenericChannelId,
    reason: &str,
    is_staff: bool,
) -> FlagExecution {
    let public_card = vec![container(
        Color::from_rgb(250, 204, 21),
        vec![text(PUBLIC_YELLOW_NOTIFIED)],
    )];

    let mut sent_msg = match target_channel
        .send_message(
            ctx.http(),
            v2_channel_message(public_card, CreateAllowedMentions::new()),
        )
        .await
    {
        Ok(m) => m,
        Err(err) => {
            error!(channel_id = target_channel.get(), error = %err, "Failed to post yellow flag card");
            return FlagExecution::SendFailed(
                "I couldn't post the reminder there. Make sure I have permission to send messages in that channel.".into(),
            );
        }
    };

    // Once the public notice is posted, DB logging failures must NEVER abort staff alert delivery
    // or strand a false "Moderators have been given a heads-up" notice.
    let safe_reason = normalize_reason(reason, 450);
    let flag_id = match db::warnings::add_channel_warning(
        &ctx.data().pool,
        guild_id.get(),
        target_channel.get(),
        actor.user.id.get(),
        &safe_reason,
        FlagType::Yellow,
    )
    .await
    {
        Ok(id) => Some(id),
        Err(err) => {
            error!(
                guild_id = guild_id.get(),
                channel_id = target_channel.get(),
                error = %err,
                "Failed to persist yellow flag warning in DB; continuing with staff alert delivery"
            );
            None
        }
    };

    if let Err(err) = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "flag_yellow",
        None,
        Some(target_channel.get()),
        actor.user.id.get(),
        &safe_reason,
    )
    .await
    {
        error!(
            guild_id = guild_id.get(),
            channel_id = target_channel.get(),
            error = %err,
            "Failed to record flag_yellow moderation log entry; continuing with staff alert delivery"
        );
    }

    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    let alert_channel =
        resolve_verified_guild_channel(ctx, guild_id, gcfg.flag_alert_channel_id, "flag_alert")
            .await;
    let mod_log_channel =
        resolve_verified_guild_channel(ctx, guild_id, gcfg.mod_log_channel_id, "mod_log").await;

    let raised_by = if is_staff {
        format!("<@{}> (Staff)", actor.user.id.get())
    } else {
        format!("<@{}>", actor.user.id.get())
    };
    let jump_url = sent_msg.id.link(target_channel, Some(guild_id)).to_string();

    let build_yellow_staff_message = || {
        let title = match flag_id {
            Some(id) => format!("🟨 Yellow Flag #{id}"),
            None => "🟨 Yellow Flag (DB Log Failed)".to_string(),
        };
        let mut card = ModLogCard::new(title, Color::from_rgb(250, 204, 21))
            .field("Channel", format!("<#{}>", target_channel.get()))
            .field("Raised By", raised_by.clone())
            .block("Note", &safe_reason)
            .button(CreateButton::new_link(jump_url.clone()).label("Jump to Message"));
        if let Some(id) = flag_id {
            card = card.button(resolve_item_button(id, false));
        }
        v2_channel_message(card.into_components(), CreateAllowedMentions::new())
    };

    let mut channel_posted = false;
    let mut posted_to_mod_log = false;
    let mut saved_alert_msg: Option<(ChannelId, serenity::MessageId)> = None;
    let mut saved_log_msg: Option<(ChannelId, serenity::MessageId)> = None;

    if let Some(ch) = alert_channel {
        match ch
            .widen()
            .send_message(ctx.http(), build_yellow_staff_message())
            .await
        {
            Ok(sent_alert) => {
                channel_posted = true;
                if Some(ch) == mod_log_channel {
                    saved_log_msg = Some((ch, sent_alert.id));
                    posted_to_mod_log = true;
                } else {
                    saved_alert_msg = Some((ch, sent_alert.id));
                }
            }
            Err(err) => {
                warn!(channel_id = ch.get(), error = %err, "Failed to post yellow flag alert to dedicated alert channel");
            }
        }
    }

    if let Some(ml_ch) = mod_log_channel
        && !posted_to_mod_log
    {
        match ml_ch
            .widen()
            .send_message(ctx.http(), build_yellow_staff_message())
            .await
        {
            Ok(sent_ml) => {
                saved_log_msg = Some((ml_ch, sent_ml.id));
                channel_posted = true;
            }
            Err(err) => {
                warn!(channel_id = ml_ch.get(), error = %err, "Failed to post yellow flag alert to mod-log channel");
            }
        }
    }

    if let Some(id) = flag_id {
        if let Some((alert_ch, alert_msg)) = saved_alert_msg {
            let _ = db::warnings::set_warning_alert_message(
                &ctx.data().pool,
                guild_id.get(),
                id,
                alert_ch.get(),
                alert_msg.get(),
            )
            .await;
        }
        if let Some((log_ch, log_msg)) = saved_log_msg {
            let _ = db::warnings::set_warning_log_message(
                &ctx.data().pool,
                guild_id.get(),
                id,
                log_ch.get(),
                log_msg.get(),
            )
            .await;
        }
    }

    if !channel_posted {
        let fallback_card = vec![container(
            Color::from_rgb(250, 204, 21),
            vec![text(PUBLIC_YELLOW_UNNOTIFIED)],
        )];
        let _ = sent_msg
            .edit(
                ctx.http(),
                EditMessage::new()
                    .flags(MessageFlags::IS_COMPONENTS_V2)
                    .components(fallback_card)
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await;
    }

    let ask_mod_ready = crate::bot::is_ask_mod_ready(&ctx.data().pool, guild_id.get()).await;
    FlagExecution::Posted {
        reply: format_yellow_reply_with_ask_mod(
            flag_id,
            target_channel.get(),
            channel_posted,
            is_staff,
            ask_mod_ready,
        ),
        flag_id,
    }
}

async fn execute_red_flag(
    ctx: ActionCtx<'_>,
    guild_id: GuildId,
    actor: &Member,
    target_channel: GenericChannelId,
    reason: &str,
    allow_role_ping: bool,
    is_staff: bool,
) -> FlagExecution {
    let public_card = vec![container(Color::RED, vec![text(PUBLIC_RED_NOTIFIED)])];

    let mut sent_msg = match target_channel
        .send_message(
            ctx.http(),
            v2_channel_message(public_card, CreateAllowedMentions::new()),
        )
        .await
    {
        Ok(m) => m,
        Err(err) => {
            error!(channel_id = target_channel.get(), error = %err, "Failed to post red flag card");
            return FlagExecution::SendFailed(
                "I couldn't post the notice there. Make sure I have permission to send messages in that channel.".into(),
            );
        }
    };

    // Once the public stop notice is posted, DB errors must NEVER abort urgent staff alerts.
    let safe_reason = normalize_reason(reason, 450);
    let flag_id = match db::warnings::add_channel_warning(
        &ctx.data().pool,
        guild_id.get(),
        target_channel.get(),
        actor.user.id.get(),
        &safe_reason,
        FlagType::Red,
    )
    .await
    {
        Ok(id) => Some(id),
        Err(err) => {
            error!(
                guild_id = guild_id.get(),
                channel_id = target_channel.get(),
                error = %err,
                "Failed to persist red flag warning in DB; continuing with urgent staff alerts"
            );
            None
        }
    };

    if let Err(err) = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "flag_red",
        None,
        Some(target_channel.get()),
        actor.user.id.get(),
        &safe_reason,
    )
    .await
    {
        error!(
            guild_id = guild_id.get(),
            channel_id = target_channel.get(),
            error = %err,
            "Failed to record flag_red moderation log entry; continuing with urgent staff alerts"
        );
    }

    let channel_name = ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| {
            g.viewable_channels
                .iter()
                .find(|c| c.id.get() == target_channel.get())
                .map(|c| c.base.name.to_string())
                .or_else(|| {
                    g.threads
                        .iter()
                        .find(|t| t.id.get() == target_channel.get())
                        .map(|t| t.base.name.to_string())
                })
        })
        .unwrap_or_else(|| target_channel.get().to_string());
    let invoker_name = actor.display_name();
    let invoker_id = actor.user.id.get();
    let invoker_label = if is_staff {
        format!("**{invoker_name}** (<@{invoker_id}>, Staff)")
    } else {
        format!("**{invoker_name}** (<@{invoker_id}>)")
    };

    let build_alert_container = || {
        let heading = match flag_id {
            Some(id) => format!(
                "### 🚨 Red Flag #{id}\n{invoker_label} flagged <#{}> (`#{channel_name}`).",
                target_channel.get()
            ),
            None => format!(
                "### 🚨 Red Flag (DB Log Failed)\n{invoker_label} flagged <#{}> (`#{channel_name}`).",
                target_channel.get()
            ),
        };
        let mut buttons = vec![
            CreateButton::new_link(sent_msg.id.link(target_channel, Some(guild_id)).to_string())
                .label("Jump to Message"),
        ];
        if let Some(id) = flag_id {
            buttons.push(resolve_item_button(id, false));
        }
        container(
            Color::DARK_RED,
            vec![
                text(heading),
                divider(),
                text(safe_v2_text(&format!("**Note**\n{safe_reason}"), 1_500)),
                divider(),
                button_row(buttons),
            ],
        )
    };

    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    let alert_channel =
        resolve_verified_guild_channel(ctx, guild_id, gcfg.flag_alert_channel_id, "flag_alert")
            .await;
    let mod_log_channel =
        resolve_verified_guild_channel(ctx, guild_id, gcfg.mod_log_channel_id, "mod_log").await;

    let mod_roles: Vec<RoleId> = gcfg
        .flag_moderator_role_ids
        .iter()
        .copied()
        .map(RoleId::new)
        .collect();

    let build_alert_message = |with_ping: bool| {
        if with_ping && !mod_roles.is_empty() {
            let mentions = mod_roles
                .iter()
                .map(|r| format!("<@&{}>", r.get()))
                .collect::<Vec<_>>()
                .join(" ");
            let banner = match flag_id {
                Some(id) => format!("🚨 Urgent Red Flag **#{id}** needs attention: {mentions}"),
                None => format!("🚨 Urgent Red Flag needs attention: {mentions}"),
            };
            let comps = vec![
                CreateComponent::TextDisplay(CreateTextDisplay::new(banner)),
                build_alert_container(),
            ];
            v2_channel_message(comps, CreateAllowedMentions::new().roles(mod_roles.clone()))
        } else {
            v2_channel_message(vec![build_alert_container()], CreateAllowedMentions::new())
        }
    };

    // Deliver urgent staff channel alerts BEFORE DM fan-out so DM rate limits never delay
    // `#flag-alerts` or `#mod-log` visibility during a live crisis.
    let mut channel_posted = false;
    let mut role_pinged = false;
    let mut posted_to_mod_log = false;
    let mut saved_alert_msg: Option<(ChannelId, serenity::MessageId)> = None;
    let mut saved_log_msg: Option<(ChannelId, serenity::MessageId)> = None;

    if let Some(ch) = alert_channel {
        match ch
            .widen()
            .send_message(ctx.http(), build_alert_message(allow_role_ping))
            .await
        {
            Ok(sent_alert) => {
                channel_posted = true;
                role_pinged = allow_role_ping && !mod_roles.is_empty();
                if Some(ch) == mod_log_channel {
                    saved_log_msg = Some((ch, sent_alert.id));
                    posted_to_mod_log = true;
                } else {
                    saved_alert_msg = Some((ch, sent_alert.id));
                }
            }
            Err(err) => {
                warn!(channel_id = ch.get(), error = %err, "Failed to post red flag alert to dedicated alert channel");
            }
        }
    }

    if let Some(ml_ch) = mod_log_channel
        && !posted_to_mod_log
    {
        let fallback_ping = !channel_posted && allow_role_ping;
        match ml_ch
            .widen()
            .send_message(ctx.http(), build_alert_message(fallback_ping))
            .await
        {
            Ok(sent_ml) => {
                saved_log_msg = Some((ml_ch, sent_ml.id));
                if !channel_posted {
                    channel_posted = true;
                    role_pinged = fallback_ping && !mod_roles.is_empty();
                }
            }
            Err(err) => {
                warn!(channel_id = ml_ch.get(), error = %err, "Failed to post red flag alert to mod-log channel");
            }
        }
    }

    if let Some(id) = flag_id {
        if let Some((alert_ch, alert_msg)) = saved_alert_msg {
            let _ = db::warnings::set_warning_alert_message(
                &ctx.data().pool,
                guild_id.get(),
                id,
                alert_ch.get(),
                alert_msg.get(),
            )
            .await;
        }
        if let Some((log_ch, log_msg)) = saved_log_msg {
            let _ = db::warnings::set_warning_log_message(
                &ctx.data().pool,
                guild_id.get(),
                id,
                log_ch.get(),
                log_msg.get(),
            )
            .await;
        }
    }

    let notify_ids = gcfg.flag_notify_user_ids.clone();
    let http = ctx.http();
    let cache = ctx.cache();
    let notified: usize = stream::iter(notify_ids.iter().copied().take(25))
        .map(|uid| {
            let payload =
                v2_channel_message(vec![build_alert_container()], CreateAllowedMentions::new());
            async move {
                // Defense-in-depth (`SEC-05`): verify the target is a current non-bot member of
                // this guild before opening a DM channel (protects against departed staff or
                // legacy unvalidated rows).
                let target_uid = UserId::new(uid);
                let is_active_human_member = match cache
                    .guild(guild_id)
                    .and_then(|g| g.members.get(&target_uid).map(|m| !m.user.bot()))
                {
                    Some(human) => human,
                    None => match guild_id.member(http, target_uid).await {
                        Ok(member) => !member.user.bot(),
                        Err(_) => false,
                    },
                };
                if !is_active_human_member {
                    warn!(
                        guild_id = guild_id.get(),
                        user_id = uid,
                        "Skipping red flag notify DM for user who is not an active member of this server"
                    );
                    return 0usize;
                }
                match target_uid.create_dm_channel(http).await {
                    Ok(dm) => match dm.id.widen().send_message(http, payload).await {
                        Ok(_) => 1usize,
                        Err(err) => {
                            warn!(user_id = uid, error = %err, "Could not DM staff member for red flag");
                            0usize
                        }
                    },
                    Err(err) => {
                        warn!(user_id = uid, error = %err, "Could not open DM channel with staff member");
                        0usize
                    }
                }
            }
        })
        .buffer_unordered(4)
        .fold(0usize, |acc, n| async move { acc + n })
        .await;

    let ask_mod_ready = crate::bot::is_ask_mod_ready(&ctx.data().pool, guild_id.get()).await;
    if !channel_posted && notified == 0 {
        let honest_card = vec![container(
            Color::RED,
            vec![text(public_red_unnotified_text(ask_mod_ready))],
        )];
        let _ = sent_msg
            .edit(
                ctx.http(),
                EditMessage::new()
                    .flags(MessageFlags::IS_COMPONENTS_V2)
                    .components(honest_card)
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await;
    }

    FlagExecution::Posted {
        reply: format_red_reply_with_ask_mod(
            flag_id,
            target_channel.get(),
            notify_ids.len(),
            notified,
            channel_posted,
            role_pinged,
            is_staff,
            ask_mod_ready,
        ),
        flag_id,
    }
}

/// Raise a flag, rechecking the member's restriction, daily cap and cooldown first.
///
/// `Ok` means the notice is up in the channel. `Err` says why nothing was posted.
#[allow(clippy::too_many_arguments)]
async fn execute_flag_with_safeguards(
    ctx: ActionCtx<'_>,
    guild_id: GuildId,
    actor: &Member,
    target_channel: GenericChannelId,
    flag_type: FlagType,
    reason: &str,
    allow_role_ping: bool,
    is_staff: bool,
) -> Result<String, String> {
    let state = ctx.data();
    let user_id = actor.user.id.get();

    let (claim, submission_guard) = if !is_staff {
        match acquire_member_flag_submission(
            state,
            guild_id.get(),
            user_id,
            target_channel.get(),
            flag_type,
            Instant::now(),
        )
        .await
        {
            MemberFlagPrecheck::Allowed {
                claim,
                _submission_guard,
            } => (Some(claim), Some(_submission_guard)),
            MemberFlagPrecheck::Restricted(msg) => {
                if flag_type == FlagType::Red {
                    let state_bg = state.clone();
                    let gid = guild_id.get();
                    let cid = target_channel.get();
                    state.spawn_tracked(async move {
                        let _ = crate::bot::flag_abuse::record_restricted_red_attempt(
                            &state_bg,
                            gid,
                            user_id,
                            cid,
                            Instant::now(),
                        )
                        .await;
                    });
                }
                return Err(msg);
            }
            MemberFlagPrecheck::Blocked(msg) => return Err(msg),
            MemberFlagPrecheck::ChannelDedup { message, prev_type } => {
                if flag_type == FlagType::Yellow && prev_type == FlagType::Yellow {
                    let (http, cache) = ctx.handles();
                    let state_bg = state.clone();
                    state.spawn_tracked(async move {
                        crate::bot::flag_abuse::on_dedup_blocked_yellow_attempt(
                            &http,
                            &cache,
                            &state_bg,
                            guild_id,
                            target_channel,
                            user_id,
                        )
                        .await;
                    });
                }
                return Err(message);
            }
        }
    } else {
        (None, None)
    };

    let outcome = match flag_type {
        FlagType::Red => {
            execute_red_flag(
                ctx,
                guild_id,
                actor,
                target_channel,
                reason,
                allow_role_ping,
                is_staff,
            )
            .await
        }
        FlagType::Yellow => {
            execute_yellow_flag(ctx, guild_id, actor, target_channel, reason, is_staff).await
        }
    };

    // Release the per-user submission lock once DB persistence is complete and BEFORE acquiring
    // any per-guild flag-abuse lock inside `on_channel_flag_persisted`.
    drop(submission_guard);

    match outcome {
        FlagExecution::Posted { reply, flag_id } => {
            if is_staff {
                record_staff_channel_flag(
                    state,
                    guild_id.get(),
                    target_channel.get(),
                    flag_type,
                    Instant::now(),
                );
            }
            crate::bot::flag_abuse::on_channel_flag_persisted(
                ctx.http(),
                ctx.cache(),
                state,
                guild_id,
                target_channel,
                user_id,
                flag_type,
                flag_id,
                is_staff,
            )
            .await;
            Ok(reply)
        }
        FlagExecution::SendFailed(reply) => {
            if let Some(c) = claim {
                c.rollback(state);
            }
            Err(reply)
        }
    }
}

async fn run_flag_command(
    ctx: BotContext<'_>,
    is_red: bool,
    reason: Option<String>,
    channel: Option<GenericChannelId>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let Some(member) = ctx.author_member().await else {
        ctx.send(
            poise::CreateReply::default()
                .content("Couldn't verify your server membership right now. Try again in a moment.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let state = ctx.data();
    let gcfg = state.guild_config(guild_id.get()).await;
    let is_staff = member_is_staff_moderator(ctx.cache(), guild_id, &member, &state, &gcfg);
    let target_channel = channel.unwrap_or_else(|| ctx.channel_id());
    let flag_type = if is_red {
        FlagType::Red
    } else {
        FlagType::Yellow
    };

    if let Err(msg) = check_member_can_flag_channel(
        ActionCtx::from_command(ctx, &state),
        guild_id,
        &member,
        target_channel,
        is_staff,
        &gcfg,
    )
    .await
    {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    // Check active restriction, daily cap, and cooldowns upfront so blocked members find out
    // immediately rather than after filling out the form.
    if !is_staff {
        if let Err(msg) = crate::bot::flag_abuse::check_active_restriction_for_member(
            &state,
            guild_id.get(),
            member.user.id.get(),
        )
        .await
        {
            // Reply immediately before spawning background staff visibility logging so Discord's
            // 3-second interaction acknowledgment deadline is never threatened.
            let send_res = ctx
                .send(poise::CreateReply::default().content(msg).ephemeral(true))
                .await;
            if flag_type == FlagType::Red {
                let state_bg = state.clone();
                let gid = guild_id.get();
                let uid = member.user.id.get();
                let cid = target_channel.get();
                state.spawn_tracked(async move {
                    let _ = crate::bot::flag_abuse::record_restricted_red_attempt(
                        &state_bg,
                        gid,
                        uid,
                        cid,
                        Instant::now(),
                    )
                    .await;
                });
            }
            send_res?;
            return Ok(());
        }
        if let Err(msg) = check_member_daily_cap(
            &state,
            guild_id.get(),
            member.user.id.get(),
            target_channel.get(),
            flag_type,
        )
        .await
        {
            ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
                .await?;
            return Ok(());
        }
        match peek_member_flag_cooldown(
            &state,
            guild_id.get(),
            member.user.id.get(),
            target_channel.get(),
            flag_type,
            Instant::now(),
        ) {
            Ok(()) => {}
            Err(CooldownBlock::UserCooldown(msg)) => {
                ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
                    .await?;
                return Ok(());
            }
            Err(CooldownBlock::ChannelDedup { message, prev_type }) => {
                // Acknowledge the Discord interaction FIRST (<100ms), then run velocity
                // escalation + DM fan-out asynchronously so Discord's 3s deadline never times out.
                let send_res = ctx
                    .send(
                        poise::CreateReply::default()
                            .content(message)
                            .ephemeral(true),
                    )
                    .await;
                if flag_type == FlagType::Yellow && prev_type == FlagType::Yellow {
                    let http = ctx.serenity_context().http.clone();
                    let cache = ctx.serenity_context().cache.clone();
                    let state_bg = state.clone();
                    let reporter_id = member.user.id.get();
                    state.spawn_tracked(async move {
                        crate::bot::flag_abuse::on_dedup_blocked_yellow_attempt(
                            &http,
                            &cache,
                            &state_bg,
                            guild_id,
                            target_channel,
                            reporter_id,
                        )
                        .await;
                    });
                }
                send_res?;
                return Ok(());
            }
        }
    }

    if let Some(r) = reason.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        ctx.defer_ephemeral().await?;
        let (Ok(reply) | Err(reply)) = execute_flag_with_safeguards(
            ActionCtx::from_command(ctx, &state),
            guild_id,
            &member,
            target_channel,
            flag_type,
            r,
            true,
            is_staff,
        )
        .await;
        ctx.say(reply).await?;
        return Ok(());
    }

    if let Some(sub) = prompt_flag_modal(ctx, guild_id, target_channel, is_red, is_staff).await? {
        let (Ok(reply) | Err(reply)) = execute_flag_with_safeguards(
            ActionCtx::from_command(ctx, &state),
            guild_id,
            &member,
            target_channel,
            flag_type,
            &sub.reason,
            sub.allow_role_ping,
            sub.is_staff,
        )
        .await;
        reply_modal_ephemeral(ctx.http(), &sub.modal_sub, reply).await;
    }
    Ok(())
}

/// Ask chat to cool down a tense or uncomfortable conversation and alert moderators privately.
#[poise::command(slash_command, guild_only)]
pub async fn yellow(
    ctx: BotContext<'_>,
    #[description = "Optional private note for moderators (never shown in chat; leave blank for a form)"]
    #[max_length = 450]
    reason: Option<String>,
    #[description = "Channel or thread to flag (defaults to here)"] channel: Option<
        GenericChannelId,
    >,
) -> Result<(), BotError> {
    run_flag_command(ctx, false, reason, channel).await
}

/// Ask a conversation to stop immediately and alert moderators right away.
#[poise::command(slash_command, guild_only)]
pub async fn red(
    ctx: BotContext<'_>,
    #[description = "Optional private note for moderators (never shown in chat; leave blank for a form)"]
    #[max_length = 450]
    reason: Option<String>,
    #[description = "Channel or thread to flag (defaults to here)"] channel: Option<
        GenericChannelId,
    >,
) -> Result<(), BotError> {
    run_flag_command(ctx, true, reason, channel).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_member_eligibility() -> MemberFlagEligibilityInput {
        MemberFlagEligibilityInput {
            is_staff: false,
            is_bot: false,
            is_timed_out: false,
            is_pending: false,
            is_guest: false,
            approval_enabled: true,
            has_unapproved_role: false,
            is_waiting_room_channel: false,
        }
    }

    #[test]
    fn eligibility_allows_approved_members_and_blocks_restricted_states() {
        assert!(evaluate_member_flag_eligibility(base_member_eligibility()).is_ok());

        let mut timed_out = base_member_eligibility();
        timed_out.is_timed_out = true;
        assert!(evaluate_member_flag_eligibility(timed_out).is_err());

        let mut pending = base_member_eligibility();
        pending.is_pending = true;
        assert!(evaluate_member_flag_eligibility(pending).is_err());

        let mut guest = base_member_eligibility();
        guest.is_guest = true;
        assert!(evaluate_member_flag_eligibility(guest).is_err());

        let mut unapproved = base_member_eligibility();
        unapproved.has_unapproved_role = true;
        assert!(evaluate_member_flag_eligibility(unapproved).is_err());

        // When approval module is disabled, the unapproved role ID does not block members.
        unapproved.approval_enabled = false;
        assert!(evaluate_member_flag_eligibility(unapproved).is_ok());

        let mut waiting_room = base_member_eligibility();
        waiting_room.is_waiting_room_channel = true;
        assert!(evaluate_member_flag_eligibility(waiting_room).is_err());

        // Staff bypass member waiting-room / unapproved checks.
        waiting_room.is_staff = true;
        waiting_room.has_unapproved_role = true;
        assert!(evaluate_member_flag_eligibility(waiting_room).is_ok());

        let mut bot_user = base_member_eligibility();
        bot_user.is_bot = true;
        bot_user.is_staff = true;
        assert!(evaluate_member_flag_eligibility(bot_user).is_err());
    }

    #[test]
    fn channel_access_enforces_send_permissions_for_members_and_allows_staff_view() {
        let base_ch = ChannelFlagAccessInput {
            is_staff: false,
            is_owner_or_admin: false,
            can_view: true,
            can_send: true,
            is_thread: false,
            is_private_thread: false,
            is_current_channel: true,
            thread_locked_or_archived: false,
            can_manage_threads: false,
        };
        assert!(evaluate_channel_flag_access(base_ch).is_ok());

        // Member cannot flag a read-only channel (e.g., #announcements, #rules, locked channel).
        let read_only = ChannelFlagAccessInput {
            can_send: false,
            ..base_ch
        };
        assert!(evaluate_channel_flag_access(read_only).is_err());

        // Staff moderator CAN still flag a read-only channel they can view.
        let staff_read_only = ChannelFlagAccessInput {
            is_staff: true,
            ..read_only
        };
        assert!(evaluate_channel_flag_access(staff_read_only).is_ok());

        // Neither staff nor member can flag a channel they cannot view (unless owner/admin).
        let hidden = ChannelFlagAccessInput {
            is_staff: true,
            can_view: false,
            ..base_ch
        };
        assert!(evaluate_channel_flag_access(hidden).is_err());

        // Member cannot flag locked/archived thread unless they hold MANAGE_THREADS.
        let locked_thread = ChannelFlagAccessInput {
            is_thread: true,
            thread_locked_or_archived: true,
            ..base_ch
        };
        assert!(evaluate_channel_flag_access(locked_thread).is_err());
        assert!(
            evaluate_channel_flag_access(ChannelFlagAccessInput {
                can_manage_threads: true,
                ..locked_thread
            })
            .is_ok()
        );

        // Member cannot target someone else's private thread from another channel,
        // but CAN flag a private thread they are currently inside.
        let other_private_thread = ChannelFlagAccessInput {
            is_thread: true,
            is_private_thread: true,
            is_current_channel: false,
            ..base_ch
        };
        assert!(evaluate_channel_flag_access(other_private_thread).is_err());
        let current_private_thread = ChannelFlagAccessInput {
            is_current_channel: true,
            ..other_private_thread
        };
        assert!(evaluate_channel_flag_access(current_private_thread).is_ok());
    }

    #[test]
    fn cooldown_window_allows_immediate_yellow_to_red_escalation() {
        let start = Instant::now();
        let after_10s = start + Duration::from_secs(10);
        let after_130s = start + Duration::from_secs(130);

        // First flag is allowed.
        assert!(
            check_flag_cooldown_window(None, FlagType::Yellow, MEMBER_FLAG_USER_COOLDOWN, start)
                .is_ok()
        );

        // Repeat yellow within window is blocked.
        let repeat_yellow = check_flag_cooldown_window(
            Some((start, FlagType::Yellow)),
            FlagType::Yellow,
            MEMBER_FLAG_USER_COOLDOWN,
            after_10s,
        );
        assert_eq!(repeat_yellow, Err((110, FlagType::Yellow)));

        // Escalating Yellow -> Red immediately is ALWAYS allowed.
        assert!(
            check_flag_cooldown_window(
                Some((start, FlagType::Yellow)),
                FlagType::Red,
                MEMBER_FLAG_USER_COOLDOWN,
                after_10s,
            )
            .is_ok()
        );

        // Repeat Red or downgrading Red -> Yellow within window is blocked.
        assert_eq!(
            check_flag_cooldown_window(
                Some((start, FlagType::Red)),
                FlagType::Red,
                MEMBER_FLAG_USER_COOLDOWN,
                after_10s,
            ),
            Err((110, FlagType::Red))
        );
        assert_eq!(
            check_flag_cooldown_window(
                Some((start, FlagType::Red)),
                FlagType::Yellow,
                MEMBER_FLAG_USER_COOLDOWN,
                after_10s,
            ),
            Err((110, FlagType::Red))
        );

        // Expired window allows flagging again.
        assert!(
            check_flag_cooldown_window(
                Some((start, FlagType::Red)),
                FlagType::Yellow,
                MEMBER_FLAG_USER_COOLDOWN,
                after_130s,
            )
            .is_ok()
        );
    }

    #[test]
    fn replies_protect_member_privacy_and_report_delivery_honestly() {
        // Member yellow: reassuring, no internal flag ID/counts, honest when undelivered.
        let m_yellow_ok = format_yellow_reply(Some(42), 1234, true, false);
        assert!(m_yellow_ok.contains("moderators have been notified privately"));
        assert!(!m_yellow_ok.contains("#42"));

        let m_yellow_fail = format_yellow_reply(Some(42), 1234, false, false);
        assert!(m_yellow_fail.contains("couldn't reach a moderator alert channel"));
        assert!(m_yellow_fail.contains("/ask-a-mod open"));

        // Member red: does not leak staff DM recipient counts, honest on total delivery failure.
        let m_red_ok = format_red_reply(Some(99), 1234, 3, 2, true, true, false);
        assert!(m_red_ok.contains("moderators have been alerted right away"));
        assert!(!m_red_ok.contains("2/3"));
        assert!(!m_red_ok.contains("#99"));

        let m_red_fail = format_red_reply(Some(99), 1234, 2, 0, false, false, false);
        assert!(m_red_fail.contains("couldn't reach a moderator alert channel or staff DMs"));
        assert!(m_red_fail.contains("/ask-a-mod open"));

        // Staff red: retains operational counts and flag ID; notes DB failure when flag_id is None.
        let s_red = format_red_reply(Some(99), 1234, 3, 2, true, true, true);
        assert!(s_red.contains("#99"));
        assert!(s_red.contains("2/3 staff members"));

        let s_red_nodb = format_red_reply(None, 1234, 3, 2, true, true, true);
        assert!(s_red_nodb.contains("<#1234>"));
        assert!(!s_red_nodb.contains("**#"));
        assert!(s_red_nodb.contains("database logging failed"));

        let s_yellow_nodb = format_yellow_reply(None, 1234, true, true);
        assert!(s_yellow_nodb.contains("<#1234>"));
        assert!(!s_yellow_nodb.contains("**#"));
        assert!(s_yellow_nodb.contains("database logging failed"));

        // When Ask a Mod is not enabled/configured, replies and unnotified cards omit `/ask-a-mod open`.
        let m_yellow_no_am = format_yellow_reply_with_ask_mod(Some(42), 1234, false, false, false);
        assert!(!m_yellow_no_am.contains("/ask-a-mod open"));
        assert!(m_yellow_no_am.contains("message a moderator directly"));

        let m_red_no_am =
            format_red_reply_with_ask_mod(Some(99), 1234, 2, 0, false, false, false, false);
        assert!(!m_red_no_am.contains("/ask-a-mod open"));
        assert!(!public_red_unnotified_text(false).contains("/ask-a-mod open"));
        assert!(public_red_unnotified_text(true).contains("/ask-a-mod open"));
    }

    #[tokio::test]
    async fn cooldown_claim_escalates_dedups_and_rolls_back_cleanly() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://wlm:wlm@127.0.0.1:5432/wlm_test_unused")
            .expect("lazy pool");
        let cfg = crate::config::AppConfig::from_map(&std::collections::HashMap::new());
        let state = AppState::new(
            pool,
            cfg,
            Vec::new(),
            tokio_util::sync::CancellationToken::new(),
        );
        let t0 = Instant::now();
        let guild_a = 1001;
        let guild_b = 2002;
        let user_1 = 501;
        let user_2 = 502;
        let ch_1 = 901;
        let ch_2 = 902;

        // 1. User 1 raises Yellow in ch_1.
        let claim1 =
            claim_member_flag_cooldown(&state, guild_a, user_1, ch_1, FlagType::Yellow, t0)
                .expect("initial yellow succeeds");
        assert!(
            matches!(
                peek_member_flag_cooldown(
                    &state,
                    guild_a,
                    user_1,
                    ch_2,
                    FlagType::Yellow,
                    t0 + Duration::from_secs(5),
                ),
                Err(CooldownBlock::UserCooldown(_))
            ),
            "same user cannot raise another yellow in another channel during user cooldown"
        );

        // 2. User 2 cannot post a duplicate Yellow in ch_1 within 60s, AND is NOT put on user cooldown.
        let dup = claim_member_flag_cooldown(
            &state,
            guild_a,
            user_2,
            ch_1,
            FlagType::Yellow,
            t0 + Duration::from_secs(5),
        );
        assert!(matches!(
            dup,
            Err(CooldownBlock::ChannelDedup {
                prev_type: FlagType::Yellow,
                ..
            })
        ));
        assert!(
            state.flag_user_cooldowns.get(&(guild_a, user_2)).is_none(),
            "rejected channel dedup must roll back user cooldown slot"
        );

        // 3. User 1 CAN immediately escalate ch_1 from Yellow -> Red; rolling back restores Yellow!
        let esc = claim_member_flag_cooldown(
            &state,
            guild_a,
            user_1,
            ch_1,
            FlagType::Red,
            t0 + Duration::from_secs(10),
        )
        .expect("yellow -> red escalation must bypass both user and channel cooldowns");
        esc.rollback(&state);
        assert_eq!(
            state
                .flag_user_cooldowns
                .get(&(guild_a, user_1))
                .map(|e| *e.value()),
            Some((t0, FlagType::Yellow))
        );
        assert_eq!(
            state
                .flag_channel_cooldowns
                .get(&(guild_a, ch_1))
                .map(|e| *e.value()),
            Some((t0, FlagType::Yellow))
        );

        // 4. Rolling back claim1 clears both maps completely.
        claim1.rollback(&state);
        assert!(state.flag_user_cooldowns.is_empty());
        assert!(state.flag_channel_cooldowns.is_empty());

        // 5. Staff Red flag sets channel dedup; subsequent staff Yellow does NOT downgrade active Red.
        record_staff_channel_flag(&state, guild_a, ch_1, FlagType::Red, t0);
        record_staff_channel_flag(
            &state,
            guild_a,
            ch_1,
            FlagType::Yellow,
            t0 + Duration::from_secs(5),
        );
        assert_eq!(
            state
                .flag_channel_cooldowns
                .get(&(guild_a, ch_1))
                .map(|e| e.value().1),
            Some(FlagType::Red)
        );

        // 6. cleanup_guild_runtime_state purges guild_a without touching guild_b.
        record_staff_channel_flag(&state, guild_b, ch_1, FlagType::Yellow, t0);
        state.cleanup_guild_runtime_state(guild_a);
        assert!(state.flag_channel_cooldowns.get(&(guild_a, ch_1)).is_none());
        assert!(state.flag_channel_cooldowns.get(&(guild_b, ch_1)).is_some());
    }
}

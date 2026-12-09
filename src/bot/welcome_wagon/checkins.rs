use std::time::Duration;

use chrono::Utc;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelId, Color, CreateAllowedMentions, CreateButton, CreateComponent,
    EditInteractionResponse, GuildId, Interaction, MessageFlags, RoleId, UserId,
};
use tracing::{info, warn};

use crate::bot::moderation::{ModLogCard, send_mod_log_v2};
use crate::bot::rehearsal::{
    EVENT_WELCOME_CHECKIN, SEVERITY_ACTION, SEVERITY_INFO, ShadowEventPayload,
};
use crate::bot::ui::{
    button_row, container, divider, safe_v2_text, send_text_followup, text, unicode_emoji,
    v2_channel_message,
};
use crate::db;
use crate::db::onboarding::{OnboardingError, checkins, welcome_queue};
use crate::serde_snowflake::{format_discord_timestamp, from_db_id, truncate_chars};
use crate::state::AppState;

pub const JOB_CHECKIN_DMS: &str = "onboarding_checkin_dms";
pub const JOB_FALLING_OFF: &str = "falling_off_detection";
pub const CHECKIN_CUSTOM_ID_PREFIX: &str = "checkin:";
const STALE_CLAIM_MINUTES: i64 = 15;
const MAX_TRANSIENT_RETRIES: u8 = 5;
const TRANSIENT_RETRY_DELAY_MINUTES: i64 = 10;

/// Classification of Discord API errors during check-in DM delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckinErrorDisposition {
    /// Discord error `50007` (Cannot send messages to this user — DMs disabled or blocked).
    DmClosed,
    /// Transient error (HTTP 429 rate limit, 5xx server error, or transport/network blip) — retry.
    RetryTransient,
    /// Non-retryable 4xx failure (e.g., invalid user, bad payload).
    PermanentFailure,
}

/// Pure classifier mapping HTTP status + optional Discord JSON error code to retry disposition.
pub fn classify_checkin_http_error(
    status: serenity::http::StatusCode,
    discord_code: Option<i64>,
) -> CheckinErrorDisposition {
    if discord_code == Some(50007) {
        return CheckinErrorDisposition::DmClosed;
    }
    if status == serenity::http::StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
        return CheckinErrorDisposition::RetryTransient;
    }
    CheckinErrorDisposition::PermanentFailure
}

/// Inspect a Serenity error structurally to distinguish Discord code `50007` (`dm_closed`),
/// transient 429/5xx/network errors (retryable), and permanent 4xx failures.
pub fn classify_checkin_discord_error(err: &serenity::Error) -> CheckinErrorDisposition {
    match err {
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(resp)) => {
            classify_checkin_http_error(resp.status_code, Some(resp.error.code.0 as i64))
        }
        serenity::Error::Http(_) => CheckinErrorDisposition::RetryTransient,
        _ => CheckinErrorDisposition::PermanentFailure,
    }
}

fn parse_checkin_retry_count(error_detail: Option<&str>) -> u8 {
    let Some(raw) = error_detail else {
        return 0;
    };
    let Some(rest) = raw.strip_prefix("[retry ") else {
        return 0;
    };
    let Some((num_str, _)) = rest.split_once('/') else {
        return 0;
    };
    num_str.parse::<u8>().unwrap_or(0)
}

async fn handle_transient_or_terminal_checkin_error(
    pool: &sqlx::PgPool,
    row: &checkins::CheckinDmRow,
    err: &serenity::Error,
) {
    let detail = truncate_chars(&err.to_string(), 300);
    match classify_checkin_discord_error(err) {
        CheckinErrorDisposition::DmClosed => {
            let _ = checkins::mark_checkin_terminal(pool, row.id, "dm_closed", Some(&detail)).await;
        }
        CheckinErrorDisposition::RetryTransient => {
            let next_attempt = parse_checkin_retry_count(row.error_detail.as_deref()) + 1;
            if next_attempt <= MAX_TRANSIENT_RETRIES {
                let retry_at = (Utc::now()
                    + chrono::Duration::minutes(TRANSIENT_RETRY_DELAY_MINUTES))
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string();
                let tagged = truncate_chars(
                    &format!("[retry {next_attempt}/{MAX_TRANSIENT_RETRIES}] {detail}"),
                    380,
                );
                let _ = checkins::release_checkin_for_retry(pool, row.id, &retry_at, Some(&tagged))
                    .await;
            } else {
                let tagged = truncate_chars(&format!("[retries exhausted] {detail}"), 380);
                let _ =
                    checkins::mark_checkin_terminal(pool, row.id, "failed", Some(&tagged)).await;
            }
        }
        CheckinErrorDisposition::PermanentFailure => {
            let _ = checkins::mark_checkin_terminal(pool, row.id, "failed", Some(&detail)).await;
        }
    }
}

#[derive(Debug)]
pub struct FallingOffSweepResult {
    pub flagged_count: usize,
    pub departed_cleaned: usize,
    pub posted_channel_id: Option<u64>,
}

/// Build a `welcome_checkin` shadow event for a due onboarding check-in DM during Rehearsal Mode
/// (pure, zero Discord DMs or DB timestamp mutations).
pub fn build_welcome_checkin_dm_shadow_event(
    guild_id: u64,
    user_id: u64,
    display_name: &str,
    step_index: i32,
    guild_name: &str,
    body_preview: &str,
) -> ShadowEventPayload {
    let excerpt = truncate_chars(body_preview.trim(), 160);
    ShadowEventPayload::new(
        guild_id,
        EVENT_WELCOME_CHECKIN,
        SEVERITY_ACTION,
        format!("Would send Welcome Wagon check-in DM #{step_index} to {display_name}"),
    )
    .actor(user_id, display_name)
    .planned_actions(vec![
        format!("Send interactive Check-In #{step_index} DM from {guild_name}"),
        format!("Update check-in #{step_index} delivery timestamp to sent"),
        format!("Message preview: {excerpt}"),
    ])
    .blocked_reason(
        "Rehearsal Mode active: zero check-in DMs sent and delivery timestamps left untouched.",
    )
}

/// Build a `welcome_checkin` shadow event for a falling-off quiet-newcomer sweep during Rehearsal
/// Mode (pure, zero DB flag updates or Discord channel posts).
pub fn build_falling_off_shadow_event(
    guild_id: u64,
    falling_off_days: i32,
    target_channel_id: Option<u64>,
    target_channel_name: &str,
    candidates: &[(u64, String)],
) -> ShadowEventPayload {
    let total = candidates.len();
    if total == 0 {
        return ShadowEventPayload::new(
            guild_id,
            EVENT_WELCOME_CHECKIN,
            SEVERITY_INFO,
            format!(
                "Falling-off newcomer check found 0 quiet newcomers after {falling_off_days} day(s)."
            ),
        )
        .channel(target_channel_id)
        .planned_actions(vec![
            "No quiet-newcomer check-in alert card needed today.".to_string(),
        ])
        .blocked_reason(
            "Rehearsal Mode active: zero falling-off flags updated and zero staff reports posted.",
        );
    }

    let mut actions = vec![
        format!(
            "Post Quiet Newcomers Check-In card for {total} member(s) in #{target_channel_name}"
        ),
        format!("Mark {total} newcomer(s) as falling_off_flagged in the Welcome Queue"),
    ];
    for (_, name) in candidates.iter().take(5) {
        actions.push(format!(
            "Flag {name} (0 messages and 0 XP after {falling_off_days}d)"
        ));
    }
    if total > 5 {
        actions.push(format!("...and {} more quiet newcomer(s)", total - 5));
    }

    ShadowEventPayload::new(
        guild_id,
        EVENT_WELCOME_CHECKIN,
        SEVERITY_ACTION,
        format!(
            "Falling-off newcomer check found {total} quiet newcomer(s) with 0 messages/XP after {falling_off_days} day(s)."
        ),
    )
    .channel(target_channel_id)
    .planned_actions(actions)
    .blocked_reason(
        "Rehearsal Mode active: zero falling-off flags updated and zero staff reports posted.",
    )
}

/// Build the Components V2 check-in DM card with interactive response buttons.
pub fn build_checkin_dm_card<'a>(
    guild_id: u64,
    guild_name: &str,
    checkin_id: i64,
    step_index: i32,
    body: &str,
    responded_note: Option<&str>,
) -> Vec<CreateComponent<'a>> {
    let mut children = vec![
        text(format!("## 👋 Check-In #{step_index} from {guild_name}")),
        text(safe_v2_text(body, 1_500)),
    ];

    children.push(divider());
    if let Some(note) = responded_note {
        children.push(text(safe_v2_text(note, 500)));
    } else {
        children.push(button_row(vec![
            CreateButton::new(format!("checkin:ok:{guild_id}:{checkin_id}"))
                .label("I'm doing great!")
                .emoji(unicode_emoji("✅"))
                .style(ButtonStyle::Success),
            CreateButton::new(format!("checkin:help:{guild_id}:{checkin_id}"))
                .label("I'd love some help")
                .emoji(unicode_emoji("💬"))
                .style(ButtonStyle::Primary),
            CreateButton::new(format!("checkin:pause:{guild_id}:{checkin_id}"))
                .label("Pause check-ins")
                .emoji(unicode_emoji("🔕"))
                .style(ButtonStyle::Secondary),
        ]));
    }
    children.push(text(
        "-# You can pause onboarding check-ins anytime here or via `/privacy opt-out`.",
    ));

    vec![container(Color::from_rgb(15, 118, 129), children)]
}

/// Post a Welcome Queue escalation alert card to `#mod-log` / `#flag-alerts` (or Welcome Wagon report channel).
pub async fn post_welcome_escalation_card(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    target_user_id: u64,
    actor_label: &str,
    reason: &str,
) {
    let gcfg = state.guild_config(guild_id.get()).await;
    if gcfg.rehearsal_mode {
        let target_ch = gcfg
            .mod_log_channel_id
            .or(gcfg.flag_alert_channel_id)
            .or(gcfg.welcome_wagon_report_channel_id);
        let payload = ShadowEventPayload::new(
            guild_id.get(),
            EVENT_WELCOME_CHECKIN,
            SEVERITY_ACTION,
            format!(
                "Would post Welcome Queue escalation card for user {target_user_id} (escalated by {actor_label})"
            ),
        )
        .actor(target_user_id, format!("user-{target_user_id}"))
        .channel(target_ch)
        .planned_actions(vec![
            "Post Welcome Queue escalation card to staff alert channel".to_string(),
            format!("Reason: {}", truncate_chars(reason, 200)),
        ])
        .blocked_reason("Rehearsal Mode active: zero Discord alert cards posted.");
        crate::bot::rehearsal::record_shadow_event(state, &payload).await;
        return;
    }
    let card = ModLogCard::new("🚨 Welcome Queue Escalation", Color::ORANGE)
        .field("Member", format!("<@{target_user_id}>"))
        .field("Escalated By", actor_label.to_string())
        .field("Reason", truncate_chars(reason, 500));

    // Prefer mod-log / flag-alert via standard helper; also fall back to welcome report channel if neither is set.
    if gcfg.mod_log_channel_id.is_some() {
        send_mod_log_v2(http, state, guild_id, card).await;
        return;
    }

    let fallback_ch = gcfg
        .flag_alert_channel_id
        .or(gcfg.welcome_wagon_report_channel_id)
        .and_then(std::num::NonZeroU64::new)
        .map(|nz| ChannelId::new(nz.get()))
        .filter(|ch| crate::bot::channel_belongs_to_guild(cache, guild_id.get(), ch.get()));

    if let Some(ch) = fallback_ch {
        let components = vec![container(
            Color::ORANGE,
            vec![
                text("### 🚨 Welcome Queue Escalation"),
                text(safe_v2_text(
                    &format!(
                        "**Member:** <@{target_user_id}>\n**Escalated By:** {actor_label}\n**Reason:** {}",
                        truncate_chars(reason, 500)
                    ),
                    1_200,
                )),
            ],
        )];
        let _ = ch
            .widen()
            .send_message(
                http,
                v2_channel_message(components, CreateAllowedMentions::new()),
            )
            .await;
    }
}

/// Run one check-in DM delivery tick for `gid`. When `gcfg.rehearsal_mode` is true, inspects
/// pending due check-ins read-only and records `welcome_checkin` shadow events without claiming
/// rows, updating delivery timestamps, or sending DMs.
pub async fn run_checkin_dm_tick_for_guild(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    gid: u64,
) {
    let gcfg = state.guild_config(gid).await;
    let Ok(settings) = checkins::get_settings(&state.pool, gid).await else {
        return;
    };

    if gcfg.rehearsal_mode {
        if !settings.checkin_dms_enabled {
            return;
        }
        let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let all_rows = match checkins::list_checkins_for_guild(&state.pool, gid, 200).await {
            Ok(rows) => rows,
            Err(err) => {
                warn!(
                    guild_id = gid,
                    error = %err,
                    "Failed reading pending check-in DMs in Rehearsal Mode"
                );
                return;
            }
        };
        let guild_id = GuildId::new(gid);
        let guild_name = cache
            .guild(guild_id)
            .map(|g| g.name.to_string())
            .unwrap_or_else(|| "the server".to_string());

        let mut evaluated = 0usize;
        for row in all_rows
            .into_iter()
            .filter(|r| r.status == "pending" && r.scheduled_for <= now_iso)
            .take(25)
        {
            if state.shutdown.is_cancelled() {
                break;
            }
            let Some(uid) = from_db_id(row.user_id).map(|nz| nz.get()) else {
                continue;
            };
            if state.is_privacy_restricted(gid, uid, "checkin_dms").await {
                continue;
            }
            if let Ok(Some(qitem)) = welcome_queue::get_welcome_item(&state.pool, gid, uid).await
                && matches!(qitem.status.as_str(), "graduated" | "departed")
            {
                continue;
            }
            let cached_member_info: Option<(String, bool, bool)> =
                cache.guild(guild_id).and_then(|g| {
                    g.members.get(&UserId::new(uid)).map(|m| {
                        let is_unapproved = gcfg.approval_enabled
                            && gcfg
                                .approval_unapproved_role_id
                                .is_some_and(|rid| m.roles.contains(&RoleId::new(rid)));
                        let lacks_nit = gcfg.welcome_wagon_enabled
                            && gcfg
                                .welcome_new_in_town_role_id
                                .is_some_and(|rid| !m.roles.contains(&RoleId::new(rid)));
                        (m.display_name().to_string(), is_unapproved, lacks_nit)
                    })
                });
            let display_name = match cached_member_info {
                Some((_, true, _)) | Some((_, _, true)) => continue,
                Some((name, false, false)) => name,
                None => format!("Member {uid}"),
            };

            let body = settings.render_template(row.step_index, &guild_name);
            let payload = build_welcome_checkin_dm_shadow_event(
                gid,
                uid,
                &display_name,
                row.step_index,
                &guild_name,
                &body,
            );
            crate::bot::rehearsal::record_shadow_event_with_debounce(
                state,
                &payload,
                Duration::from_secs(1_800),
            )
            .await;
            evaluated += 1;
        }
        if evaluated > 0 {
            info!(
                guild_id = gid,
                evaluated,
                "Rehearsal Mode evaluated due check-in DMs (zero DMs sent, zero timestamp mutations)"
            );
        }
        return;
    }

    let stale_before = (Utc::now() - chrono::Duration::minutes(STALE_CLAIM_MINUTES))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    match checkins::reap_stale_claimed_checkins(&state.pool, gid, &stale_before).await {
        Ok(reaped) if reaped > 0 => {
            warn!(
                guild_id = gid,
                reaped, "Reaped stale claimed onboarding check-in DM rows"
            );
        }
        Err(err) => {
            warn!(
                guild_id = gid,
                error = %err,
                "Failed reaping stale claimed check-in DM rows"
            );
        }
        _ => {}
    }

    if !settings.checkin_dms_enabled {
        return;
    }
    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let due = match checkins::claim_due_checkins(&state.pool, gid, &now_iso, 25).await {
        Ok(rows) => rows,
        Err(err) => {
            warn!(guild_id = gid, error = %err, "Failed claiming due check-in DMs");
            return;
        }
    };
    if due.is_empty() {
        return;
    }

    let guild_id = GuildId::new(gid);
    let guild_name = cache
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());

    for row in due {
        if state.shutdown.is_cancelled() {
            break;
        }
        let Some(uid) = from_db_id(row.user_id).map(|nz| nz.get()) else {
            let _ = checkins::mark_checkin_terminal(
                &state.pool,
                row.id,
                "cancelled",
                Some("Invalid user ID"),
            )
            .await;
            continue;
        };

        if state.is_privacy_restricted(gid, uid, "checkin_dms").await {
            let _ = checkins::mark_checkin_terminal(&state.pool, row.id, "opted_out", None).await;
            let _ = checkins::cancel_pending_checkins_for_user(&state.pool, gid, uid, "opted_out")
                .await;
            continue;
        }

        // Skip & cancel if member already graduated or departed.
        if let Ok(Some(qitem)) = welcome_queue::get_welcome_item(&state.pool, gid, uid).await
            && matches!(qitem.status.as_str(), "graduated" | "departed")
        {
            let _ = checkins::mark_checkin_terminal(
                &state.pool,
                row.id,
                "cancelled",
                Some("Member already graduated or departed"),
            )
            .await;
            continue;
        }

        // Verify live guild membership (and skip if they already lost New In Town after graduating).
        let member = match guild_id.member(http, UserId::new(uid)).await {
            Ok(m) => m,
            Err(serenity::Error::Http(http_err))
                if http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
            {
                let _ = welcome_queue::mark_welcome_departed(&state.pool, gid, uid).await;
                let _ = checkins::mark_checkin_terminal(
                    &state.pool,
                    row.id,
                    "cancelled",
                    Some("Member left server"),
                )
                .await;
                let _ =
                    checkins::cancel_pending_checkins_for_user(&state.pool, gid, uid, "cancelled")
                        .await;
                continue;
            }
            Err(err) => {
                handle_transient_or_terminal_checkin_error(&state.pool, &row, &err).await;
                continue;
            }
        };

        if gcfg.approval_enabled
            && gcfg
                .approval_unapproved_role_id
                .is_some_and(|rid| member.roles.contains(&RoleId::new(rid)))
        {
            let _ = checkins::mark_checkin_terminal(
                &state.pool,
                row.id,
                "cancelled",
                Some("Member currently unapproved"),
            )
            .await;
            continue;
        }

        if gcfg.welcome_wagon_enabled
            && let Some(nit_rid) = gcfg.welcome_new_in_town_role_id
            && !member.roles.contains(&RoleId::new(nit_rid))
        {
            let _ = checkins::mark_checkin_terminal(
                &state.pool,
                row.id,
                "cancelled",
                Some("Member no longer holds New In Town role"),
            )
            .await;
            let _ = checkins::cancel_pending_checkins_for_user(&state.pool, gid, uid, "cancelled")
                .await;
            continue;
        }

        let body = settings.render_template(row.step_index, &guild_name);
        let card = build_checkin_dm_card(gid, &guild_name, row.id, row.step_index, &body, None);

        let send_res = match UserId::new(uid).create_dm_channel(http).await {
            Ok(dm) => {
                dm.id
                    .widen()
                    .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
                    .await
            }
            Err(err) => Err(err),
        };

        match send_res {
            Ok(_) => {
                let _ = checkins::mark_checkin_sent(&state.pool, row.id).await;
            }
            Err(err) => {
                handle_transient_or_terminal_checkin_error(&state.pool, &row, &err).await;
            }
        }
    }

    if !state.shutdown.is_cancelled() {
        let _ = db::jobs::record_run(&state.pool, gid, JOB_CHECKIN_DMS).await;
    }
}

/// Background worker delivering scheduled onboarding check-in DMs every 5 minutes.
pub fn spawn_checkin_dm_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(75)) => {}
        }

        let mut interval = tokio::time::interval(Duration::from_secs(300));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        interval.tick().await;

        loop {
            if let Some(handle) = state.discord_handle().await {
                for gid in state.active_guild_ids().await {
                    if state.shutdown.is_cancelled() {
                        break;
                    }
                    run_checkin_dm_tick_for_guild(&handle.http, &handle.cache, &state, gid).await;
                }
            }

            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping onboarding check-in DM task");
                    break;
                }
                _ = interval.tick() => {}
            }
        }
    });
}

/// Daily background worker flagging approved newcomers with 0 messages and 0 XP after `falling_off_days`.
pub fn spawn_falling_off_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(90)) => {}
        }

        let mut interval = tokio::time::interval(Duration::from_secs(1800));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        interval.tick().await;

        loop {
            if let Some(handle) = state.discord_handle().await {
                for gid in state.active_guild_ids().await {
                    if state.shutdown.is_cancelled() {
                        break;
                    }
                    let Ok(settings) = checkins::get_settings(&state.pool, gid).await else {
                        continue;
                    };
                    if !settings.falling_off_enabled {
                        continue;
                    }
                    if db::jobs::is_due(
                        &state.pool,
                        gid,
                        JOB_FALLING_OFF,
                        chrono::Duration::hours(24),
                    )
                    .await
                    .unwrap_or(false)
                    {
                        match run_falling_off_sweep_once(&handle.http, &handle.cache, &state, gid)
                            .await
                        {
                            Ok(res) => {
                                info!(
                                    guild_id = gid,
                                    flagged = res.flagged_count,
                                    departed = res.departed_cleaned,
                                    "Completed daily falling-off newcomer sweep"
                                );
                                let _ =
                                    db::jobs::record_run(&state.pool, gid, JOB_FALLING_OFF).await;
                            }
                            Err(err) => {
                                warn!(guild_id = gid, error = %err, "Daily falling-off sweep failed");
                            }
                        }
                    }
                }
            }

            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping daily falling-off detection task");
                    break;
                }
                _ = interval.tick() => {}
            }
        }
    });
}

/// Run one falling-off detection sweep for `guild_id` (used by both the daily worker and manual dashboard trigger).
pub async fn run_falling_off_sweep_once(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: u64,
) -> Result<FallingOffSweepResult, String> {
    let settings = checkins::get_settings(&state.pool, guild_id)
        .await
        .map_err(|e| e.to_string())?;
    let gcfg = state.guild_config(guild_id).await;
    let cutoff = (Utc::now() - chrono::Duration::days(i64::from(settings.falling_off_days.max(1))))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    if gcfg.rehearsal_mode {
        let candidates = welcome_queue::list_falling_off_candidates_for_scope(
            &state.pool,
            guild_id,
            &gcfg.privacy_scope_key,
            &cutoff,
        )
        .await
        .map_err(|e| e.to_string())?;
        let gid = GuildId::new(guild_id);
        let mut quiet_candidates: Vec<(u64, String)> = Vec::new();
        for cand in candidates {
            if state.shutdown.is_cancelled() {
                return Err("Shutdown requested during falling-off sweep".into());
            }
            let Some(uid) = from_db_id(cand.user_id).map(|nz| nz.get()) else {
                continue;
            };
            if state
                .is_privacy_restricted(guild_id, uid, "xp_tracking")
                .await
            {
                continue;
            }
            let cached = cache.guild(gid).and_then(|g| {
                g.members
                    .get(&UserId::new(uid))
                    .map(|m| (m.display_name().to_string(), m.roles.to_vec()))
            });
            let Some((display_name, roles)) = cached else {
                continue;
            };
            if gcfg.approval_enabled
                && gcfg
                    .approval_unapproved_role_id
                    .is_some_and(|rid| roles.contains(&RoleId::new(rid)))
            {
                continue;
            }
            if gcfg.welcome_wagon_enabled
                && let Some(nit_rid) = gcfg.welcome_new_in_town_role_id
                && !roles.contains(&RoleId::new(nit_rid))
            {
                continue;
            }
            quiet_candidates.push((uid, display_name));
        }

        let target_cid = settings
            .falling_off_channel_id
            .and_then(from_db_id)
            .map(|nz| nz.get())
            .or(gcfg.welcome_wagon_report_channel_id)
            .filter(|&cid| crate::bot::channel_belongs_to_guild(cache, guild_id, cid));
        let target_name = target_cid
            .and_then(|cid| {
                cache.guild(gid).and_then(|g| {
                    g.viewable_channels
                        .get(&ChannelId::new(cid))
                        .map(|ch| ch.base.name.to_string())
                })
            })
            .unwrap_or_else(|| "welcome-wagon".to_string());

        let payload = build_falling_off_shadow_event(
            guild_id,
            settings.falling_off_days,
            target_cid,
            &target_name,
            &quiet_candidates,
        );
        crate::bot::rehearsal::record_shadow_event(state, &payload).await;
        info!(
            guild_id,
            candidates = quiet_candidates.len(),
            "Rehearsal Mode falling-off sweep recorded (zero flags updated, zero Discord posts)"
        );
        return Ok(FallingOffSweepResult {
            flagged_count: 0,
            departed_cleaned: 0,
            posted_channel_id: None,
        });
    }

    // Clear stale falling-off badges for newcomers who have resumed chatting or earning XP (`COMM-10`).
    let _ = welcome_queue::clear_stale_falling_off_flags(&state.pool, guild_id).await;

    let candidates = welcome_queue::list_falling_off_candidates_for_scope(
        &state.pool,
        guild_id,
        &gcfg.privacy_scope_key,
        &cutoff,
    )
    .await
    .map_err(|e| e.to_string())?;

    let mut active_flagged: Vec<(u64, String, Option<i64>)> = Vec::new();
    let mut departed_cleaned = 0usize;
    let gid = GuildId::new(guild_id);

    for cand in candidates {
        if state.shutdown.is_cancelled() {
            return Err("Shutdown requested during falling-off sweep".into());
        }
        let Some(uid) = from_db_id(cand.user_id).map(|nz| nz.get()) else {
            continue;
        };
        if state
            .is_privacy_restricted(guild_id, uid, "xp_tracking")
            .await
        {
            continue;
        }
        let member_state: Option<Option<Vec<RoleId>>> = match cache
            .guild(gid)
            .and_then(|g| g.members.get(&UserId::new(uid)).map(|m| m.roles.to_vec()))
        {
            Some(roles) => Some(Some(roles)),
            None => match gid.member(http, UserId::new(uid)).await {
                Ok(member) => Some(Some(member.roles.to_vec())),
                Err(serenity::Error::Http(http_err))
                    if http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
                {
                    None
                }
                Err(err) => {
                    warn!(
                        guild_id,
                        user_id = uid,
                        error = %err,
                        "Transient Discord error verifying falling-off newcomer; failing open"
                    );
                    Some(None) // Fail open on transient API blip rather than falsely marking departed
                }
            },
        };

        let Some(maybe_roles) = member_state else {
            let _ = welcome_queue::mark_welcome_departed(&state.pool, guild_id, uid).await;
            let _ =
                checkins::cancel_pending_checkins_for_user(&state.pool, guild_id, uid, "cancelled")
                    .await;
            departed_cleaned += 1;
            continue;
        };

        if let Some(roles) = maybe_roles.as_deref() {
            if gcfg.approval_enabled
                && gcfg
                    .approval_unapproved_role_id
                    .is_some_and(|rid| roles.contains(&RoleId::new(rid)))
            {
                continue;
            }
            if gcfg.welcome_wagon_enabled
                && let Some(nit_rid) = gcfg.welcome_new_in_town_role_id
                && !roles.contains(&RoleId::new(nit_rid))
            {
                if let Err(err) =
                    welcome_queue::mark_welcome_graduated(&state.pool, guild_id, uid).await
                {
                    warn!(
                        guild_id,
                        user_id = uid,
                        error = %err,
                        "Failed marking newcomer without New In Town role as graduated during falling-off sweep"
                    );
                }
                let _ = checkins::cancel_pending_checkins_for_user(
                    &state.pool,
                    guild_id,
                    uid,
                    "cancelled",
                )
                .await;
                continue;
            }
        }

        active_flagged.push((uid, cand.approved_at, cand.claimed_by));
    }

    let flagged_ids: Vec<u64> = active_flagged.iter().map(|(uid, _, _)| *uid).collect();
    let mut flagged_count = 0usize;
    let mut posted_channel_id = None;
    if !active_flagged.is_empty() {
        let target_ch = settings
            .falling_off_channel_id
            .and_then(from_db_id)
            .map(|nz| nz.get())
            .or(gcfg.welcome_wagon_report_channel_id)
            .and_then(std::num::NonZeroU64::new)
            .map(|nz| ChannelId::new(nz.get()))
            .filter(|ch| crate::bot::channel_belongs_to_guild(cache, guild_id, ch.get()));

        if let Some(ch) = target_ch {
            if state.shutdown.is_cancelled() {
                return Err("Shutdown requested during falling-off sweep".into());
            }
            let lines: Vec<String> = active_flagged
                .iter()
                .take(25)
                .map(|(uid, approved_at, claimed_by)| {
                    let approved_rel = format_discord_timestamp(approved_at);
                    let claim_note = claimed_by
                        .and_then(from_db_id)
                        .map(|c| format!(" · claimed by <@{}>", c.get()))
                        .unwrap_or_else(|| " · unclaimed".to_string());
                    format!("• <@{uid}> · approved {approved_rel}{claim_note}")
                })
                .collect();
            let extra = if active_flagged.len() > 25 {
                format!(
                    "\n-# ...and {} more in the Welcome Queue.",
                    active_flagged.len() - 25
                )
            } else {
                String::new()
            };
            let card = vec![container(
                Color::GOLD,
                vec![
                    text(format!(
                        "## 🧭 Quiet Newcomers Check-In ({} flagged)",
                        active_flagged.len()
                    )),
                    text(format!(
                        "These approved newcomers have **0 messages and 0 XP** after **{} day(s)**. A warm, low-pressure hello in chat or DM can help them feel at home:",
                        settings.falling_off_days
                    )),
                    divider(),
                    text(safe_v2_text(&format!("{}{extra}", lines.join("\n")), 2_800)),
                    divider(),
                    text(
                        "-# Claim & track outreach in **Dashboard → Welcome Wagon → Welcome Queue**.",
                    ),
                ],
            )];
            match ch
                .widen()
                .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
                .await
            {
                Ok(_) => {
                    posted_channel_id = Some(ch.get());
                    welcome_queue::mark_falling_off_flagged(&state.pool, guild_id, &flagged_ids)
                        .await
                        .map_err(|e| e.to_string())?;
                    flagged_count = active_flagged.len();
                }
                Err(err) => {
                    warn!(
                        guild_id,
                        channel_id = ch.get(),
                        candidates = active_flagged.len(),
                        error = %err,
                        "Failed to post falling-off alert card; leaving candidates unflagged for retry"
                    );
                    return Err(format!("Failed to post falling-off alert card: {err}"));
                }
            }
        } else {
            warn!(
                guild_id,
                candidates = active_flagged.len(),
                "No valid falling-off or Welcome Wagon report channel configured; leaving candidates unflagged until a channel is set"
            );
        }
    }

    Ok(FallingOffSweepResult {
        flagged_count,
        departed_cleaned,
        posted_channel_id,
    })
}

fn existing_response_note(response: Option<&str>) -> &'static str {
    match response {
        Some("doing_great") => {
            "✅ **Response already recorded!** Enjoy exploring at your own pace — we're glad you're here."
        }
        Some("need_help") => {
            "💬 **We've already let the Welcome Wagon hosts know you'd like a hand!** You can also run `/ask-a-mod open` in the server anytime to talk privately with moderators."
        }
        Some("paused") => {
            "🔕 **Check-in DMs are already paused.** You can re-enable them anytime via `/privacy opt-in`."
        }
        _ => "✅ **Your check-in response has already been recorded.**",
    }
}

/// Global persistent dispatcher for `checkin:*` DM buttons (`ok`, `help`, `pause`).
pub async fn handle_checkin_interaction(
    ctx: &serenity::Context,
    interaction: &Interaction,
    state: &AppState,
) -> bool {
    let Interaction::Component(comp) = interaction else {
        return false;
    };
    let cid = comp.data.custom_id.as_str();
    if !cid.starts_with(CHECKIN_CUSTOM_ID_PREFIX) {
        return false;
    }

    let parts: Vec<&str> = cid.split(':').collect();
    if parts.len() < 4 {
        return true;
    }
    let action = parts[1];
    let (Ok(gid), Ok(checkin_id)) = (parts[2].parse::<u64>(), parts[3].parse::<i64>()) else {
        return true;
    };
    if gid == 0 || !state.is_guild_allowed(gid) {
        return true;
    }

    // Defer immediately BEFORE any DB/REST work so Discord never times out after 3 seconds.
    if comp.defer(&ctx.http).await.is_err() {
        return true;
    }

    let uid = comp.user.id.get();
    let Ok(Some(row)) = checkins::get_checkin_by_id(&state.pool, gid, checkin_id).await else {
        return true;
    };
    if row.user_id != uid as i64 {
        return true;
    }

    let guild_id = GuildId::new(gid);
    let guild_name = ctx
        .cache
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());
    let settings = checkins::get_settings(&state.pool, gid)
        .await
        .unwrap_or_else(|_| checkins::CheckinSettings::default_for(gid));
    let original_body = settings.render_template(row.step_index, &guild_name);

    let response_note = match action {
        "ok" | "help" => {
            // Verify live active guild membership before mutating Welcome Queue or alerting staff.
            match guild_id.member(&ctx.http, comp.user.id).await {
                Ok(_) => {}
                Err(serenity::Error::Http(http_err))
                    if http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
                {
                    let _ = welcome_queue::mark_welcome_departed(&state.pool, gid, uid).await;
                    let _ = checkins::cancel_pending_checkins_for_user(
                        &state.pool,
                        gid,
                        uid,
                        "cancelled",
                    )
                    .await;
                    let updated = build_checkin_dm_card(
                        gid,
                        &guild_name,
                        checkin_id,
                        row.step_index,
                        &original_body,
                        Some(
                            "ℹ️ It looks like you're no longer a member of this server, so no check-in update was needed.",
                        ),
                    );
                    let _ = comp
                        .edit_response(
                            &ctx.http,
                            EditInteractionResponse::new()
                                .flags(MessageFlags::IS_COMPONENTS_V2)
                                .components(updated)
                                .allowed_mentions(CreateAllowedMentions::new()),
                        )
                        .await;
                    return true;
                }
                Err(err) => {
                    warn!(
                        guild_id = gid,
                        user_id = uid,
                        error = %err,
                        "Transient error verifying guild membership during check-in interaction"
                    );
                    let _ = send_text_followup(
                        &ctx.http,
                        &comp.token,
                        "Couldn't verify your server membership right now. Please tap that button again in a moment.",
                        CreateAllowedMentions::new(),
                        true,
                    )
                    .await;
                    return true;
                }
            }

            let resp_key = if action == "ok" {
                "doing_great"
            } else {
                "need_help"
            };
            match checkins::record_checkin_response(&state.pool, gid, checkin_id, uid, resp_key)
                .await
            {
                Ok(Some(_)) => {
                    if action == "ok" {
                        let _ =
                            welcome_queue::mark_welcome_engaged(&state.pool, gid, uid, None).await;
                        "✅ **So glad to hear it!** Enjoy exploring at your own pace — we're glad you're here."
                    } else {
                        match welcome_queue::escalate_welcome_item(
                            &state.pool,
                            gid,
                            uid,
                            None,
                            &format!("Member requested help via Check-In DM #{}", row.step_index),
                        )
                        .await
                        {
                            Ok(_) => {
                                let gcfg = state.guild_config(gid).await;
                                // Notify Welcome Wagon report channel (or mod-log fallback) gently.
                                let notify_ch = gcfg
                                    .welcome_wagon_report_channel_id
                                    .or(gcfg.flag_alert_channel_id)
                                    .or(gcfg.mod_log_channel_id)
                                    .and_then(std::num::NonZeroU64::new)
                                    .map(|nz| ChannelId::new(nz.get()))
                                    .filter(|ch| {
                                        crate::bot::channel_belongs_to_guild(
                                            &ctx.cache,
                                            gid,
                                            ch.get(),
                                        )
                                    });
                                if let Some(ch) = notify_ch {
                                    let alert = vec![container(
                                        Color::from_rgb(37, 88, 133),
                                        vec![
                                            text("### 💬 Newcomer Asked for a Hand"),
                                            text(format!(
                                                "<@{uid}> clicked **\"I'd love some help\"** on Check-In DM #{}. Claim them in the **Welcome Queue** and say hello!",
                                                row.step_index
                                            )),
                                        ],
                                    )];
                                    let _ = ch
                                        .widen()
                                        .send_message(
                                            &ctx.http,
                                            v2_channel_message(alert, CreateAllowedMentions::new()),
                                        )
                                        .await;
                                }
                                "💬 **Got it!** We've let the Welcome Wagon hosts know you'd appreciate a hand. You can also run `/ask-a-mod open` in the server anytime to talk privately with moderators."
                            }
                            Err(OnboardingError::Conflict(_)) => {
                                "💬 **Thanks for checking in!** You've already finished onboarding, so if you need anything at all you can run `/ask-a-mod open` in the server anytime to chat with moderators."
                            }
                            Err(err) => {
                                warn!(
                                    guild_id = gid,
                                    user_id = uid,
                                    error = %err,
                                    "Failed escalating welcome queue item from check-in DM"
                                );
                                "💬 **Thanks for reaching out!** You can also run `/ask-a-mod open` in the server anytime to talk privately with moderators."
                            }
                        }
                    }
                }
                Ok(None) => existing_response_note(row.member_response.as_deref()),
                Err(err) => {
                    warn!(
                        guild_id = gid,
                        checkin_id,
                        user_id = uid,
                        error = %err,
                        "Failed recording check-in response"
                    );
                    let _ = send_text_followup(
                        &ctx.http,
                        &comp.token,
                        &err.user_message(),
                        CreateAllowedMentions::new(),
                        true,
                    )
                    .await;
                    return true;
                }
            }
        }
        "pause" => {
            if row.member_response.is_some() {
                existing_response_note(row.member_response.as_deref())
            } else {
                // Persist the GDPR `checkin_dms` opt-out restriction FIRST and surface any DB
                // error honestly instead of confirming opt-out when the write failed (`HYG-08`).
                let gcfg = state.guild_config(gid).await;
                if let Err(err) = db::privacy::restrictions::add_restriction(
                    &state.pool,
                    &gcfg.privacy_scope_key,
                    uid,
                    "checkin_dms",
                    Some("Paused via check-in DM button"),
                )
                .await
                {
                    warn!(
                        guild_id = gid,
                        checkin_id,
                        user_id = uid,
                        error = %err,
                        "Failed to persist checkin_dms GDPR restriction on pause button"
                    );
                    let _ = send_text_followup(
                        &ctx.http,
                        &comp.token,
                        "⚠️ Couldn't save your check-in DM opt-out right now. Please try again in a moment or run `/privacy opt-out`.",
                        CreateAllowedMentions::new(),
                        true,
                    )
                    .await;
                    return true;
                }
                if let Err(err) =
                    checkins::cancel_pending_checkins_for_user(&state.pool, gid, uid, "opted_out")
                        .await
                {
                    warn!(
                        guild_id = gid,
                        checkin_id,
                        user_id = uid,
                        error = %err,
                        "Failed cancelling pending check-ins after persisting checkin_dms opt-out"
                    );
                }
                match checkins::record_checkin_response(&state.pool, gid, checkin_id, uid, "paused")
                    .await
                {
                    Ok(Some(_)) => {
                        "🔕 **Check-in DMs paused.** You won't receive any more automated check-in messages from us. You can re-enable them anytime via `/privacy opt-in`."
                    }
                    Ok(None) => existing_response_note(row.member_response.as_deref()),
                    Err(err) => {
                        warn!(
                            guild_id = gid,
                            checkin_id,
                            user_id = uid,
                            error = %err,
                            "Failed recording pause check-in response after persisting opt-out"
                        );
                        "🔕 **Check-in DMs paused.** You won't receive any more automated check-in messages from us. You can re-enable them anytime via `/privacy opt-in`."
                    }
                }
            }
        }
        _ => return true,
    };

    let updated = build_checkin_dm_card(
        gid,
        &guild_name,
        checkin_id,
        row.step_index,
        &original_body,
        Some(response_note),
    );
    if let Err(err) = comp
        .edit_response(
            &ctx.http,
            EditInteractionResponse::new()
                .flags(MessageFlags::IS_COMPONENTS_V2)
                .components(updated)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await
    {
        warn!(
            custom_id = %comp.data.custom_id,
            error = %err,
            "Failed to edit deferred check-in DM card"
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rehearsal_checkin_and_falling_off_shadow_events_build_accurate_payloads() {
        let dm = build_welcome_checkin_dm_shadow_event(
            10,
            77,
            "Jamie (they/she)",
            2,
            "Northwind Makers",
            "Hi again from Northwind Makers! How are you settling in?",
        );
        assert_eq!(dm.event_type, EVENT_WELCOME_CHECKIN);
        assert_eq!(dm.severity, SEVERITY_ACTION);
        assert_eq!(dm.actor_user_id, Some(77));
        assert!(dm.summary.contains("check-in DM #2"));
        assert!(
            dm.blocked_reason
                .as_deref()
                .is_some_and(|r| r.contains("delivery timestamps left untouched"))
        );

        let empty_fo = build_falling_off_shadow_event(10, 7, Some(300), "welcome-chat", &[]);
        assert_eq!(empty_fo.severity, SEVERITY_INFO);
        assert!(empty_fo.summary.contains("0 quiet newcomers"));

        let fo = build_falling_off_shadow_event(
            10,
            7,
            Some(300),
            "welcome-chat",
            &[(77, "Jamie (they/she)".to_string())],
        );
        assert_eq!(fo.severity, SEVERITY_ACTION);
        assert!(fo.summary.contains("1 quiet newcomer"));
        assert!(
            fo.planned_actions
                .iter()
                .any(|a| a.contains("#welcome-chat"))
        );
    }
}

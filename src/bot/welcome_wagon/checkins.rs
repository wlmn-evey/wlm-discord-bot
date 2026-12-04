use std::time::Duration;

use chrono::Utc;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelId, Color, CreateAllowedMentions, CreateButton, CreateComponent, GuildId,
    Interaction, RoleId, UserId,
};
use tracing::{info, warn};

use crate::bot::moderation::{ModLogCard, send_mod_log_v2};
use crate::bot::ui::{
    button_row, container, divider, safe_v2_text, text, unicode_emoji, update_v2_component,
    v2_channel_message,
};
use crate::db;
use crate::db::onboarding::{checkins, welcome_queue};
use crate::serde_snowflake::{format_discord_timestamp, from_db_id, truncate_chars};
use crate::state::AppState;

pub const JOB_CHECKIN_DMS: &str = "onboarding_checkin_dms";
pub const JOB_FALLING_OFF: &str = "falling_off_detection";
pub const CHECKIN_CUSTOM_ID_PREFIX: &str = "checkin:";

#[derive(Debug)]
pub struct FallingOffSweepResult {
    pub flagged_count: usize,
    pub departed_cleaned: usize,
    pub posted_channel_id: Option<u64>,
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

/// Background worker delivering scheduled onboarding check-in DMs every 5 minutes.
pub fn spawn_checkin_dm_task(state: AppState) {
    tokio::spawn(async move {
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(75)) => {}
        }

        let mut interval = tokio::time::interval(Duration::from_secs(300));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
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
                    if !settings.checkin_dms_enabled {
                        continue;
                    }
                    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
                    let due = match checkins::claim_due_checkins(&state.pool, gid, &now_iso, 25)
                        .await
                    {
                        Ok(rows) => rows,
                        Err(err) => {
                            warn!(guild_id = gid, error = %err, "Failed claiming due check-in DMs");
                            continue;
                        }
                    };
                    if due.is_empty() {
                        continue;
                    }

                    let guild_id = GuildId::new(gid);
                    let gcfg = state.guild_config(gid).await;
                    let guild_name = handle
                        .cache
                        .guild(guild_id)
                        .map(|g| g.name.to_string())
                        .unwrap_or_else(|| "the server".to_string());

                    for row in due {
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
                            let _ = checkins::mark_checkin_terminal(
                                &state.pool,
                                row.id,
                                "opted_out",
                                None,
                            )
                            .await;
                            let _ = checkins::cancel_pending_checkins_for_user(
                                &state.pool,
                                gid,
                                uid,
                                "opted_out",
                            )
                            .await;
                            continue;
                        }

                        // Skip & cancel if member already graduated or departed.
                        if let Ok(Some(qitem)) =
                            welcome_queue::get_welcome_item(&state.pool, gid, uid).await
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
                        let member = match guild_id.member(&handle.http, UserId::new(uid)).await {
                            Ok(m) => m,
                            Err(serenity::Error::Http(http_err))
                                if http_err.status_code()
                                    == Some(serenity::http::StatusCode::NOT_FOUND) =>
                            {
                                let _ = welcome_queue::mark_welcome_departed(&state.pool, gid, uid)
                                    .await;
                                let _ = checkins::mark_checkin_terminal(
                                    &state.pool,
                                    row.id,
                                    "cancelled",
                                    Some("Member left server"),
                                )
                                .await;
                                let _ = checkins::cancel_pending_checkins_for_user(
                                    &state.pool,
                                    gid,
                                    uid,
                                    "cancelled",
                                )
                                .await;
                                continue;
                            }
                            Err(err) => {
                                let _ = checkins::mark_checkin_terminal(
                                    &state.pool,
                                    row.id,
                                    "failed",
                                    Some(&truncate_chars(&err.to_string(), 300)),
                                )
                                .await;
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

                        let body = settings.render_template(row.step_index, &guild_name);
                        let card = build_checkin_dm_card(
                            gid,
                            &guild_name,
                            row.id,
                            row.step_index,
                            &body,
                            None,
                        );

                        let send_res = match UserId::new(uid).create_dm_channel(&handle.http).await
                        {
                            Ok(dm) => {
                                dm.id
                                    .widen()
                                    .send_message(
                                        &handle.http,
                                        v2_channel_message(card, CreateAllowedMentions::new()),
                                    )
                                    .await
                            }
                            Err(err) => Err(err),
                        };

                        match send_res {
                            Ok(_) => {
                                let _ = checkins::mark_checkin_sent(&state.pool, row.id).await;
                            }
                            Err(err) => {
                                let detail = err.to_string();
                                // Discord code 50007 = Cannot send messages to this user (DMs closed).
                                let is_dm_closed = detail.contains("50007")
                                    || detail.contains("Cannot send messages to this user");
                                let status = if is_dm_closed { "dm_closed" } else { "failed" };
                                let _ = checkins::mark_checkin_terminal(
                                    &state.pool,
                                    row.id,
                                    status,
                                    Some(&truncate_chars(&detail, 300)),
                                )
                                .await;
                            }
                        }
                    }

                    let _ = db::jobs::record_run(&state.pool, gid, JOB_CHECKIN_DMS).await;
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
    tokio::spawn(async move {
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(90)) => {}
        }

        let mut interval = tokio::time::interval(Duration::from_secs(1800));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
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

    let candidates = welcome_queue::list_falling_off_candidates(&state.pool, guild_id, &cutoff)
        .await
        .map_err(|e| e.to_string())?;

    let mut active_flagged: Vec<(u64, String, Option<i64>)> = Vec::new();
    let mut departed_cleaned = 0usize;
    let gid = GuildId::new(guild_id);

    for cand in candidates {
        let Some(uid) = from_db_id(cand.user_id).map(|nz| nz.get()) else {
            continue;
        };
        let in_guild = match cache
            .guild(gid)
            .map(|g| g.members.contains_key(&UserId::new(uid)))
        {
            Some(true) => true,
            _ => match gid.member(http, UserId::new(uid)).await {
                Ok(_) => true,
                Err(serenity::Error::Http(http_err))
                    if http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
                {
                    false
                }
                Err(_) => true, // Fail open on transient API blip rather than falsely marking departed
            },
        };

        if !in_guild {
            let _ = welcome_queue::mark_welcome_departed(&state.pool, guild_id, uid).await;
            let _ =
                checkins::cancel_pending_checkins_for_user(&state.pool, guild_id, uid, "cancelled")
                    .await;
            departed_cleaned += 1;
            continue;
        }
        active_flagged.push((uid, cand.approved_at, cand.claimed_by));
    }

    let flagged_ids: Vec<u64> = active_flagged.iter().map(|(uid, _, _)| *uid).collect();
    if !flagged_ids.is_empty() {
        welcome_queue::mark_falling_off_flagged(&state.pool, guild_id, &flagged_ids)
            .await
            .map_err(|e| e.to_string())?;
    }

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
            if ch
                .widen()
                .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
                .await
                .is_ok()
            {
                posted_channel_id = Some(ch.get());
            }
        }
    }

    Ok(FallingOffSweepResult {
        flagged_count: active_flagged.len(),
        departed_cleaned,
        posted_channel_id,
    })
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

    let uid = comp.user.id.get();
    let Ok(Some(row)) = checkins::get_checkin_by_id(&state.pool, gid, checkin_id).await else {
        let _ = comp.defer(&ctx.http).await;
        return true;
    };
    if row.user_id != uid as i64 {
        let _ = comp.defer(&ctx.http).await;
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
        "ok" => {
            let _ =
                checkins::record_checkin_response(&state.pool, gid, checkin_id, uid, "doing_great")
                    .await;
            let _ = welcome_queue::mark_welcome_engaged(&state.pool, gid, uid, None).await;
            "✅ **So glad to hear it!** Enjoy exploring at your own pace — we're glad you're here."
        }
        "help" => {
            let _ =
                checkins::record_checkin_response(&state.pool, gid, checkin_id, uid, "need_help")
                    .await;
            let gcfg = state.guild_config(gid).await;
            let _ = welcome_queue::escalate_welcome_item(
                &state.pool,
                gid,
                uid,
                None,
                &format!("Member requested help via Check-In DM #{}", row.step_index),
            )
            .await;

            // Notify Welcome Wagon report channel (or mod-log fallback) gently.
            let notify_ch = gcfg
                .welcome_wagon_report_channel_id
                .or(gcfg.flag_alert_channel_id)
                .or(gcfg.mod_log_channel_id)
                .and_then(std::num::NonZeroU64::new)
                .map(|nz| ChannelId::new(nz.get()))
                .filter(|ch| crate::bot::channel_belongs_to_guild(&ctx.cache, gid, ch.get()));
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
        "pause" => {
            let _ = checkins::record_checkin_response(&state.pool, gid, checkin_id, uid, "paused")
                .await;
            let _ = checkins::cancel_pending_checkins_for_user(&state.pool, gid, uid, "opted_out")
                .await;
            let gcfg = state.guild_config(gid).await;
            let _ = db::privacy::restrictions::add_restriction(
                &state.pool,
                &gcfg.privacy_scope_key,
                uid,
                "checkin_dms",
                Some("Paused via check-in DM button"),
            )
            .await;
            "🔕 **Check-in DMs paused.** You won't receive any more automated check-in messages from us. You can re-enable them anytime via `/privacy opt-in`."
        }
        _ => {
            let _ = comp.defer(&ctx.http).await;
            return true;
        }
    };

    let updated = build_checkin_dm_card(
        gid,
        &guild_name,
        checkin_id,
        row.step_index,
        &original_body,
        Some(response_note),
    );
    let _ = update_v2_component(&ctx.http, comp, updated, CreateAllowedMentions::new()).await;
    true
}

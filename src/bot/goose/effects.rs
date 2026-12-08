use std::collections::HashMap;

use poise::serenity_prelude as serenity;
use rand::Rng;
use serenity::{
    ButtonStyle, ChannelId, Color, CreateAllowedMentions, CreateButton, CreateComponent,
    CreateThread, CreateWebhook, EditMessage, ExecuteWebhook, GuildId, MessageFlags, ThreadId,
    UserId, WebhookId,
};
use tracing::{info, warn};

use crate::bot::levels::grant_level_rewards_with_handles;
use crate::bot::ui::{
    button_row, container, divider, safe_v2_text, text, unicode_emoji, v2_channel_message,
};
use crate::db;
use crate::db::goose::{
    GooseAmmoType, GooseChaosLevel, GooseGazetteData, GooseRampageRow, GooseRampageWebhook,
    GooseRandomActionType, GooseSettingsRow, GooseSpawnSource, format_cooldown_short,
    format_duration_minutes, parse_utc_iso, render_goose_gazette_markdown_with_expiry,
};
use crate::db::tomato::TomatoStatField;
use crate::serde_snowflake::{from_db_id, truncate_chars};
use crate::state::AppState;

pub const BTN_GOOSE_FEED_PREFIX: &str = "goose_feed:";

const SPAWN_MESSAGES: &[&str] = &[
    "A wild goose has appeared! **{goose}** emerges from the tomato patch, eyes gleaming with mischief!",
    "**HONK!** **{goose}** bursts out of a crate of ripe tomatoes! The rampage begins!",
    "The ground trembles... **{goose}** has awakened! Duck and cover!",
    "Something stirs in the kitchen... **{goose}** waddles forth, ready for chaos!",
];

const SPLAT_MESSAGES: &[&str] = &[
    "**{goose}** waddles up to {target} and SPLATS them with a juicy tomato!",
    "**{goose}** honks aggressively and launches a tomato straight at {target}!",
    "{target} didn't see it coming — **{goose}** nails them with a direct splat!",
    "**{goose}** takes aim... fires... SPLAT! {target} is covered in tomato sauce!",
];

const GIFT_MESSAGES: &[&str] = &[
    "**{goose}** drops a mysterious gift at {target}'s feet: {detail}!",
    "**{goose}** honks approvingly and presents {target} with {detail}!",
    "A wild **{goose}** waddles over and leaves {detail} for {target}!",
    "**{goose}** gently places {detail} in front of {target} and waddles away smugly.",
];

const BLESSING_MESSAGES: &[&str] = &[
    "**{goose}** spreads its wings and bestows a golden blessing upon {target} ({detail})!",
    "{target} has been blessed by **{goose}** — {detail}!",
    "**{goose}** honks benevolently. {target} feels extraordinarily lucky ({detail})!",
    "The great **{goose}** deems {target} worthy of a goose blessing ({detail})!",
];

const HONK_MESSAGES: &[&str] = &[
    "**{goose}** lets out a thunderous **HONK** that echoes through the server!",
    "**HONK HONK HONK!** **{goose}** demands attention!",
    "**{goose}** flaps wildly and honks at nobody in particular. Chaos ensues.",
    "The ground trembles as **{goose}** unleashes the **MEGA HONK**!",
];

const HONKINATOR_LINES: &[&str] = &[
    "🎺 **HONK!!** **{actor}** aimed **The Honkinator** directly at {target} at 140 decibels!",
    "🎺 **BWAH-HONK!** **{actor}** blasted {target} with a goose-certified acoustic shockwave!",
    "🎺 **{actor}** squeezed **The Honkinator** right next to {target}. Everyone in the room jumped!",
    "🎺 **MEGA HONK!** {target} just received an urgent, deafening message from **{actor}**!",
];

pub fn chaos_color(level: GooseChaosLevel) -> Color {
    match level {
        GooseChaosLevel::Normal => Color::from_rgb(139, 92, 246),
        GooseChaosLevel::Energized => Color::from_rgb(245, 158, 11),
        GooseChaosLevel::Rampage => Color::from_rgb(239, 68, 68),
        GooseChaosLevel::Legendary => Color::GOLD,
    }
}

pub fn pick_line<'a>(pool: &'a [&'a str]) -> &'a str {
    let mut rng = rand::rng();
    let idx = rng.random_range(0..pool.len());
    pool[idx]
}

pub fn render_honkinator_line(actor_name: &str, target_id: u64) -> String {
    pick_line(HONKINATOR_LINES)
        .replace("{actor}", actor_name)
        .replace("{target}", &format!("<@{target_id}>"))
}

pub fn render_chaos_progress_line(chaos: GooseChaosLevel, total_feedings: i64) -> String {
    match chaos.next_tier() {
        Some((next, threshold)) => {
            let filled = ((total_feedings.max(0) * 10) / threshold.max(1)).clamp(0, 10) as usize;
            let bar = format!("{}{}", "▰".repeat(filled), "▱".repeat(10 - filled));
            let needed = (threshold - total_feedings).max(1);
            format!(
                "`{bar}` **{total_feedings}/{threshold}** feedings (*{needed} more to {} {}*)",
                next.emoji(),
                next.label()
            )
        }
        None => format!(
            "`▰▰▰▰▰▰▰▰▰▰` **{total_feedings}** feedings · **MAX LEGENDARY CHAOS!** *(Higher gift & blessing odds active!)*"
        ),
    }
}

pub fn make_feed_button<'a>(rampage_id: i64) -> CreateButton<'a> {
    CreateButton::new(format!("{BTN_GOOSE_FEED_PREFIX}{rampage_id}"))
        .label("Feed the Goose!")
        .emoji(unicode_emoji("🍅"))
        .style(ButtonStyle::Success)
}

pub fn render_spawn_alert_card<'a>(
    rampage: &GooseRampageRow,
    source: GooseSpawnSource,
    base_duration_minutes: i64,
    ammo_expiry_hours: i64,
    has_watch_thread: bool,
) -> Vec<CreateComponent<'a>> {
    let chaos = rampage.parsed_chaos_level();
    let line = pick_line(SPAWN_MESSAGES).replace("{goose}", &rampage.goose_name);
    let expires_ts = parse_utc_iso(&rampage.expires_at)
        .map(|dt| format!("<t:{}:R>", dt.timestamp()))
        .unwrap_or_else(|| format!("in {}", format_duration_minutes(base_duration_minutes)));
    let summoner = if rampage.harvester_id > 0 {
        format!("<@{}>", rampage.harvester_id)
    } else if rampage.spawn_source == "admin_force" {
        "Staff".to_string()
    } else {
        "*Private Member*".to_string()
    };
    let footer = if has_watch_thread {
        "-# Chaos actions unfold inside the Goose Watch thread below · Run `/goose status` or `/goose info` anytime."
    } else {
        "-# Chaos actions unfold right here in this channel · Run `/goose status` or `/goose info` anytime."
    };

    vec![container(
        chaos_color(chaos),
        vec![
            text(format!("## 🪿 Wild Goose Alert: {}", rampage.goose_name)),
            divider(),
            text(safe_v2_text(
                &format!(
                    "{line}\n\n\
                     • **Summoned by:** {summoner} *({})*\n\
                     • **Chaos Level:** {} **{}**\n\
                     • **Duration:** {} *(ends {expires_ts})*\n\n\
                     Team up to feed the goose and escalate chaos to **✨ LEGENDARY** for boosted Gift & XP Blessing odds — everyone who feeds joins the **Goose Crew** and earns {}h special ammo when the rampage wraps!",
                    source.friendly_label(),
                    chaos.emoji(),
                    chaos.label(),
                    format_duration_minutes(base_duration_minutes),
                    ammo_expiry_hours.max(1),
                ),
                3_200,
            )),
            divider(),
            button_row(vec![make_feed_button(rampage.id)]),
            text(footer),
        ],
    )]
}

pub fn render_status_card<'a>(
    rampage: &GooseRampageRow,
    feed_cooldown_seconds: i64,
    ammo_expiry_hours: i64,
) -> Vec<CreateComponent<'a>> {
    let chaos = rampage.parsed_chaos_level();
    let expires_ts = parse_utc_iso(&rampage.expires_at)
        .map(|dt| format!("<t:{}:R> (<t:{}:t>)", dt.timestamp(), dt.timestamp()))
        .unwrap_or_else(|| rampage.expires_at.clone());
    let thread_line = rampage
        .watch_thread_id
        .and_then(from_db_id)
        .map(|tid| format!("\n• **Goose Watch Thread:** <#{}>", tid.get()))
        .unwrap_or_default();
    let summoner = if rampage.harvester_id > 0 {
        format!("<@{}>", rampage.harvester_id)
    } else if rampage.spawn_source == "admin_force" {
        "Staff".to_string()
    } else {
        "*Private Member*".to_string()
    };

    vec![container(
        chaos_color(chaos),
        vec![
            text(format!("## 🪿 Active Goose: {}", rampage.goose_name)),
            divider(),
            text(safe_v2_text(
                &format!(
                    "• **Chaos Level:** {} **{}**\n\
                     • **Progress:** {}\n\
                     • **Actions Taken:** **{}**\n\
                     • **Unleashed by:** {summoner}\n\
                     • **Departs:** {expires_ts}{thread_line}",
                    chaos.emoji(),
                    chaos.label(),
                    render_chaos_progress_line(chaos, rampage.total_feedings),
                    rampage.total_actions,
                ),
                3_200,
            )),
            divider(),
            button_row(vec![make_feed_button(rampage.id)]),
            text(format!(
                "-# Feed every {} to extend the rampage and join the Goose Crew for {}h ammo drops!",
                format_cooldown_short(feed_cooldown_seconds),
                ammo_expiry_hours.max(1),
            )),
        ],
    )]
}

/// Broadcast the Spawn Alert V2 card in `channel_id`, create a public `Goose Watch` thread off it,
/// optionally create a temporary Goose-persona webhook (graceful fallback if `Manage Webhooks` is
/// unavailable), and persist broadcast targets on the rampage row.
pub async fn announce_spawn_and_setup_thread(
    http: &serenity::Http,
    state: &AppState,
    rampage: &GooseRampageRow,
    channel_id: ChannelId,
    source: GooseSpawnSource,
    settings: &GooseSettingsRow,
) -> (Option<u64>, bool) {
    let card = render_spawn_alert_card(
        rampage,
        source,
        settings.base_duration_minutes,
        settings.ammo_expiry_hours,
        true,
    );
    let sent_msg = match channel_id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await
    {
        Ok(m) => Some(m),
        Err(err) => {
            warn!(
                rampage_id = rampage.id,
                channel_id = channel_id.get(),
                error = %err,
                "Could not post Goose Spawn Alert card to channel"
            );
            None
        }
    };

    // Create a dedicated public Goose Watch thread so periodic chaos actions stay tidy.
    // Message-attached threads automatically inherit PublicThread (text) or NewsThread (announcement).
    let thread_name = truncate_chars(&format!("🪿 {} — Goose Watch", rampage.goose_name), 100);
    let watch_thread_id = if let Some(ref msg) = sent_msg {
        match CreateThread::new(thread_name)
            .audit_log_reason("Goose Chaos Event Watch Thread")
            .execute(http, channel_id, Some(msg.id))
            .await
        {
            Ok(thread) => Some(thread.id.get()),
            Err(err) => {
                warn!(
                    rampage_id = rampage.id,
                    channel_id = channel_id.get(),
                    error = %err,
                    "Could not create Goose Watch thread; periodic actions will post in parent channel"
                );
                // Update Spawn Alert footer so it honestly reflects parent-channel fallback.
                let updated_card = render_spawn_alert_card(
                    rampage,
                    source,
                    settings.base_duration_minutes,
                    settings.ammo_expiry_hours,
                    false,
                );
                let _ = channel_id
                    .widen()
                    .edit_message(
                        http,
                        msg.id,
                        EditMessage::new()
                            .flags(MessageFlags::IS_COMPONENTS_V2)
                            .components(updated_card)
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await;
                None
            }
        }
    } else {
        None
    };

    // Best-effort temporary persona webhook on the parent channel (executes inside watch_thread_id).
    let webhook = match CreateWebhook::new("Goose Chaos")
        .audit_log_reason("Temporary persona webhook for Goose Chaos Event")
        .execute(http, channel_id)
        .await
    {
        Ok(wh) => wh
            .token
            .map(|tok| (wh.id.get(), tok.expose_secret().to_string())),
        Err(err) => {
            warn!(
                rampage_id = rampage.id,
                channel_id = channel_id.get(),
                error = %err,
                "Could not create temporary Goose webhook (missing Manage Webhooks or channel limit); falling back to Components V2 cards"
            );
            None
        }
    };

    let webhook_backup = webhook.as_ref().map(|(id, tok)| GooseRampageWebhook {
        rampage_id: rampage.id,
        webhook_id: *id as i64,
        webhook_token: tok.clone(),
    });

    let mut has_webhook = webhook.is_some();
    match db::goose::attach_broadcast_targets(
        &state.pool,
        rampage.id,
        channel_id.get(),
        watch_thread_id,
        webhook,
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            // Rampage ended concurrently before we finished setup — delete the newly created webhook!
            has_webhook = false;
            let _ = cleanup_webhook_best_effort(http, webhook_backup).await;
        }
        Err(err) => {
            warn!(
                rampage_id = rampage.id,
                error = %err,
                "Failed to persist Goose broadcast targets; cleaning up temporary webhook"
            );
            has_webhook = false;
            let _ = cleanup_webhook_best_effort(http, webhook_backup).await;
        }
    }

    // Drop a welcome card with a live Feed button inside the Watch Thread so members can feed
    // directly without leaving the thread.
    if let Some(tid) = watch_thread_id {
        let intro = format!(
            "🪿 **{}** is prowling this thread! Chaos actions unfold here every few minutes — tap **Feed the Goose!** below (or run `/goose feed`) to push chaos higher!",
            rampage.goose_name
        );
        let _ = ThreadId::new(tid)
            .widen()
            .send_message(
                http,
                v2_channel_message(
                    vec![container(
                        chaos_color(GooseChaosLevel::Normal),
                        vec![
                            text(intro),
                            divider(),
                            button_row(vec![make_feed_button(rampage.id)]),
                        ],
                    )],
                    CreateAllowedMentions::new(),
                ),
            )
            .await;
    }

    info!(
        rampage_id = rampage.id,
        channel_id = channel_id.get(),
        watch_thread_id,
        has_webhook,
        "Goose rampage broadcast initialized"
    );

    (watch_thread_id, has_webhook)
}

/// Post a periodic chaos action (`splat` / `gift` / `blessing` / `honk`) into the Goose Watch
/// thread (or fallback channel) via the temporary Goose persona webhook, falling back seamlessly
/// to a Components V2 bot card if no webhook exists or if the webhook fails.
#[allow(clippy::too_many_arguments)]
pub async fn post_chaos_action(
    http: &serenity::Http,
    state: &AppState,
    rampage: &GooseRampageRow,
    action_type: GooseRandomActionType,
    target_id: Option<u64>,
    detail_note: &str,
) {
    let chaos = rampage.parsed_chaos_level();
    let templates = match action_type {
        GooseRandomActionType::Splat => SPLAT_MESSAGES,
        GooseRandomActionType::Gift => GIFT_MESSAGES,
        GooseRandomActionType::Blessing => BLESSING_MESSAGES,
        GooseRandomActionType::Honk => HONK_MESSAGES,
    };
    let target_mention = target_id
        .map(|id| format!("<@{id}>"))
        .unwrap_or_else(|| "everyone".to_string());
    let rendered = pick_line(templates)
        .replace("{goose}", &rampage.goose_name)
        .replace("{target}", &target_mention)
        .replace("{detail}", detail_note);

    let full_text =
        if matches!(action_type, GooseRandomActionType::Splat) && !detail_note.is_empty() {
            format!("{} {rendered}\n-# {detail_note}", chaos.emoji())
        } else {
            format!("{} {rendered}", chaos.emoji())
        };

    let mentions = match target_id {
        Some(uid) => CreateAllowedMentions::new().users(vec![UserId::new(uid)]),
        None => CreateAllowedMentions::new(),
    };

    let watch_tid = rampage
        .watch_thread_id
        .and_then(from_db_id)
        .map(|nz| ThreadId::new(nz.get()));
    let parent_cid = rampage
        .channel_id
        .and_then(from_db_id)
        .map(|nz| ChannelId::new(nz.get()));

    // Try webhook persona first when configured.
    if let Ok(Some(wh)) = db::goose::get_rampage_webhook(&state.pool, rampage.id).await
        && let Some(wid_nz) = from_db_id(wh.webhook_id)
    {
        let mut builder = ExecuteWebhook::new()
            .username(truncate_chars(&rampage.goose_name, 80))
            .content(&full_text)
            .allowed_mentions(mentions.clone());
        if let Some(tid) = watch_tid {
            builder = builder.in_thread(tid);
        }
        match builder
            .execute(http, WebhookId::new(wid_nz.get()), &wh.webhook_token, false)
            .await
        {
            Ok(_) => return,
            Err(err) => {
                let is_permanent_webhook_error = matches!(
                    &err,
                    serenity::Error::Http(http_err)
                        if matches!(
                            http_err.status_code(),
                            Some(
                                serenity::http::StatusCode::NOT_FOUND
                                    | serenity::http::StatusCode::UNAUTHORIZED
                            )
                        )
                );
                if is_permanent_webhook_error {
                    warn!(
                        rampage_id = rampage.id,
                        webhook_id = wid_nz.get(),
                        error = %err,
                        "Goose webhook permanently invalid (401/404); cleaning up and clearing DB record"
                    );
                    cleanup_and_delete_rampage_webhook(http, &state.pool, Some(wh)).await;
                } else {
                    warn!(
                        rampage_id = rampage.id,
                        webhook_id = wid_nz.get(),
                        error = %err,
                        "Transient Goose webhook execution failure; keeping webhook record and falling back to V2 card"
                    );
                }
            }
        }
    }

    // Fallback: post Components V2 card directly into Watch Thread (or parent channel).
    let card = vec![container(
        chaos_color(chaos),
        vec![text(safe_v2_text(&full_text, 2_000))],
    )];
    let payload = v2_channel_message(card, mentions);
    let rampage_guild_id = rampage.guild_id as u64;
    let cache_opt = state.discord_handle().await.map(|h| h.cache);

    if let Some(tid) = watch_tid
        && crate::bot::verify_channel_belongs_to_guild(
            http,
            cache_opt.as_deref(),
            rampage_guild_id,
            tid.get(),
        )
        .await
        && tid
            .widen()
            .send_message(http, payload.clone())
            .await
            .is_ok()
    {
        return;
    }
    if let Some(cid) = parent_cid
        && crate::bot::verify_channel_belongs_to_guild(
            http,
            cache_opt.as_deref(),
            rampage_guild_id,
            cid.get(),
        )
        .await
        && let Err(err) = cid.widen().send_message(http, payload).await
    {
        warn!(
            rampage_id = rampage.id,
            channel_id = cid.get(),
            error = %err,
            "Failed to post fallback Goose chaos card"
        );
    }
}

/// Post a brief status update (chaos tier-up, activity recharge, or new-member bonus) into the
/// Watch Thread (falling back to parent channel if no thread exists), verifying guild ownership.
pub async fn post_watch_thread_update(
    http: &serenity::Http,
    cache: Option<&serenity::Cache>,
    guild_id: u64,
    watch_thread_id: Option<i64>,
    channel_id: Option<i64>,
    color: Color,
    message: &str,
) {
    let payload = v2_channel_message(
        vec![container(color, vec![text(safe_v2_text(message, 1_500))])],
        CreateAllowedMentions::new(),
    );
    if let Some(tid_nz) = watch_thread_id.and_then(from_db_id)
        && crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, tid_nz.get()).await
        && ThreadId::new(tid_nz.get())
            .widen()
            .send_message(http, payload.clone())
            .await
            .is_ok()
    {
        return;
    }
    if let Some(cid_nz) = channel_id.and_then(from_db_id)
        && crate::bot::verify_channel_belongs_to_guild(http, cache, guild_id, cid_nz.get()).await
    {
        let _ = ChannelId::new(cid_nz.get())
            .widen()
            .send_message(http, payload)
            .await;
    }
}

/// Returns `true` if `user_id` must be redacted from public Goose outputs (The Goose Gazette,
/// `/goose history`, `/goose status`) due to GDPR `game_participation` restriction (fail-closed)
/// or Tomato Game `opted_out` mode (`GAME-02`).
pub async fn is_goose_user_publicly_hidden(
    state: &AppState,
    guild_id: u64,
    scope_key: &str,
    user_id: u64,
) -> bool {
    if user_id == 0 {
        return true;
    }
    if state
        .is_privacy_restricted(guild_id, user_id, "game_participation")
        .await
    {
        return true;
    }
    match db::tomato::get_stats(&state.pool, scope_key, user_id).await {
        Ok(Some(stats)) => stats.opted_out,
        Ok(None) => false,
        Err(err) => {
            warn!(
                guild_id,
                user_id,
                error = %err,
                "Failed to read tomato_stats opted_out while redacting Goose output; failing closed"
            );
            true
        }
    }
}

/// Redact GDPR-restricted (`game_participation`, fail-closed) and Tomato `opted_out` members from
/// `GooseGazetteData` before rendering public Gazette markdown (`GAME-02`).
///
/// - Restricted/opted-out Nemesis, Champion, and Summoner (`harvester_id`) are anonymized (`0`).
/// - Restricted/opted-out members are removed from `goose_crew_member_ids` so the Gazette never
///   discloses them or falsely promises them special ammo.
pub async fn redact_gazette_for_public(
    state: &AppState,
    data: &GooseGazetteData,
) -> GooseGazetteData {
    let guild_id = data.rampage.guild_id as u64;
    let scope_key = state.tomato_scope_key(guild_id).await;
    let mut cache: HashMap<u64, bool> = HashMap::new();

    async fn check_cached(
        state: &AppState,
        guild_id: u64,
        scope_key: &str,
        cache: &mut HashMap<u64, bool>,
        uid: u64,
    ) -> bool {
        if let Some(&hidden) = cache.get(&uid) {
            return hidden;
        }
        let hidden = is_goose_user_publicly_hidden(state, guild_id, scope_key, uid).await;
        cache.insert(uid, hidden);
        hidden
    }

    let mut redacted = data.clone();

    if redacted.rampage.harvester_id > 0
        && check_cached(
            state,
            guild_id,
            &scope_key,
            &mut cache,
            redacted.rampage.harvester_id as u64,
        )
        .await
    {
        redacted.rampage.harvester_id = 0;
    }

    if let Some(ref mut nemesis) = redacted.nemesis
        && nemesis.member_id > 0
        && check_cached(state, guild_id, &scope_key, &mut cache, nemesis.member_id).await
    {
        nemesis.member_id = 0;
        redacted.rampage.nemesis_id = None;
    }

    if let Some(ref mut champion) = redacted.champion
        && champion.member_id > 0
        && check_cached(state, guild_id, &scope_key, &mut cache, champion.member_id).await
    {
        champion.member_id = 0;
        redacted.rampage.champion_id = None;
    }

    let mut filtered_crew = Vec::with_capacity(redacted.goose_crew_member_ids.len());
    for uid in redacted.goose_crew_member_ids {
        if uid > 0 && !check_cached(state, guild_id, &scope_key, &mut cache, uid).await {
            filtered_crew.push(uid);
        }
    }
    redacted.goose_crew_member_ids = filtered_crew;

    redacted
}

/// Post **The Goose Gazette** recap V2 card to the configured Goose/Gazette channel and post a
/// closing line in the Watch Thread.
pub async fn post_gazette(
    http: &serenity::Http,
    state: &AppState,
    data: &GooseGazetteData,
    fallback_channel_id: Option<u64>,
    ammo_expiry_hours: i64,
) {
    let target_cid = fallback_channel_id.or_else(|| {
        data.rampage
            .channel_id
            .and_then(from_db_id)
            .map(|n| n.get())
    });
    let Some(cid_u64) = target_cid else {
        warn!(
            rampage_id = data.rampage.id,
            "No configured or fallback Goose channel; skipping Gazette post"
        );
        return;
    };
    let rampage_guild_id = data.rampage.guild_id as u64;
    let cache_opt = state.discord_handle().await.map(|h| h.cache);
    if !crate::bot::verify_channel_belongs_to_guild(
        http,
        cache_opt.as_deref(),
        rampage_guild_id,
        cid_u64,
    )
    .await
    {
        warn!(
            guild_id = rampage_guild_id,
            rampage_id = data.rampage.id,
            channel_id = cid_u64,
            "Refusing to post Goose Gazette to channel outside guild"
        );
        return;
    }

    let expiry = ammo_expiry_hours.max(1);
    let public_data = redact_gazette_for_public(state, data).await;
    let body = render_goose_gazette_markdown_with_expiry(&public_data, expiry);
    let card = vec![container(
        chaos_color(data.peak_chaos_level),
        vec![
            text("## 📰 The Goose Gazette"),
            divider(),
            text(safe_v2_text(&body, 3_600)),
            text(format!(
                "-# Run `/goose arsenal` to check your {expiry}h special ammo · `/goose history` to browse past rampages."
            )),
        ],
    )];

    // Avoid mass-pinging everyone when the Gazette posts — mentions still render cleanly as clickable names.
    let channel_id = ChannelId::new(cid_u64);
    match channel_id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await
    {
        Ok(sent) => {
            let _ = db::goose::set_gazette_message(
                &state.pool,
                data.rampage.id,
                cid_u64,
                sent.id.get(),
            )
            .await;
        }
        Err(err) => {
            warn!(
                rampage_id = data.rampage.id,
                channel_id = cid_u64,
                error = %err,
                "Failed to post Goose Gazette card"
            );
        }
    }

    if let Some(tid_nz) = data.rampage.watch_thread_id.and_then(from_db_id)
        && crate::bot::verify_channel_belongs_to_guild(
            http,
            cache_opt.as_deref(),
            rampage_guild_id,
            tid_nz.get(),
        )
        .await
    {
        let closing = format!(
            "📰 **{}** has waddled off into the sunset! Check <#{cid_u64}> for **The Goose Gazette**.",
            data.rampage.goose_name
        );
        let _ = ThreadId::new(tid_nz.get())
            .widen()
            .send_message(
                http,
                v2_channel_message(
                    vec![container(Color::DARK_GREY, vec![text(closing)])],
                    CreateAllowedMentions::new(),
                ),
            )
            .await;
    }
}

/// Post a degraded recovery notice if a rampage had to be force-cleared after 5 consecutive failures.
pub async fn post_degraded_gazette(
    http: &serenity::Http,
    channel_id: ChannelId,
    goose_name: &str,
    attempts: i64,
) {
    let msg = format!(
        "## 📰 The Goose Gazette *(Recovery Notice)*\n\n\
         **{goose_name}** has departed, but the full Gazette could not be generated due to a technical issue. \
         The rampage was cleanly cleared after {attempts} attempts so future geese can visit normally."
    );
    let _ = channel_id
        .widen()
        .send_message(
            http,
            v2_channel_message(
                vec![container(Color::GOLD, vec![text(msg)])],
                CreateAllowedMentions::new(),
            ),
        )
        .await;
}

/// Attempt to delete a temporary Goose webhook in Discord.
/// Returns `true` when Discord confirms deletion (204) or permanent absence (404/401), or when no
/// valid webhook ID was present; returns `false` on transient errors so the caller retains the
/// DB record for a later cleanup sweep.
pub async fn cleanup_webhook_best_effort(
    http: &serenity::Http,
    webhook: Option<GooseRampageWebhook>,
) -> bool {
    let Some(wh) = webhook else {
        return true;
    };
    let Some(wid_nz) = from_db_id(wh.webhook_id) else {
        return true;
    };
    match http
        .delete_webhook_with_token(
            WebhookId::new(wid_nz.get()),
            &wh.webhook_token,
            Some("Goose Chaos Event rampage ended"),
        )
        .await
    {
        Ok(()) => true,
        Err(serenity::Error::Http(ref http_err))
            if matches!(
                http_err.status_code(),
                Some(
                    serenity::http::StatusCode::NOT_FOUND
                        | serenity::http::StatusCode::UNAUTHORIZED
                )
            ) =>
        {
            info!(
                rampage_id = wh.rampage_id,
                webhook_id = wid_nz.get(),
                "Temporary Goose webhook already removed or invalid on Discord (404/401)"
            );
            true
        }
        Err(err) => {
            warn!(
                rampage_id = wh.rampage_id,
                webhook_id = wid_nz.get(),
                error = %err,
                "Transient failure deleting temporary Goose webhook; keeping DB row for cleanup retry"
            );
            false
        }
    }
}

/// Delete a persisted temporary Goose webhook from Discord and remove its `goose_rampage_webhooks`
/// row ONLY after Discord confirms deletion (204) or permanent absence (404/401).
pub async fn cleanup_and_delete_rampage_webhook(
    http: &serenity::Http,
    pool: &sqlx::PgPool,
    webhook: Option<GooseRampageWebhook>,
) -> bool {
    let Some(wh) = webhook else {
        return true;
    };
    let rampage_id = wh.rampage_id;
    let confirmed = cleanup_webhook_best_effort(http, Some(wh)).await;
    if confirmed {
        if let Err(err) = db::goose::delete_rampage_webhook(pool, rampage_id).await {
            warn!(
                rampage_id,
                error = %err,
                "Deleted temporary Goose webhook in Discord but failed to remove DB record"
            );
        }
        true
    } else {
        false
    }
}

/// Settled outcome of a Goose XP/coin bonus award so callers log and announce accurate rewards.
pub struct GooseRewardOutcome {
    pub display_text: String,
    pub xp_awarded: i64,
    pub coins_awarded: i64,
    pub failed: bool,
}

/// Privacy-safe public reward text for Golden Goose Tomato & Goose Blessing cards.
/// Intentionally identical whether XP or fallback Tomato Coins were credited so a target's
/// private GDPR `xp_tracking` opt-out is never disclosed publicly in chat.
pub fn format_goose_reward_public_text(failed: bool) -> String {
    if failed {
        "a warm goose honk *(bonus couldn't be credited right now)*".to_string()
    } else {
        "a **✨ Goose Bonus**".to_string()
    }
}

/// Award bonus XP for Goose Blessings or Golden Goose Tomato, respecting GDPR `xp_tracking`
/// opt-out (falling back to Tomato Coins if the member opted out of XP tracking) and granting
/// any milestone level role rewards if the XP pushes the member up a level.
pub async fn award_goose_xp_or_coins(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    user_id: UserId,
    xp_amount: i64,
    fallback_coins: i64,
) -> GooseRewardOutcome {
    let uid = user_id.get();
    let gid = guild_id.get();
    if state.is_privacy_restricted(gid, uid, "xp_tracking").await {
        let scope_key = state.tomato_scope_key(gid).await;
        return match db::tomato::increment_stat(
            &state.pool,
            &scope_key,
            uid,
            TomatoStatField::Coins,
            fallback_coins,
        )
        .await
        {
            Ok(_) => GooseRewardOutcome {
                display_text: format_goose_reward_public_text(false),
                xp_awarded: 0,
                coins_awarded: fallback_coins,
                failed: false,
            },
            Err(err) => {
                warn!(user_id = uid, error = %err, "Failed to award fallback Goose bonus coins");
                GooseRewardOutcome {
                    display_text: format_goose_reward_public_text(true),
                    xp_awarded: 0,
                    coins_awarded: 0,
                    failed: true,
                }
            }
        };
    }

    match db::xp_ledger::award_system_xp(
        &state.pool,
        guild_id.get(),
        uid,
        xp_amount,
        "Goose Chaos XP blessing",
        None,
    )
    .await
    {
        Ok(adj) => {
            if adj.new_level > adj.old_level {
                let _ = grant_level_rewards_with_handles(
                    http,
                    cache,
                    guild_id,
                    user_id,
                    adj.old_level,
                    adj.new_level,
                    state,
                )
                .await;
            }
            GooseRewardOutcome {
                display_text: format_goose_reward_public_text(false),
                xp_awarded: xp_amount,
                coins_awarded: 0,
                failed: false,
            }
        }
        Err(err) => {
            warn!(user_id = uid, error = %err, "Failed to award Goose bonus XP");
            GooseRewardOutcome {
                display_text: format_goose_reward_public_text(true),
                xp_awarded: 0,
                coins_awarded: 0,
                failed: true,
            }
        }
    }
}

pub fn format_ammo_gift_detail(ammo: GooseAmmoType, qty: i64) -> String {
    if qty > 1 {
        format!("**{} {} ×{qty}**", ammo.emoji(), ammo.display_name())
    } else {
        format!("**{} {}**", ammo.emoji(), ammo.display_name())
    }
}

#[cfg(test)]
mod tests {
    use super::serenity::Component;
    use super::*;
    use crate::bot::ui::disable_button_in_v2_components;

    fn sample_rampage(id: i64) -> GooseRampageRow {
        GooseRampageRow {
            id,
            guild_id: 1,
            goose_name: "Sir Bartholomew the Magnificent".to_string(),
            chaos_level: "normal".to_string(),
            harvester_id: 42,
            spawn_source: "tomato_throw".to_string(),
            total_feedings: 1,
            total_actions: 2,
            nemesis_id: None,
            champion_id: None,
            channel_id: Some(100),
            watch_thread_id: Some(200),
            started_at: "2026-12-02T20:00:00Z".to_string(),
            expires_at: "2026-12-02T22:00:00Z".to_string(),
            last_action_at: Some("2026-12-02T20:10:00Z".to_string()),
            next_action_at: "2026-12-02T20:20:00Z".to_string(),
            ended_at: None,
            end_reason: None,
            end_failure_count: 0,
            gazette_channel_id: None,
            gazette_message_id: None,
            created_at: "2026-12-02T20:00:00Z".to_string(),
            updated_at: "2026-12-02T20:10:00Z".to_string(),
        }
    }

    #[test]
    fn spawn_and_status_cards_embed_feed_button_and_disable_cleanly() {
        let rampage = sample_rampage(77);
        let spawn_card =
            render_spawn_alert_card(&rampage, GooseSpawnSource::TomatoThrow, 120, 48, true);
        let spawn_json = serde_json::to_string(&spawn_card).expect("serialize spawn card");
        assert!(spawn_json.contains("goose_feed:77"));
        assert!(spawn_json.contains("48h special ammo"));

        let parsed_spawn: Vec<Component> =
            serde_json::from_str(&spawn_json).expect("deserialize spawn card components");
        let disabled = disable_button_in_v2_components(
            &parsed_spawn,
            "goose_feed:77",
            "goose_feed:77_done",
            "Goose Departed",
            Some(Color::DARK_GREY),
        )
        .expect("spawn card feed button should disable");
        let disabled_json = serde_json::to_string(&disabled).expect("serialize disabled card");
        assert!(disabled_json.contains("goose_feed:77_done"));
        assert!(disabled_json.contains("Goose Departed"));

        let status_card = render_status_card(&rampage, 90, 48);
        let status_json = serde_json::to_string(&status_card).expect("serialize status card");
        assert!(status_json.contains("goose_feed:77"));
        assert!(status_json.contains("1m 30s"));
        assert!(status_json.contains("48h ammo drops"));
    }
}

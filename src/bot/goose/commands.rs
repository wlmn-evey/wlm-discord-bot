use chrono::Utc;
use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, EditMessage, Member, MessageFlags, Permissions};
use tracing::warn;

use crate::bot::busy::send_ephemeral_with_share;
use crate::bot::moderation::invoker_display_name;
use crate::bot::privacy::humanize_restriction_type;
use crate::bot::tomato_game::{apply_splatted_status, refund_user_cooldown};
use crate::bot::ui::{
    container, divider, safe_v2_text, send_v2_deferred, text, v2_channel_message,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::goose::{
    DEFAULT_AMMO_EXPIRY_HOURS, DEFAULT_FEED_COOLDOWN_SECONDS, GOLDEN_TOMATO_FALLBACK_COINS,
    GOLDEN_TOMATO_XP_AWARD, GooseAmmoType, GooseChaosLevel, GooseError, SPLAT_GRENADE_MAX_TARGETS,
    format_cooldown_short, format_duration_minutes, parse_utc_iso,
};
use crate::serde_snowflake::from_db_id;

use super::effects::{
    award_goose_xp_or_coins, chaos_color, is_goose_user_publicly_hidden, post_watch_thread_update,
    render_chaos_progress_line, render_honkinator_line, render_status_card,
};

async fn ensure_goose_guild(ctx: BotContext<'_>) -> Result<Option<u64>, BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        ctx.send(
            poise::CreateReply::default()
                .content("Goose Chaos Events only work inside a server, not in DMs.")
                .ephemeral(true),
        )
        .await?;
        return Ok(None);
    };
    if !ctx.data().is_guild_allowed(guild_id.get()) {
        ctx.send(
            poise::CreateReply::default()
                .content("Goose Chaos Events aren't enabled in this server.")
                .ephemeral(true),
        )
        .await?;
        return Ok(None);
    }
    Ok(Some(guild_id.get()))
}

async fn check_actor_game_privacy(ctx: BotContext<'_>, guild_id: u64) -> Result<bool, BotError> {
    let state = ctx.data();
    let gcfg = state.guild_config(guild_id).await;
    let approval_err = match ctx.author_member().await {
        Some(member) => crate::bot::approval::is_member_approved_for_community(
            ctx.cache(),
            serenity::GuildId::new(guild_id),
            &member,
            &state.config,
            &gcfg,
        )
        .err(),
        None if gcfg.approval_enabled => {
            Some("Could not verify your server membership right now. Please try again in a moment.")
        }
        None => None,
    };
    if let Some(msg) = approval_err {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(false);
    }
    let uid = ctx.author().id.get();
    if state
        .is_privacy_restricted(guild_id, uid, "game_participation")
        .await
    {
        ctx.send(
            poise::CreateReply::default()
                .content("You've opted out of game participation via `/privacy opt-out`. Run `/privacy opt-in` to join Goose Chaos Events again.")
                .ephemeral(true),
        )
        .await?;
        return Ok(false);
    }
    Ok(true)
}

async fn autocomplete_goose_ammo<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    let Some(gid) = ctx.guild_id().map(|g| g.get()) else {
        return serenity::CreateAutocompleteResponse::new();
    };
    if !ctx.data().is_guild_allowed(gid) {
        return serenity::CreateAutocompleteResponse::new();
    }
    let needle = partial.trim().to_ascii_lowercase();
    let owned =
        db::goose::list_player_arsenal(&ctx.data().pool, gid, ctx.author().id.get(), Utc::now())
            .await
            .unwrap_or_default();

    let mut choices: Vec<serenity::AutocompleteChoice<'a>> = Vec::new();
    for item in owned {
        let Some(ammo) = item.parsed_ammo_type() else {
            continue;
        };
        if !needle.is_empty()
            && !ammo.as_str().contains(&needle)
            && !ammo.display_name().to_ascii_lowercase().contains(&needle)
        {
            continue;
        }
        let uses_note = item
            .remaining_uses
            .map(|u| format!(" · {u} {} left", if u == 1 { "use" } else { "uses" }))
            .unwrap_or_default();
        let label = format!(
            "{} {} (×{}{uses_note})",
            ammo.emoji(),
            ammo.display_name(),
            item.quantity
        );
        choices.push(serenity::AutocompleteChoice::new(
            label,
            ammo.as_str().to_string(),
        ));
    }

    if choices.is_empty() {
        for ammo in GooseAmmoType::ALL {
            if !needle.is_empty()
                && !ammo.as_str().contains(&needle)
                && !ammo.display_name().to_ascii_lowercase().contains(&needle)
            {
                continue;
            }
            choices.push(serenity::AutocompleteChoice::new(
                format!("{} {} (0 owned)", ammo.emoji(), ammo.display_name()),
                ammo.as_str().to_string(),
            ));
        }
    }

    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

/// Wild Goose Chaos Events: check status, feed the goose, fire 72h special ammo, and view stats
#[poise::command(
    slash_command,
    guild_only,
    subcommands("status", "feed", "use_ammo", "arsenal", "me", "history", "info")
)]
pub async fn goose(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Learn how Goose Chaos Events, chaos tiers, and special ammo work
#[poise::command(slash_command)]
pub async fn info(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;

    let (feed_cd_secs, expiry_hrs) = match ctx.guild_id() {
        Some(gid) => match db::goose::get_settings(&ctx.data().pool, gid.get()).await {
            Ok(s) => (s.feed_cooldown_seconds, s.ammo_expiry_hours.max(1)),
            Err(_) => (DEFAULT_FEED_COOLDOWN_SECONDS, DEFAULT_AMMO_EXPIRY_HOURS),
        },
        None => (DEFAULT_FEED_COOLDOWN_SECONDS, DEFAULT_AMMO_EXPIRY_HOURS),
    };
    let feed_cd_label = format_cooldown_short(feed_cd_secs);
    let game_opt_out_label = humanize_restriction_type("game_participation");

    let body = format!(
        "A mischievous royal goose occasionally waddles into the server during Tomato Game play (**`/tomato`**, **`/basil`**, or **`/caprese`**) and unleashes 2–6 hours of collaborative chaos!\n\n\
         **What You Can Do**\n\
         • `/goose status` · See the active goose, chaos progress, countdown, and Watch Thread\n\
         • `/goose feed` · Feed the goose ({feed_cd_label} cooldown) to extend its stay, escalate chaos, and join the **Goose Crew**\n\
         • `/goose use` · Fire {expiry_hrs}-hour Goose Ammo earned from rampages\n\
         • `/goose arsenal` · Check your current special ammo stash and expiry timers\n\
         • `/goose me` · View your personal Goose stats, Nemesis count, and Champion crowns\n\
         • `/goose history` · Browse past server rampages\n\n\
         **Chaos Levels** *(Feeding is collaborative!)*\n\
         🪿 **Normal** (0–2 feeds) → ⚡ **Energized** (3–7) → 🔥 **Rampage** (8–14) → ✨ **LEGENDARY** (15+)\n\
         At **✨ LEGENDARY**, the goose becomes *more generous* (35% Gifts · 30% Blessings · 30% Splats · 5% Honks)!\n\n\
         **{expiry_hrs}-Hour Goose Ammo Types**\n\
         • 💣 **Splat Grenade** · Splats up to 3 targets at once (`target`, `target2`, `target3`)\n\
         • ✨ **Golden Goose Tomato** · Awards **+10 XP** to both thrower and target\n\
         • 🪃 **Boomerang Tomato** · Reusable up to 3 throws\n\
         • 🥷 **Stealth Tomato** · Truly anonymous channel splat\n\
         • 🎺 **The Honkinator** · Unleashes a loud cosmetic HONK at someone\n\n\
         **Cozy & Privacy Protections**\n\
         • **🌿 Basil-Only** players are shielded from Goose splats and offensive ammo while staying eligible for Gifts, Blessings, and Honks.\n\
         • Members who opted out of **{game_opt_out_label}** in `/privacy opt-out` are fully excluded."
    );

    let card = vec![container(
        Color::from_rgb(139, 92, 246),
        vec![
            text("## 🪿 What Is the Goose Chaos Event?"),
            divider(),
            text(safe_v2_text(&body, 3_600)),
            text(format!(
                "-# When a rampage ends, The Goose Gazette crowns the server's Nemesis & Champion Feeder and drops {expiry_hrs}h ammo to the Goose Crew!"
            )),
        ],
    )];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Check whether a wild goose is currently rampaging in the server
#[poise::command(slash_command, guild_only)]
pub async fn status(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ensure_goose_guild(ctx).await? else {
        return Ok(());
    };
    if !check_actor_game_privacy(ctx, guild_id).await? {
        return Ok(());
    }

    let settings = db::goose::get_settings(&ctx.data().pool, guild_id).await?;
    if !settings.enabled {
        ctx.send(
            poise::CreateReply::default()
                .content("Goose Chaos Events are currently paused by server staff.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let active = db::goose::get_active_rampage(&ctx.data().pool, guild_id).await?;
    match active {
        Some(rampage) if rampage.is_expired(Utc::now()) => {
            ctx.defer_ephemeral().await?;
            let card = vec![container(
                Color::GOLD,
                vec![
                    text(format!("## 🪿 {} Is Wrapping Up!", rampage.goose_name)),
                    divider(),
                    text(
                        "The rampage has just finished and **The Goose Gazette** is going to press. Check the Goose channel in a moment for the final recap and Goose Crew ammo drops!",
                    ),
                ],
            )];
            send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        }
        Some(mut rampage) => {
            ctx.defer().await?;
            if rampage.harvester_id > 0 {
                let scope_key = ctx.data().tomato_scope_key(guild_id).await;
                if is_goose_user_publicly_hidden(
                    &ctx.data(),
                    guild_id,
                    &scope_key,
                    rampage.harvester_id as u64,
                )
                .await
                {
                    rampage.harvester_id = 0;
                }
            }
            let card = render_status_card(
                &rampage,
                settings.feed_cooldown_seconds,
                settings.ammo_expiry_hours,
            );
            send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        }
        None => {
            ctx.defer_ephemeral().await?;
            let pct = (settings.spawn_chance * 100.0).clamp(0.0, 100.0);
            let card = vec![container(
                Color::from_rgb(139, 92, 246),
                vec![
                    text("## 🪿 All Clear: No Goose Active"),
                    divider(),
                    text(format!(
                        "No goose is prowling the server right now.\n\n\
                         Toss a **`/tomato`**, garnish a friend with **`/basil`**, or plate a **`/caprese`** for a **{pct:.1}%** chance to summon a wild goose!\n\
                         Run `/goose info` to read the full guide or `/goose history` to see past visitors."
                    )),
                ],
            )];
            send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        }
    }
    Ok(())
}

/// Verify both the caller AND the bot can legally post a public message in `ctx.channel_id()`
/// before consuming a `StealthTomato` (blocks `#waiting-room`, timed-out callers, locked/archived
/// threads, read-only channels, and cache misses).
async fn check_stealth_tomato_channel_permissions(
    ctx: BotContext<'_>,
    guild_id: u64,
) -> Result<(), &'static str> {
    let state = ctx.data();
    let cid = ctx.channel_id().get();
    let gcfg = state.guild_config(guild_id).await;
    if gcfg.approval_waiting_room_channel_id == Some(cid) {
        return Err("Stealth Tomatoes can't be launched in the waiting room.");
    }
    let author_member = ctx.author_member().await;
    let bot_id = ctx.cache().current_user().id;
    let Some(guild) = ctx.cache().guild(serenity::GuildId::new(guild_id)) else {
        return Err(
            "I couldn't verify channel posting permissions right now. Try again in a moment!",
        );
    };
    let Some(caller_member) = author_member
        .as_deref()
        .or_else(|| guild.members.get(&ctx.author().id))
    else {
        return Err("I couldn't verify your server membership right now.");
    };
    if caller_member
        .communication_disabled_until
        .is_some_and(|until| until.unix_timestamp() > Utc::now().timestamp())
    {
        return Err("You can't launch Stealth Tomatoes while timed out.");
    }
    let Some(bot_member) = guild.members.get(&bot_id) else {
        return Err("I couldn't verify my posting permissions in this channel right now.");
    };

    if let Some(ch) = guild.viewable_channels.get(&serenity::ChannelId::new(cid)) {
        let caller_perms = guild.user_permissions_in(ch, caller_member);
        if !caller_perms.contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES) {
            return Err("You don't have permission to post messages in this channel.");
        }
        let bot_perms = guild.user_permissions_in(ch, bot_member);
        if !bot_perms.contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES) {
            return Err("I don't have permission to post Stealth Tomato cards in this channel.");
        }
        return Ok(());
    }

    if let Some(th) = guild.threads.iter().find(|t| t.id.get() == cid) {
        let Some(parent) = guild.viewable_channels.get(&th.parent_id) else {
            return Err("I couldn't verify posting permissions for this thread.");
        };
        let caller_perms = guild.user_permissions_in(parent, caller_member);
        let bot_perms = guild.user_permissions_in(parent, bot_member);
        let thread_closed = th.thread_metadata.locked() || th.thread_metadata.archived();
        if thread_closed && !caller_perms.contains(Permissions::MANAGE_THREADS) {
            return Err(
                "This thread is locked or archived, so Stealth Tomatoes can't be sent here.",
            );
        }
        if thread_closed && !bot_perms.contains(Permissions::MANAGE_THREADS) {
            return Err("I can't post in this locked or archived thread.");
        }
        if !caller_perms.contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES_IN_THREADS)
        {
            return Err("You don't have permission to post messages in this thread.");
        }
        if !bot_perms.contains(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES_IN_THREADS) {
            return Err("I don't have permission to post Stealth Tomato cards in this thread.");
        }
        return Ok(());
    }

    Err("I couldn't verify posting permissions for this channel.")
}

async fn reject_use_ammo(ctx: BotContext<'_>, message: impl Into<String>) -> Result<(), BotError> {
    refund_user_cooldown(ctx);
    ctx.send(
        poise::CreateReply::default()
            .content(message.into())
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

/// Feed the active goose to extend its rampage, escalate chaos, and join the Goose Crew
#[poise::command(slash_command, guild_only)]
pub async fn feed(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ensure_goose_guild(ctx).await? else {
        return Ok(());
    };
    if !check_actor_game_privacy(ctx, guild_id).await? {
        return Ok(());
    }

    let state = ctx.data();
    let pool = &state.pool;
    let uid = ctx.author().id.get();
    let scope_key = state.tomato_scope_key(guild_id).await;

    // Block opted-out Tomato players consistently with `/goose use` and crew ammo drops.
    if db::tomato::get_stats(pool, &scope_key, uid)
        .await?
        .is_some_and(|s| s.opted_out)
    {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "You're opted out of Tomato/Goose games. Run `/tomato-optout` to opt back in before feeding the goose!",
                )
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let settings = db::goose::get_settings(pool, guild_id).await?;
    if !settings.enabled {
        ctx.send(
            poise::CreateReply::default()
                .content("Goose Chaos Events are currently paused by server staff.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    // Fast read-only pre-check so idle clicks remain ephemeral before deferring publicly.
    let now = Utc::now();
    let Some(active) = db::goose::get_active_rampage(pool, guild_id).await? else {
        ctx.send(
            poise::CreateReply::default()
                .content("No goose is currently rampaging in this server.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if active.is_expired(now) {
        ctx.send(
            poise::CreateReply::default()
                .content("The goose is already wrapping up its rampage!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if let Some(ready_unix) = db::goose::get_user_feed_cooldown_ready_unix(
        pool,
        active.id,
        uid,
        settings.feed_cooldown_seconds,
        now,
    )
    .await?
    {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "⏳ The goose is still chewing your last snack! You can feed again <t:{ready_unix}:R>."
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    // Defer BEFORE the DB write transaction so slow DB load never causes a 3s interaction timeout.
    ctx.defer().await?;

    let outcome = match db::goose::feed_goose(
        pool,
        guild_id,
        uid,
        Some(ctx.channel_id().get()),
        &settings,
        Utc::now(),
    )
    .await
    {
        Ok(o) => o,
        Err(GooseError::Cooldown { ready_unix, .. }) => {
            ctx.say(format!(
                "⏳ The goose is still chewing your last snack! You can feed again <t:{ready_unix}:R>."
            ))
            .await?;
            return Ok(());
        }
        Err(GooseError::NotFound(msg)) | Err(GooseError::Disabled(msg)) => {
            ctx.say(msg).await?;
            return Ok(());
        }
        Err(err) => {
            warn!(user_id = uid, error = %err, "Failed to feed Goose via slash command");
            ctx.say(err.user_message()).await?;
            return Ok(());
        }
    };
    ctx.data().invalidate_goose_active_rampage(guild_id);

    let feeder_name = invoker_display_name(ctx).await;
    let expires_ts = parse_utc_iso(&outcome.new_expires_at)
        .map(|dt| format!("<t:{}:R>", dt.timestamp()))
        .unwrap_or_else(|| outcome.new_expires_at.clone());
    let ext_line = if outcome.capped_at_max && outcome.actual_added_minutes == 0 {
        "⏱️ Rampage is already at its maximum duration cap!".to_string()
    } else if outcome.capped_at_max {
        format!(
            "⏱️ **+{}** added *(max cap reached · rampage now ends {expires_ts})*",
            format_duration_minutes(outcome.actual_added_minutes.max(1))
        )
    } else {
        format!(
            "⏱️ **+{}** added *(rampage now ends {expires_ts})*",
            format_duration_minutes(outcome.actual_added_minutes.max(1))
        )
    };
    let escalation_banner = if outcome.escalated {
        format!(
            "\n\n🎉 **CHAOS ESCALATED!** {} just pushed **{}** to {} **{}**!",
            feeder_name,
            outcome.goose_name,
            outcome.chaos_level.emoji(),
            outcome.chaos_level.label()
        )
    } else {
        String::new()
    };

    let card = vec![container(
        if outcome.escalated {
            chaos_color(outcome.chaos_level)
        } else {
            Color::from_rgb(34, 197, 94)
        },
        vec![
            text(format!("## 🍅 {feeder_name} fed {}!", outcome.goose_name)),
            divider(),
            text(format!(
                "{ext_line}\n\
                 {} **Chaos Level:** **{}**\n\
                 {}{escalation_banner}",
                outcome.chaos_level.emoji(),
                outcome.chaos_level.label(),
                render_chaos_progress_line(outcome.chaos_level, outcome.total_feedings),
            )),
            text(format!(
                "-# You're on the Goose Crew for this rampage and will earn a {}h special ammo drop when the goose departs!",
                settings.ammo_expiry_hours.max(1)
            )),
        ],
    )];

    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;

    // Announce chaos tier-up in the Goose Watch thread if we aren't already posting in the same target channel.
    let escalation_target = outcome.watch_thread_id.or(outcome.channel_id);
    if outcome.escalated && escalation_target != Some(ctx.channel_id().get() as i64) {
        let notice = format!(
            "{} **CHAOS ESCALATED to {}!** <@{}> fed **{}** (feeding #{}).",
            outcome.chaos_level.emoji(),
            outcome.chaos_level.label(),
            ctx.author().id.get(),
            outcome.goose_name,
            outcome.total_feedings
        );
        post_watch_thread_update(
            ctx.http(),
            Some(ctx.cache()),
            guild_id,
            outcome.watch_thread_id,
            outcome.channel_id,
            chaos_color(outcome.chaos_level),
            &notice,
        )
        .await;
    }

    Ok(())
}

/// Fire a 72-hour special Goose Ammo item from your arsenal
#[poise::command(slash_command, guild_only, rename = "use", user_cooldown = 5)]
pub async fn use_ammo(
    ctx: BotContext<'_>,
    #[description = "Which Goose ammo to use"]
    #[autocomplete = "autocomplete_goose_ammo"]
    #[max_length = 64]
    ammo: String,
    #[description = "Primary target member"] target: Member,
    #[description = "Optional 2nd target (Splat Grenade only)"] target2: Option<Member>,
    #[description = "Optional 3rd target (Splat Grenade only)"] target3: Option<Member>,
) -> Result<(), BotError> {
    let Some(guild_id) = ensure_goose_guild(ctx).await? else {
        refund_user_cooldown(ctx);
        return Ok(());
    };
    if !check_actor_game_privacy(ctx, guild_id).await? {
        refund_user_cooldown(ctx);
        return Ok(());
    }

    let state = ctx.data();
    let settings = db::goose::get_settings(&state.pool, guild_id).await?;
    if !settings.enabled {
        return reject_use_ammo(
            ctx,
            "Goose Chaos Events are currently paused by server staff.",
        )
        .await;
    }

    let Some(ammo_type) = GooseAmmoType::from_str_key(&ammo) else {
        let valid = GooseAmmoType::ALL
            .iter()
            .map(|a| format!("`{}` ({})", a.as_str(), a.display_name()))
            .collect::<Vec<_>>()
            .join(", ");
        let safe_input = crate::serde_snowflake::truncate_chars(ammo.trim(), 64);
        return reject_use_ammo(
            ctx,
            format!("I don't recognize `{safe_input}`. Valid ammo types: {valid}."),
        )
        .await;
    };

    let actor_id = ctx.author().id;
    let pool = &state.pool;
    let gcfg = state.guild_config(guild_id).await;
    let scope_key = gcfg.tomato_scope_key.as_str();

    // Actor Tomato opt-out check (cozy Basil-Only players CAN still use Golden Goose Tomato & Honkinator).
    let actor_tomato = db::tomato::get_stats(pool, scope_key, actor_id.get()).await?;
    if actor_tomato.as_ref().is_some_and(|s| s.opted_out) {
        return reject_use_ammo(
            ctx,
            "You're opted out of Tomato/Goose games. Run `/tomato-optout` to opt back in.",
        )
        .await;
    }
    if ammo_type.is_splat_offensive() && actor_tomato.as_ref().is_some_and(|s| s.basil_only) {
        return reject_use_ammo(
            ctx,
            "🌿 You're in **Basil-Only** cozy mode (no splats)! You can still fire **✨ Golden Goose Tomatoes** and **🎺 The Honkinator**, or switch play mode via `/tomato-optout`.",
        )
        .await;
    }

    // Collect & validate target list.
    let mut targets: Vec<Member> = vec![target];
    if let Some(t2) = target2 {
        if ammo_type != GooseAmmoType::SplatGrenade {
            return reject_use_ammo(
                ctx,
                format!(
                    "Only **💣 Splat Grenade** can hit multiple targets. **{} {}** takes 1 target.",
                    ammo_type.emoji(),
                    ammo_type.display_name()
                ),
            )
            .await;
        }
        targets.push(t2);
    }
    if let Some(t3) = target3 {
        if ammo_type != GooseAmmoType::SplatGrenade {
            return reject_use_ammo(
                ctx,
                format!(
                    "Only **💣 Splat Grenade** can hit multiple targets. **{} {}** takes 1 target.",
                    ammo_type.emoji(),
                    ammo_type.display_name()
                ),
            )
            .await;
        }
        targets.push(t3);
    }
    targets.truncate(SPLAT_GRENADE_MAX_TARGETS);

    let mut seen_ids = std::collections::HashSet::new();
    for t in &targets {
        if t.user.id == actor_id {
            return reject_use_ammo(ctx, "You can't use Goose ammo on yourself!").await;
        }
        if t.user.bot() {
            return reject_use_ammo(ctx, "You can't target bots with Goose ammo!").await;
        }
        if !seen_ids.insert(t.user.id) {
            return reject_use_ammo(
                ctx,
                "Pick distinct targets. You listed the same member twice!",
            )
            .await;
        }

        // Prevent sniping members who cannot see this channel (fail closed on cache miss).
        let can_view = ctx
            .cache()
            .guild(serenity::GuildId::new(guild_id))
            .and_then(|g| {
                let cid = ctx.channel_id().get();
                let ch = g
                    .viewable_channels
                    .iter()
                    .find(|c| c.id.get() == cid)
                    .or_else(|| {
                        g.threads
                            .iter()
                            .find(|th| th.id.get() == cid)
                            .and_then(|th| g.viewable_channels.get(&th.parent_id))
                    })?;
                Some(
                    g.user_permissions_in(ch, t)
                        .contains(Permissions::VIEW_CHANNEL),
                )
            })
            .unwrap_or(false);
        if !can_view {
            return reject_use_ammo(
                ctx,
                format!(
                    "**{}** can't see this channel (or channel visibility couldn't be verified), so that wouldn't be fair!",
                    t.display_name()
                ),
            )
            .await;
        }

        // Fail-closed GDPR Art. 21 target check BEFORE touching arsenal stock.
        if state
            .is_privacy_restricted(guild_id, t.user.id.get(), "game_participation")
            .await
        {
            return reject_use_ammo(
                ctx,
                format!(
                    "🛡️ **{}** is not currently participating in the Tomato & Goose games.",
                    t.display_name()
                ),
            )
            .await;
        }

        let t_stats = db::tomato::get_stats(pool, scope_key, t.user.id.get()).await?;
        if t_stats.as_ref().is_some_and(|s| s.opted_out) {
            return reject_use_ammo(
                ctx,
                format!(
                    "🛡️ **{}** has opted out of the Tomato & Goose games.",
                    t.display_name()
                ),
            )
            .await;
        }
        if ammo_type.is_splat_offensive() && t_stats.as_ref().is_some_and(|s| s.basil_only) {
            return reject_use_ammo(
                ctx,
                format!(
                    "🌿 **{}** is in **Basil-Only** cozy mode (protected from splats)! Try a **✨ Golden Goose Tomato** or **🎺 The Honkinator** instead.",
                    t.display_name()
                ),
            )
            .await;
        }
    }

    // Block Goose ammo inside the waiting room or private Ask-a-Mod threads for all ammo types.
    if gcfg.approval_waiting_room_channel_id == Some(ctx.channel_id().get()) {
        return reject_use_ammo(ctx, "Goose ammo can't be fired in the waiting room.").await;
    }
    if db::ask_mod::get_inquiry_by_thread(pool, guild_id, ctx.channel_id().get())
        .await
        .ok()
        .flatten()
        .is_some()
    {
        return reject_use_ammo(
            ctx,
            "Goose ammo can't be fired inside a private Ask a Mod thread.",
        )
        .await;
    }

    // For StealthTomato, enforce caller & bot posting permissions BEFORE deferring or consuming
    // ammo so read-only channels can never be spammed.
    if ammo_type == GooseAmmoType::StealthTomato
        && let Err(reason) = check_stealth_tomato_channel_permissions(ctx, guild_id).await
    {
        return reject_use_ammo(ctx, reason).await;
    }

    // Fast read-only stock/expiry pre-check BEFORE publicly deferring so missing/expired rejections
    // remain cleanly ephemeral (`consume_ammo` still enforces stock atomically).
    if let Err(err) =
        db::goose::check_ammo_available(pool, guild_id, actor_id.get(), ammo_type, Utc::now()).await
    {
        return reject_use_ammo(ctx, err.user_message()).await;
    }

    // Defer BEFORE the atomic DB write (`consume_ammo`) so slow DB load never times out the token.
    if ammo_type == GooseAmmoType::StealthTomato {
        ctx.defer_ephemeral().await?;
    } else {
        ctx.defer().await?;
    }

    // Atomic conditional ammo consumption.
    let consumed = match db::goose::consume_ammo(
        pool,
        guild_id,
        actor_id.get(),
        ammo_type,
        Utc::now(),
    )
    .await
    {
        Ok(res) => res,
        Err(GooseError::NoAmmo(msg)) | Err(GooseError::AmmoExpired(msg)) => {
            refund_user_cooldown(ctx);
            ctx.say(msg).await?;
            return Ok(());
        }
        Err(err) => {
            refund_user_cooldown(ctx);
            warn!(user_id = actor_id.get(), error = %err, "Failed to consume Goose ammo");
            ctx.say(err.user_message()).await?;
            return Ok(());
        }
    };

    let gid = serenity::GuildId::new(guild_id);
    let actor_name = invoker_display_name(ctx).await;
    let remaining_note = match (consumed.remaining_quantity, consumed.remaining_uses) {
        (q, Some(uses)) if q > 0 => {
            let use_word = if uses == 1 { "use" } else { "uses" };
            format!(
                "🪃 Returned to your bag! **{uses} {use_word} left** on this boomerang (×{q} owned)."
            )
        }
        (q, None) if q > 0 => format!("Remaining in arsenal: **×{q}**."),
        _ => "That was your last one!".to_string(),
    };

    match ammo_type {
        GooseAmmoType::StealthTomato => {
            // Truly anonymous: post the initial public card first so failed sends never apply a
            // splat and refund the ammo preserving `original_expires_at`. Only announce `SPLATTED`
            // after `apply_splatted_status` confirms the real expiry timestamp.
            let t = &targets[0];
            let build_stealth_card = |splat_line: &str| {
                vec![container(
                    Color::from_rgb(55, 65, 81),
                    vec![
                        text("## 🥷 SPLAT from the Shadows!"),
                        divider(),
                        text(format!(
                            "A **Stealth Tomato** flew out of nowhere and nailed <@{}>, and whoever threw it vanished without a trace!{splat_line}",
                            t.user.id.get()
                        )),
                        text(
                            "-# Goose Chaos Arsenal · Wipe splats clean with `/basil` for a +5c hero bonus!",
                        ),
                    ],
                )]
            };

            let mut sent_msg = match ctx
                .channel_id()
                .send_message(
                    ctx.http(),
                    v2_channel_message(
                        build_stealth_card(""),
                        CreateAllowedMentions::new().users(vec![t.user.id]),
                    ),
                )
                .await
            {
                Ok(msg) => msg,
                Err(err) => {
                    warn!(error = %err, "Failed to post anonymous Stealth Tomato card to channel; refunding ammo");
                    if let Err(refund_err) = db::goose::refund_ammo(
                        pool,
                        guild_id,
                        actor_id.get(),
                        GooseAmmoType::StealthTomato,
                        &consumed.original_expires_at,
                        Utc::now(),
                    )
                    .await
                    {
                        warn!(
                            user_id = actor_id.get(),
                            error = %refund_err,
                            "Failed to refund Stealth Tomato after send error"
                        );
                    }
                    refund_user_cooldown(ctx);
                    let err_card = vec![container(
                        Color::RED,
                        vec![text(
                            "⚠️ Couldn't deliver your **🥷 Stealth Tomato** in this channel (missing bot permissions or Discord error). Your ammo has been refunded!",
                        )],
                    )];
                    send_v2_deferred(ctx, err_card, CreateAllowedMentions::new()).await?;
                    return Ok(());
                }
            };

            let splat_outcome_note =
                match apply_splatted_status(ctx.http(), ctx.cache(), &ctx.data(), gid, t.user.id)
                    .await
                {
                    Ok(Some(until_unix)) => {
                        let splat_line = format!(
                            "\n🍅 **{}** is now **SPLATTED** *(fades <t:{until_unix}:R> · wipe clean with `/basil`!)*",
                            t.display_name()
                        );
                        if let Err(edit_err) = sent_msg
                            .edit(
                                ctx.http(),
                                EditMessage::new()
                                    .flags(MessageFlags::IS_COMPONENTS_V2)
                                    .components(build_stealth_card(&splat_line))
                                    .allowed_mentions(CreateAllowedMentions::new()),
                            )
                            .await
                        {
                            warn!(
                                guild_id,
                                message_id = sent_msg.id.get(),
                                error = %edit_err,
                                "Failed to append confirmed SPLATTED status to Stealth Tomato card"
                            );
                        }
                        format!("🍅 Target is now **SPLATTED** *(fades <t:{until_unix}:R>)*.\n")
                    }
                    Ok(None) => {
                        "ℹ️ Your Stealth Tomato landed, though the `🍅 Splatted` status did not apply.\n"
                            .to_string()
                    }
                    Err(err) => {
                        warn!(
                            guild_id,
                            user_id = t.user.id.get(),
                            error = %err,
                            "Failed to apply splatted status for Stealth Tomato"
                        );
                        "⚠️ Your Stealth Tomato landed, though the `🍅 Splatted` status couldn't be recorded right now.\n"
                            .to_string()
                    }
                };

            let confirm = vec![container(
                Color::from_rgb(55, 65, 81),
                vec![text(format!(
                    "🥷 **Stealth Tomato launched at {}!**\nNobody knows it was you.\n{splat_outcome_note}{remaining_note}",
                    t.display_name()
                ))],
            )];
            send_v2_deferred(ctx, confirm, CreateAllowedMentions::new()).await?;
        }
        GooseAmmoType::SplatGrenade => {
            let mut hit_lines = Vec::new();
            let mut ping_users = Vec::new();
            for t in &targets {
                ping_users.push(t.user.id);
                let until =
                    apply_splatted_status(ctx.http(), ctx.cache(), &ctx.data(), gid, t.user.id)
                        .await
                        .ok()
                        .flatten();
                let tag = until
                    .map(|u| format!(" · **🍅 SPLATTED** *(fades <t:{u}:R>)*"))
                    .unwrap_or_default();
                hit_lines.push(format!("• <@{}>{tag}", t.user.id.get()));
            }
            let tip = if targets.len() < SPLAT_GRENADE_MAX_TARGETS {
                "\n-# Tip: Splat Grenades can hit up to 3 members at once using `target2` & `target3`!"
            } else {
                ""
            };
            let card = vec![container(
                Color::RED,
                vec![
                    text(format!(
                        "## 💣 {actor_name} pulled the pin on a Splat Grenade!"
                    )),
                    divider(),
                    text(format!(
                        "Tomato shrapnel everywhere!\n{}\n\n{remaining_note}{tip}",
                        hit_lines.join("\n")
                    )),
                    text("-# Friends can wipe splats clean with `/basil` for a +5c hero bonus!"),
                ],
            )];
            send_v2_deferred(ctx, card, CreateAllowedMentions::new().users(ping_users)).await?;
        }
        GooseAmmoType::BoomerangTomato => {
            let t = &targets[0];
            let until = apply_splatted_status(ctx.http(), ctx.cache(), &ctx.data(), gid, t.user.id)
                .await
                .ok()
                .flatten();
            let splat_line = until
                .map(|u| {
                    format!(
                        "\n🍅 **{}** is now **SPLATTED** *(fades <t:{u}:R> · wipe clean with `/basil`!)*",
                        t.display_name()
                    )
                })
                .unwrap_or_default();
            let card = vec![container(
                Color::ORANGE,
                vec![
                    text(format!("## 🪃 {actor_name} curved a Boomerang Tomato!")),
                    divider(),
                    text(format!(
                        "WHACK! The **Boomerang Tomato** tagged <@{}> and zipped right back through the air!{splat_line}\n\n{remaining_note}",
                        t.user.id.get()
                    )),
                ],
            )];
            send_v2_deferred(
                ctx,
                card,
                CreateAllowedMentions::new().users(vec![t.user.id]),
            )
            .await?;
        }
        GooseAmmoType::GoldenTomato => {
            let t = &targets[0];
            let actor_reward = award_goose_xp_or_coins(
                ctx.http(),
                ctx.cache(),
                &ctx.data(),
                gid,
                actor_id,
                GOLDEN_TOMATO_XP_AWARD,
                GOLDEN_TOMATO_FALLBACK_COINS,
            )
            .await
            .display_text;
            let target_reward = award_goose_xp_or_coins(
                ctx.http(),
                ctx.cache(),
                &ctx.data(),
                gid,
                t.user.id,
                GOLDEN_TOMATO_XP_AWARD,
                GOLDEN_TOMATO_FALLBACK_COINS,
            )
            .await
            .display_text;
            let card = vec![container(
                Color::GOLD,
                vec![
                    text(format!("## ✨ {actor_name} tossed a Golden Goose Tomato!")),
                    divider(),
                    text(format!(
                        "A shimmering burst of goose-blessed gold showers **{}** and <@{}>!\n\n\
                         • **{}** received {actor_reward}\n\
                         • <@{}> received {target_reward}\n\n\
                         {remaining_note}",
                        actor_name,
                        t.user.id.get(),
                        actor_name,
                        t.user.id.get()
                    )),
                ],
            )];
            send_v2_deferred(
                ctx,
                card,
                CreateAllowedMentions::new().users(vec![t.user.id]),
            )
            .await?;
        }
        GooseAmmoType::Honkinator => {
            let t = &targets[0];
            let line = render_honkinator_line(&actor_name, t.user.id.get());
            let card = vec![container(
                Color::from_rgb(245, 158, 11),
                vec![
                    text("## 🎺 THE HONKINATOR HAS SPOKEN"),
                    divider(),
                    text(format!("{line}\n\n{remaining_note}")),
                    text("-# Pure acoustic goose chaos: zero splats, maximum volume."),
                ],
            )];
            send_v2_deferred(
                ctx,
                card,
                CreateAllowedMentions::new().users(vec![t.user.id]),
            )
            .await?;
        }
    }

    Ok(())
}

/// View your current 72-hour Goose Ammo arsenal
#[poise::command(slash_command, guild_only)]
pub async fn arsenal(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ensure_goose_guild(ctx).await? else {
        return Ok(());
    };
    if !check_actor_game_privacy(ctx, guild_id).await? {
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    let now = Utc::now();
    let expiry_hrs = db::goose::get_settings(&ctx.data().pool, guild_id)
        .await
        .map(|s| s.ammo_expiry_hours.max(1))
        .unwrap_or(DEFAULT_AMMO_EXPIRY_HOURS);
    let items =
        db::goose::list_player_arsenal(&ctx.data().pool, guild_id, ctx.author().id.get(), now)
            .await?;

    let body = if items.is_empty() {
        format!(
            "Your Goose Arsenal is empty right now!\n\nFeed an active goose with `/goose feed` to join the **Goose Crew** (earning a {expiry_hrs}h ammo drop at the end of the rampage) or chat while a goose is loose for random Gift drops!"
        )
    } else {
        let mut lines = Vec::new();
        for item in &items {
            let Some(ammo) = item.parsed_ammo_type() else {
                continue;
            };
            let uses_str = item
                .remaining_uses
                .map(|u| format!(" *({u} {} left)*", if u == 1 { "use" } else { "uses" }))
                .unwrap_or_default();
            let (exp_str, soon_badge) = match parse_utc_iso(&item.expires_at) {
                Some(dt) => {
                    let hrs_left = dt.signed_duration_since(now).num_hours();
                    let badge = if hrs_left < 12 {
                        " · ⏰ **Expiring soon!**"
                    } else {
                        ""
                    };
                    (format!("<t:{}:R>", dt.timestamp()), badge)
                }
                None => (item.expires_at.clone(), ""),
            };
            lines.push(format!(
                "• **{} {}** · **×{}**{uses_str} · expires {exp_str}{soon_badge}\n  *{}*",
                ammo.emoji(),
                ammo.display_name(),
                item.quantity,
                ammo.description()
            ));
        }
        lines.join("\n")
    };

    let card = vec![container(
        Color::from_rgb(139, 92, 246),
        vec![
            text("## 🪿 Your Goose Arsenal"),
            divider(),
            text(safe_v2_text(&body, 3_400)),
            text(format!(
                "-# Fire any item with `/goose use` · Unused Goose ammo expires after {expiry_hrs} hours."
            )),
        ],
    )];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// View your personal Goose Chaos statistics in this server
#[poise::command(slash_command, guild_only)]
pub async fn me(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ensure_goose_guild(ctx).await? else {
        return Ok(());
    };
    if !check_actor_game_privacy(ctx, guild_id).await? {
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    let stats =
        db::goose::compute_player_stats(&ctx.data().pool, guild_id, ctx.author().id.get()).await?;
    let display_name = invoker_display_name(ctx).await;

    send_ephemeral_with_share(ctx, "Share in Chat", |share_btn, shared_by| {
        let mut children = vec![
            text(format!("## 🪿 {display_name}'s Goose Stats")),
            divider(),
            text(format!(
                "• 🍅 **Times Splatted:** {}\n\
                 • 🎁 **Gifts Received:** {}\n\
                 • ✨ **Blessings Received:** {}\n\
                 • 🥣 **Feedings Given:** {}\n\
                 • 🎯 **Times Crowned Nemesis:** {}\n\
                 • 🏆 **Times Crowned Champion Feeder:** {}\n\
                 • 👀 **Rampages Witnessed:** {}",
                stats.total_times_splatted,
                stats.total_gifts_received,
                stats.total_blessings_received,
                stats.total_feedings,
                stats.times_as_nemesis,
                stats.times_as_champion,
                stats.rampages_witnessed,
            )),
        ];
        if let Some(btn) = share_btn {
            children.push(divider());
            children.push(crate::bot::ui::button_row(vec![btn]));
        } else if let Some(who) = shared_by {
            children.push(text(who.to_string()));
        }
        vec![container(Color::from_rgb(139, 92, 246), children)]
    })
    .await
}

/// View the last 10 Goose rampages in this server
#[poise::command(slash_command, guild_only)]
pub async fn history(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ensure_goose_guild(ctx).await? else {
        return Ok(());
    };
    if !check_actor_game_privacy(ctx, guild_id).await? {
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    let (rampages, total) =
        db::goose::list_rampage_history(&ctx.data().pool, guild_id, 10, 0).await?;
    let scope_key = ctx.data().tomato_scope_key(guild_id).await;

    let body = if rampages.is_empty() {
        "No geese have visited this server yet. Play `/tomato`, `/basil`, or `/caprese` for a chance to summon the first one!".to_string()
    } else {
        let mut lines = Vec::new();
        for r in &rampages {
            let chaos = GooseChaosLevel::from_db_str(&r.chaos_level);
            let when = match r.ended_at.as_deref() {
                Some(ended) => parse_utc_iso(ended)
                    .map(|dt| format!("<t:{}:d>", dt.timestamp()))
                    .unwrap_or_else(|| ended.to_string()),
                None => "**LIVE NOW**".to_string(),
            };
            let mut crowns = Vec::new();
            if let Some(nid) = r.nemesis_id.and_then(from_db_id) {
                if is_goose_user_publicly_hidden(&ctx.data(), guild_id, &scope_key, nid.get()).await
                {
                    crowns.push("🎯 *Private Member*".to_string());
                } else {
                    crowns.push(format!("🎯 <@{}>", nid.get()));
                }
            }
            if let Some(cid) = r.champion_id.and_then(from_db_id) {
                if is_goose_user_publicly_hidden(&ctx.data(), guild_id, &scope_key, cid.get()).await
                {
                    crowns.push("🏆 *Private Member*".to_string());
                } else {
                    crowns.push(format!("🏆 <@{}>", cid.get()));
                }
            }
            let crown_suffix = if crowns.is_empty() {
                String::new()
            } else {
                format!(" · {}", crowns.join(" · "))
            };
            lines.push(format!(
                "{} **{}** · {when} *({} actions, {} feeds)*{crown_suffix}",
                chaos.emoji(),
                r.goose_name,
                r.total_actions,
                r.total_feedings
            ));
        }
        if total > rampages.len() as i64 {
            lines.push(format!(
                "\n*Showing latest {} of {total} rampages.*",
                rampages.len()
            ));
        }
        lines.join("\n")
    };

    send_ephemeral_with_share(ctx, "Share in Chat", |share_btn, shared_by| {
        let mut children = vec![
            text("## 🪿 Goose Rampage History"),
            divider(),
            text(safe_v2_text(&body, 3_500)),
        ];
        if let Some(btn) = share_btn {
            children.push(divider());
            children.push(crate::bot::ui::button_row(vec![btn]));
        } else if let Some(who) = shared_by {
            children.push(text(who.to_string()));
        }
        vec![container(Color::from_rgb(139, 92, 246), children)]
    })
    .await
}

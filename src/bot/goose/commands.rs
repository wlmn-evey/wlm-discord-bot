use chrono::Utc;
use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, Member, Permissions};
use tracing::warn;

use crate::bot::busy::send_ephemeral_with_share;
use crate::bot::moderation::invoker_display_name;
use crate::bot::tomato_game::apply_splatted_status;
use crate::bot::ui::{
    container, divider, safe_v2_text, send_v2_deferred, text, v2_channel_message,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::goose::{
    GOLDEN_TOMATO_FALLBACK_COINS, GOLDEN_TOMATO_XP_AWARD, GooseAmmoType, GooseChaosLevel,
    GooseError, SPLAT_GRENADE_MAX_TARGETS, format_duration_minutes, parse_utc_iso,
};
use crate::serde_snowflake::from_db_id;

use super::effects::{
    award_goose_xp_or_coins, chaos_color, post_watch_thread_update, render_chaos_progress_line,
    render_honkinator_line, render_status_card,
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
    if let Some(expected) = ctx.data().config.guild_id
        && expected != guild_id.get()
    {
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

async fn check_actor_game_privacy(ctx: BotContext<'_>) -> Result<bool, BotError> {
    let uid = ctx.author().id.get();
    if db::privacy::is_restricted_fail_closed(&ctx.data().pool, uid, "game_participation").await {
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
            .map(|u| format!(" · {u} uses left"))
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

/// Wild Goose Chaos Events — check status, feed the goose, fire 72h special ammo, and view stats
#[poise::command(
    slash_command,
    guild_only,
    subcommands("status", "feed", "use_ammo", "arsenal", "me", "history", "info")
)]
pub async fn goose(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Learn how Goose Chaos Events, chaos tiers, and 72-hour special ammo work
#[poise::command(slash_command)]
pub async fn info(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;

    let body = "\
        A mischievous royal goose occasionally waddles into the server during Tomato Game play (**`/tomato`**, **`/basil`**, or **`/caprese`**) and unleashes 2–6 hours of collaborative chaos!\n\n\
        **What You Can Do**\n\
        • `/goose status` · See the active goose, chaos progress, countdown, and Watch Thread\n\
        • `/goose feed` · Feed the goose (5m cooldown) to extend its stay, escalate chaos, and join the **Goose Crew**\n\
        • `/goose use` · Fire 72-hour Goose Ammo earned from rampages\n\
        • `/goose arsenal` · Check your current special ammo stash and expiry timers\n\
        • `/goose me` · View your personal Goose stats, Nemesis count, and Champion crowns\n\
        • `/goose history` · Browse past server rampages\n\n\
        **Chaos Levels** *(Feeding is collaborative!)*\n\
        🪿 **Normal** (0–2 feeds) → ⚡ **Energized** (3–7) → 🔥 **Rampage** (8–14) → ✨ **LEGENDARY** (15+)\n\
        At **✨ LEGENDARY**, the goose becomes *more generous* (35% Gifts · 30% Blessings · 30% Splats · 5% Honks)!\n\n\
        **72-Hour Goose Ammo Types**\n\
        • 💣 **Splat Grenade** · Splats up to 3 targets at once (`target`, `target2`, `target3`)\n\
        • ✨ **Golden Goose Tomato** · Awards **+10 XP** to both thrower and target\n\
        • 🪃 **Boomerang Tomato** · Reusable up to 3 throws\n\
        • 🥷 **Stealth Tomato** · Truly anonymous channel splat\n\
        • 🎺 **The Honkinator** · Unleashes a loud cosmetic HONK at someone\n\n\
        **Cozy & Privacy Protections**\n\
        • **🌿 Basil-Only** players are shielded from Goose splats and offensive ammo while staying eligible for Gifts, Blessings, and Honks.\n\
        • Members opted out via `/privacy opt-out` (`game_participation`) are fully excluded.";

    let card = vec![container(
        Color::from_rgb(139, 92, 246),
        vec![
            text("## 🪿 What Is the Goose Chaos Event?"),
            divider(),
            text(safe_v2_text(body, 3_600)),
            text(
                "-# When a rampage ends, The Goose Gazette crowns the server's Nemesis & Champion Feeder and drops 72h ammo to the Goose Crew!",
            ),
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
    if !check_actor_game_privacy(ctx).await? {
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
        Some(rampage) => {
            ctx.defer().await?;
            let card = render_status_card(&rampage);
            send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        }
        None => {
            ctx.defer_ephemeral().await?;
            let pct = (settings.spawn_chance * 100.0).clamp(0.0, 100.0);
            let card = vec![container(
                Color::from_rgb(139, 92, 246),
                vec![
                    text("## 🪿 All Clear — No Goose Active"),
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

/// Feed the active goose to extend its rampage, escalate chaos, and join the Goose Crew
#[poise::command(slash_command, guild_only)]
pub async fn feed(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ensure_goose_guild(ctx).await? else {
        return Ok(());
    };
    if !check_actor_game_privacy(ctx).await? {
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

    let outcome = match db::goose::feed_goose(
        &ctx.data().pool,
        guild_id,
        ctx.author().id.get(),
        Some(ctx.channel_id().get()),
        &settings,
        Utc::now(),
    )
    .await
    {
        Ok(o) => o,
        Err(GooseError::Cooldown { ready_unix, .. }) => {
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
        Err(GooseError::NotFound(msg)) | Err(GooseError::Disabled(msg)) => {
            ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
                .await?;
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };

    ctx.defer().await?;

    let feeder_name = invoker_display_name(ctx).await;
    let expires_ts = parse_utc_iso(&outcome.new_expires_at)
        .map(|dt| format!("<t:{}:R>", dt.timestamp()))
        .unwrap_or_else(|| outcome.new_expires_at.clone());
    let ext_line = if outcome.capped_at_max && outcome.actual_added_minutes == 0 {
        "⏱️ Rampage is already at its maximum duration cap!".to_string()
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
            text(
                "-# You're on the Goose Crew for this rampage and will earn a 72h special ammo drop when the goose departs!",
            ),
        ],
    )];

    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;

    // Announce chaos tier-up in the Goose Watch thread if we aren't already inside it.
    if outcome.escalated && outcome.watch_thread_id != Some(ctx.channel_id().get() as i64) {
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
    ammo: String,
    #[description = "Primary target member"] target: Member,
    #[description = "Optional 2nd target (Splat Grenade only)"] target2: Option<Member>,
    #[description = "Optional 3rd target (Splat Grenade only)"] target3: Option<Member>,
) -> Result<(), BotError> {
    let Some(guild_id) = ensure_goose_guild(ctx).await? else {
        return Ok(());
    };
    if !check_actor_game_privacy(ctx).await? {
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

    let Some(ammo_type) = GooseAmmoType::from_str_key(&ammo) else {
        let valid = GooseAmmoType::ALL
            .iter()
            .map(|a| format!("`{}` ({})", a.as_str(), a.display_name()))
            .collect::<Vec<_>>()
            .join(", ");
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "I don't recognize `{ammo}`. Valid ammo types: {valid}."
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let actor_id = ctx.author().id;
    let pool = &ctx.data().pool;

    // Actor Tomato opt-out check (cozy Basil-Only players CAN still use Golden Goose Tomato & Honkinator).
    let actor_tomato = db::tomato::get_stats(pool, actor_id.get()).await?;
    if actor_tomato.as_ref().is_some_and(|s| s.opted_out) {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "You're opted out of Tomato/Goose games. Run `/tomato-optout` to opt back in.",
                )
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if ammo_type.is_splat_offensive() && actor_tomato.as_ref().is_some_and(|s| s.basil_only) {
        ctx.send(
            poise::CreateReply::default()
                .content("🌿 You're in **Basil-Only** cozy mode (no splats)! You can still fire **✨ Golden Goose Tomatoes** and **🎺 The Honkinator**, or switch play mode via `/tomato-optout`.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    // Collect & validate target list.
    let mut targets: Vec<Member> = vec![target];
    if let Some(t2) = target2 {
        if ammo_type != GooseAmmoType::SplatGrenade {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "Only **💣 Splat Grenade** can hit multiple targets — **{} {}** takes 1 target.",
                        ammo_type.emoji(),
                        ammo_type.display_name()
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
        targets.push(t2);
    }
    if let Some(t3) = target3 {
        if ammo_type != GooseAmmoType::SplatGrenade {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "Only **💣 Splat Grenade** can hit multiple targets — **{} {}** takes 1 target.",
                        ammo_type.emoji(),
                        ammo_type.display_name()
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
        targets.push(t3);
    }
    targets.truncate(SPLAT_GRENADE_MAX_TARGETS);

    let mut seen_ids = std::collections::HashSet::new();
    for t in &targets {
        if t.user.id == actor_id {
            ctx.send(
                poise::CreateReply::default()
                    .content("You can't use Goose ammo on yourself!")
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
        if t.user.bot() {
            ctx.send(
                poise::CreateReply::default()
                    .content("You can't target bots with Goose ammo!")
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
        if !seen_ids.insert(t.user.id) {
            ctx.send(
                poise::CreateReply::default()
                    .content("Pick distinct targets — you listed the same member twice!")
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }

        // Prevent sniping members who cannot see this channel.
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
            .unwrap_or(true);
        if !can_view {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "**{}** can't see this channel, so that wouldn't be fair!",
                        t.display_name()
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }

        // Fail-closed GDPR Art. 21 target check BEFORE touching arsenal stock.
        if db::privacy::is_restricted_fail_closed(pool, t.user.id.get(), "game_participation").await
        {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "🛡️ **{}** has opted out of game participation via privacy settings.",
                        t.display_name()
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }

        let t_stats = db::tomato::get_stats(pool, t.user.id.get()).await?;
        if t_stats.as_ref().is_some_and(|s| s.opted_out) {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "🛡️ **{}** has opted out of the Tomato & Goose games.",
                        t.display_name()
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
        if ammo_type.is_splat_offensive() && t_stats.as_ref().is_some_and(|s| s.basil_only) {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "🌿 **{}** is in **Basil-Only** cozy mode (protected from splats)! Try a **✨ Golden Goose Tomato** or **🎺 The Honkinator** instead.",
                        t.display_name()
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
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
            ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
                .await?;
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };

    let gid = serenity::GuildId::new(guild_id);
    let actor_name = invoker_display_name(ctx).await;
    let remaining_note = match (consumed.remaining_quantity, consumed.remaining_uses) {
        (q, Some(uses)) if q > 0 => {
            format!("🪃 Returned to your bag! **{uses} uses left** on this boomerang (×{q} owned).")
        }
        (q, None) if q > 0 => format!("Remaining in arsenal: **×{q}**."),
        _ => "That was your last one!".to_string(),
    };

    match ammo_type {
        GooseAmmoType::StealthTomato => {
            // Truly anonymous: ephemeral confirmation to thrower + anonymous public channel card.
            ctx.defer_ephemeral().await?;
            let t = &targets[0];
            let splat_until =
                apply_splatted_status(ctx.http(), ctx.cache(), &ctx.data(), gid, t.user.id).await;
            let splat_line = splat_until
                .map(|until| {
                    format!(
                        "\n🍅 **{}** is now **SPLATTED** *(fades <t:{until}:R> · wipe clean with `/basil`!)*",
                        t.display_name()
                    )
                })
                .unwrap_or_default();

            let public_card = vec![container(
                Color::from_rgb(55, 65, 81),
                vec![
                    text("## 🥷 SPLAT from the Shadows!"),
                    divider(),
                    text(format!(
                        "A **Stealth Tomato** flew out of nowhere and nailed <@{}> — whoever threw it vanished without a trace!{splat_line}",
                        t.user.id.get()
                    )),
                    text(
                        "-# Goose Chaos Arsenal · Wipe splats clean with `/basil` for a +5c hero bonus!",
                    ),
                ],
            )];
            if let Err(err) = ctx
                .channel_id()
                .send_message(
                    ctx.http(),
                    v2_channel_message(
                        public_card,
                        CreateAllowedMentions::new().users(vec![t.user.id]),
                    ),
                )
                .await
            {
                warn!(error = %err, "Failed to post anonymous Stealth Tomato card to channel");
            }

            let confirm = vec![container(
                Color::from_rgb(55, 65, 81),
                vec![text(format!(
                    "🥷 **Stealth Tomato launched at {}!**\nNobody knows it was you.\n{remaining_note}",
                    t.display_name()
                ))],
            )];
            send_v2_deferred(ctx, confirm, CreateAllowedMentions::new()).await?;
        }
        GooseAmmoType::SplatGrenade => {
            ctx.defer().await?;
            let mut hit_lines = Vec::new();
            let mut ping_users = Vec::new();
            for t in &targets {
                ping_users.push(t.user.id);
                let until =
                    apply_splatted_status(ctx.http(), ctx.cache(), &ctx.data(), gid, t.user.id)
                        .await;
                let tag = until
                    .map(|u| format!(" — **🍅 SPLATTED** *(fades <t:{u}:R>)*"))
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
            ctx.defer().await?;
            let t = &targets[0];
            let until =
                apply_splatted_status(ctx.http(), ctx.cache(), &ctx.data(), gid, t.user.id).await;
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
            ctx.defer().await?;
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
            .await;
            let target_reward = award_goose_xp_or_coins(
                ctx.http(),
                ctx.cache(),
                &ctx.data(),
                gid,
                t.user.id,
                GOLDEN_TOMATO_XP_AWARD,
                GOLDEN_TOMATO_FALLBACK_COINS,
            )
            .await;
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
            ctx.defer().await?;
            let t = &targets[0];
            let line = render_honkinator_line(&actor_name, t.user.id.get());
            let card = vec![container(
                Color::from_rgb(245, 158, 11),
                vec![
                    text("## 🎺 THE HONKINATOR HAS SPOKEN"),
                    divider(),
                    text(format!("{line}\n\n{remaining_note}")),
                    text("-# Pure acoustic goose chaos — zero splats, maximum volume."),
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
    if !check_actor_game_privacy(ctx).await? {
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    let now = Utc::now();
    let items =
        db::goose::list_player_arsenal(&ctx.data().pool, guild_id, ctx.author().id.get(), now)
            .await?;

    let body = if items.is_empty() {
        "Your Goose Arsenal is empty right now!\n\nFeed an active goose with `/goose feed` to join the **Goose Crew** (earning a 72h ammo drop at the end of the rampage) or chat while a goose is loose for random Gift drops!".to_string()
    } else {
        let mut lines = Vec::new();
        for item in &items {
            let Some(ammo) = item.parsed_ammo_type() else {
                continue;
            };
            let uses_str = item
                .remaining_uses
                .map(|u| format!(" *({u} uses left)*"))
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
                "• **{} {}** — **×{}**{uses_str} · expires {exp_str}{soon_badge}\n  *{}*",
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
            text("-# Fire any item with `/goose use` · Unused Goose ammo expires after 72 hours."),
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
    if !check_actor_game_privacy(ctx).await? {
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
            children.push(text(format!("-# Shared by {who}")));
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
    if !check_actor_game_privacy(ctx).await? {
        return Ok(());
    }

    ctx.defer().await?;
    let (rampages, total) =
        db::goose::list_rampage_history(&ctx.data().pool, guild_id, 10, 0).await?;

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
                crowns.push(format!("🎯 <@{}>", nid.get()));
            }
            if let Some(cid) = r.champion_id.and_then(from_db_id) {
                crowns.push(format!("🏆 <@{}>", cid.get()));
            }
            let crown_suffix = if crowns.is_empty() {
                String::new()
            } else {
                format!(" · {}", crowns.join(" · "))
            };
            lines.push(format!(
                "{} **{}** — {when} *({} actions, {} feeds)*{crown_suffix}",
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

    let card = vec![container(
        Color::from_rgb(139, 92, 246),
        vec![
            text("## 🪿 Goose Rampage History"),
            divider(),
            text(safe_v2_text(&body, 3_500)),
        ],
    )];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

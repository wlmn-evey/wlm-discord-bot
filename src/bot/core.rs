use std::time::Duration;

use chrono::Utc;
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateButton,
    GuildId, OnlineStatus,
};
use tracing::warn;

use crate::bot::busy::send_ephemeral_with_share;
use crate::bot::ui::{
    button_row, container, divider, edit_v2_deferred, safe_v2_text, section_thumb,
    send_v2_deferred, spawn_ephemeral_click_notice, text, update_v2_component,
};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db::admin_audit::{AuditCategory, AuditTargetType};

pub use crate::bot::help::help;

/// Refresh global slash commands and clear stale guild-scoped duplicates (Owner only)
#[poise::command(
    slash_command,
    owners_only,
    default_member_permissions = "ADMINISTRATOR"
)]
pub async fn sync(
    ctx: BotContext<'_>,
    #[description = "Preview differences against live Discord commands without making any changes"]
    dry_run: Option<bool>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let commands = &ctx.framework().options().commands;

    if dry_run == Some(true) {
        let live_commands = ctx.http().get_global_commands().await?;
        let compiled = crate::bot::command_diff::specs_from_poise_commands(commands);
        let live = crate::bot::command_diff::specs_from_live_commands(&live_commands);
        let report = crate::bot::command_diff::diff_command_specs(&compiled, &live);
        let card = crate::bot::command_diff::render_diff_v2_card(&report);
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    poise::builtins::register_globally(ctx.http(), commands).await?;

    // Clear any legacy/stale guild-scoped commands across all active guilds so Discord never shows
    // duplicate slash commands alongside global registrations.
    let mut clear_ids = ctx.data().active_guild_ids().await;
    if let Some(g) = ctx.guild_id()
        && !clear_ids.contains(&g.get())
    {
        clear_ids.push(g.get());
    }
    if let Some(env_gid) = ctx.data().config.guild_id
        && !clear_ids.contains(&env_gid)
    {
        clear_ids.push(env_gid);
    }
    let mut cleared_ok = 0usize;
    let mut clear_failed = Vec::new();
    for gid in clear_ids {
        match GuildId::new(gid).set_commands(ctx.http(), &[]).await {
            Ok(_) => cleared_ok += 1,
            Err(err) => {
                warn!(
                    guild_id = gid,
                    error = %err,
                    "Failed to clear stale guild-scoped slash commands during /sync"
                );
                clear_failed.push(gid);
            }
        }
    }

    if let Some(guild_id) = ctx.guild_id() {
        let gid = guild_id.get();
        let detail = if clear_failed.is_empty() {
            format!(
                "Synced {} global commands via /sync (cleared guild duplicates on {cleared_ok} server(s))",
                commands.len()
            )
        } else {
            format!(
                "Synced {} global commands via /sync (cleared {cleared_ok} server(s); {} guild clear(s) failed)",
                commands.len(),
                clear_failed.len()
            )
        };
        if let Err(err) = crate::db::moderation::record_action(
            &ctx.data().pool,
            gid,
            "config_updated",
            None,
            Some(ctx.channel_id().get()),
            ctx.author().id.get(),
            &detail,
        )
        .await
        {
            warn!(guild_id = gid, error = %err, "Failed to record /sync audit action");
        }
        let _ = crate::db::admin_audit::record(
            &ctx.data().pool,
            audit_entry(
                ctx,
                gid,
                AuditCategory::Config,
                "config.commands_synced",
                &detail,
            )
            .target(AuditTargetType::Guild, gid.to_string(), "Slash Commands")
            .details(serde_json::json!({
                "commands_count": commands.len(),
                "cleared_ok": cleared_ok,
                "clear_failed_count": clear_failed.len(),
            })),
        )
        .await;
        let scope_summary = if clear_failed.is_empty() {
            format!("Global (cleared stale duplicates on {cleared_ok} server(s))")
        } else {
            format!(
                "Global (cleared {cleared_ok} server(s); {} guild clear(s) failed — check logs)",
                clear_failed.len()
            )
        };
        let card = crate::bot::moderation::ModLogCard::new(
            "🔄 Commands Synced",
            if clear_failed.is_empty() {
                Color::from_rgb(59, 130, 246)
            } else {
                Color::ORANGE
            },
        )
        .field("Owner", format!("<@{}>", ctx.author().id.get()))
        .field("Scope", scope_summary)
        .field("Commands", commands.len().to_string());
        crate::bot::moderation::send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, card).await;
    }

    let reply = if clear_failed.is_empty() {
        format!(
            "✅ Synced **{}** global commands across all servers and cleared stale guild duplicates on **{cleared_ok}** server(s).",
            commands.len()
        )
    } else {
        format!(
            "⚠️ Synced **{}** global commands, cleared guild duplicates on **{cleared_ok}** server(s), but clearing stale guild commands failed on **{}** server(s) (see bot logs for details).",
            commands.len(),
            clear_failed.len()
        )
    };
    ctx.say(reply).await?;
    Ok(())
}

/// Check if the bot is awake and see its ping
#[poise::command(slash_command)]
pub async fn ping(ctx: BotContext<'_>) -> Result<(), BotError> {
    let msg = match ctx.ping() {
        None => "🏓 Pong! Still warming up, try again in a few seconds for ping.".to_string(),
        Some(latency) if latency.is_zero() => "🏓 Pong! Latency: <1ms".to_string(),
        Some(latency) => format!("🏓 Pong! Latency: {}ms", latency.as_millis()),
    };
    ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
        .await?;
    Ok(())
}

/// See bot version, uptime, and what's running
#[poise::command(slash_command)]
pub async fn about(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;

    let state = ctx.data();
    let started_at = state.runtime.read().await.started_at;
    let uptime = Utc::now().signed_duration_since(started_at);

    let days = uptime.num_days();
    let hours = uptime.num_hours() % 24;
    let minutes = uptime.num_minutes() % 60;
    let seconds = uptime.num_seconds() % 60;
    let uptime_str = if days == 0 && hours == 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{days}d {hours}h {minutes}m")
    };
    let gid_opt = ctx.guild_id().map(|g| g.get());
    let (bot_name, bot_avatar, org_name) = match gid_opt {
        Some(gid) => {
            let ident = state.resolve_bot_guild_identity(gid).await;
            let gcfg = state.guild_config(gid).await;
            let org = gcfg.effective_organization_name(&state.config);
            (
                ident.bot_display_name,
                ident
                    .bot_avatar_url
                    .unwrap_or_else(|| ctx.cache().current_user().face()),
                Some(org),
            )
        }
        None => (
            crate::config::DEFAULT_BOT_NAME.to_string(),
            ctx.cache().current_user().face(),
            state.config.default_organization_name.clone(),
        ),
    };
    let subtitle = match org_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != crate::config::DEFAULT_ORGANIZATION_NAME)
    {
        Some(org) => format!("Community bot for {org}."),
        None => "Community onboarding, moderation, and engagement bot.".to_string(),
    };

    let card = vec![container(
        Color::BLUE,
        vec![
            section_thumb(
                vec![
                    format!("## 🤖 {bot_name}"),
                    subtitle,
                    format!(
                        "**Version:** `{}` · **Uptime:** `{uptime_str}`",
                        env!("CARGO_PKG_VERSION")
                    ),
                ],
                bot_avatar,
                Some("Bot avatar".into()),
            ),
            divider(),
            text(
                "**What's Running**\nCore · Pronouns & Approval · Welcome Wagon · Moderation, Appeals & Automod · Q&A, Suggestions & Ask a Mod · Levels · SAM · Tomato & Goose Games · Donations & Privacy",
            ),
            text("-# Run `/help` anytime to browse all commands."),
        ],
    )];

    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// See stats and details for this server
#[poise::command(slash_command, guild_only)]
pub async fn serverinfo(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        ctx.send(
            poise::CreateReply::default()
                .content("You can only use this command inside a server.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let snapshot = ctx.cache().guild(guild_id).map(|guild| {
        let mut online = 0usize;
        let mut idle = 0usize;
        let mut dnd = 0usize;

        for presence in guild.presences.iter() {
            match presence.status {
                OnlineStatus::Online => online += 1,
                OnlineStatus::Idle => idle += 1,
                OnlineStatus::DoNotDisturb => dnd += 1,
                _ => {}
            }
        }
        let member_count = u64::from(guild.member_count.get());
        let offline = (member_count as usize).saturating_sub(online + idle + dnd);

        let mut text_channels = 0usize;
        let mut voice_channels = 0usize;
        let mut forum_channels = 0usize;
        let mut categories = 0usize;
        for ch in guild.viewable_channels.iter() {
            match ch.base.kind {
                serenity::ChannelType::Text | serenity::ChannelType::News => text_channels += 1,
                serenity::ChannelType::Voice | serenity::ChannelType::Stage => voice_channels += 1,
                serenity::ChannelType::Forum => forum_channels += 1,
                serenity::ChannelType::Category => categories += 1,
                _ => {}
            }
        }
        let active_threads = guild.threads.len();

        let created_dt =
            chrono::DateTime::from_timestamp(guild_id.created_at().unix_timestamp(), 0)
                .unwrap_or_else(Utc::now);
        let created_at = created_dt.format("%B %d, %Y").to_string();
        let days_old = Utc::now()
            .signed_duration_since(created_dt)
            .num_days()
            .max(0);

        let features: Vec<String> = guild
            .features
            .iter()
            .map(|f| {
                f.replace('_', " ")
                    .split_whitespace()
                    .map(title_case_word)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();

        (
            guild.name.to_string(),
            guild.icon_url(),
            guild.owner_id,
            member_count,
            online,
            idle,
            dnd,
            offline,
            text_channels,
            voice_channels,
            forum_channels,
            active_threads,
            categories,
            created_at,
            days_old,
            features,
            guild.premium_tier,
            guild
                .premium_subscription_count
                .map(|n| n.get())
                .unwrap_or(0),
        )
    });

    let Some((
        name,
        icon_url,
        owner_id,
        member_count,
        online,
        idle,
        dnd,
        offline,
        text_channels,
        voice_channels,
        forum_channels,
        active_threads,
        categories,
        created_at,
        days_old,
        features,
        premium_tier,
        boost_count,
    )) = snapshot
    else {
        ctx.send(
            poise::CreateReply::default()
                .content("I'm still loading this server's info. Try again in a moment!")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let day_word = if days_old == 1 { "day" } else { "days" };
    let header_lines = vec![
        format!("## 🏠 {name}"),
        format!("Created on {created_at} ({days_old} {day_word} ago)"),
        format!(
            "**Owner:** <@{}> · **Members:** 👥 {member_count}",
            owner_id.get()
        ),
    ];
    let online_line = format!(
        "**Online Status**\n🟢 {online} online · 🟠 {idle} idle · 🔴 {dnd} DND · ⚪ {offline} offline"
    );
    let channels_line = format!(
        "**Channels**\n📝 {text_channels} text · 🎙️ {voice_channels} voice · 💬 {forum_channels} forums · 🧵 {active_threads} threads · 📂 {categories} categories"
    );
    let tier_num = match premium_tier {
        serenity::PremiumTier::Tier1 => 1u8,
        serenity::PremiumTier::Tier2 => 2,
        serenity::PremiumTier::Tier3 => 3,
        _ => 0,
    };
    let boost_line = (tier_num > 0).then(|| {
        let boost_word = if boost_count == 1 { "boost" } else { "boosts" };
        format!("**Server Boost**\n🚀 Level {tier_num} with {boost_count} {boost_word}")
    });
    let features_line = (!features.is_empty())
        .then(|| format!("**Features**\n{}", safe_v2_text(&features.join(", "), 900)));

    send_ephemeral_with_share(ctx, "Share in Chat", |share_btn, shared_by| {
        let mut children = vec![match &icon_url {
            Some(url) => section_thumb(
                header_lines.clone(),
                url.clone(),
                Some("Server icon".into()),
            ),
            None => text(header_lines.join("\n")),
        }];
        children.push(divider());
        children.push(text(online_line.clone()));
        children.push(text(channels_line.clone()));
        if let Some(ref line) = boost_line {
            children.push(text(line.clone()));
        }
        if let Some(ref line) = features_line {
            children.push(text(line.clone()));
        }
        if let Some(footer) = shared_by {
            children.push(text(footer.to_string()));
        }
        if let Some(btn) = share_btn {
            children.push(divider());
            children.push(button_row(vec![btn]));
        }
        vec![container(Color::BLUE, children)]
    })
    .await?;
    Ok(())
}

/// Shut down the bot and dashboard cleanly (Owner only)
#[poise::command(
    slash_command,
    owners_only,
    default_member_permissions = "ADMINISTRATOR"
)]
pub async fn shutdown(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let state = ctx.data();
    let caller_id = ctx.author().id;
    let inv_id = ctx.id();
    let confirm_id = format!("shutdown_confirm_{inv_id}");
    let cancel_id = format!("shutdown_cancel_{inv_id}");

    let prompt_card = vec![container(
        Color::RED,
        vec![
            text("### ⚠️ Confirm Bot & Dashboard Shutdown"),
            divider(),
            text(
                "This will **immediately stop the Discord bot and Staff Dashboard** across all connected servers until the process is restarted.\n\n\
                 -# Confirmation expires in 30 seconds.",
            ),
            divider(),
            button_row(vec![
                CreateButton::new(confirm_id.clone())
                    .label("Confirm Shutdown")
                    .style(ButtonStyle::Danger),
                CreateButton::new(cancel_id.clone())
                    .label("Cancel")
                    .style(ButtonStyle::Secondary),
            ]),
        ],
    )];
    send_v2_deferred(ctx, prompt_card, CreateAllowedMentions::new()).await?;

    let c_id = confirm_id.clone();
    let x_id = cancel_id.clone();
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let id = i.data.custom_id.as_str();
            id == c_id || id == x_id
        })
        .timeout(Duration::from_secs(30))
        .stream();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let confirmed_comp = loop {
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => None,
            res = tokio::time::timeout_at(deadline, stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break None;
        };
        if comp.user.id != caller_id || !state.config.is_bot_owner(comp.user.id.get()) {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Only the bot owner who ran `/shutdown` can confirm this.",
            );
            continue;
        }
        if comp.data.custom_id.as_str() == cancel_id {
            let cancelled = vec![container(
                Color::DARK_GREY,
                vec![text(
                    "✅ Shutdown cancelled — bot and dashboard remain running.",
                )],
            )];
            let _ = update_v2_component(ctx.http(), &comp, cancelled, CreateAllowedMentions::new())
                .await;
            return Ok(());
        }
        break Some(comp);
    };

    let Some(comp) = confirmed_comp else {
        let expired = vec![container(
            Color::DARK_GREY,
            vec![text(
                "⏱️ Shutdown confirmation timed out — bot and dashboard remain running.",
            )],
        )];
        edit_v2_deferred(ctx, expired, CreateAllowedMentions::new()).await;
        return Ok(());
    };

    let stopping = vec![container(
        Color::DARK_GREY,
        vec![text("👋 Shutting down bot and dashboard cleanly...")],
    )];
    let _ = update_v2_component(ctx.http(), &comp, stopping, CreateAllowedMentions::new()).await;

    let audit_guild_id = match ctx.guild_id() {
        Some(g) => Some(g.get()),
        None => state.primary_guild_id().await,
    };
    let _ = crate::db::admin_audit::record(
        &state.pool,
        audit_entry(
            ctx,
            0,
            AuditCategory::Owner,
            "owner.bot_shutdown",
            "Initiated clean bot and dashboard shutdown via /shutdown",
        )
        .target(AuditTargetType::Guild, "global", "Bot & Dashboard")
        .details(serde_json::json!({
            "origin_guild_id": audit_guild_id.map(|g| g.to_string()),
        })),
    )
    .await;
    if let Some(guild_id) = audit_guild_id {
        if let Err(err) = crate::db::moderation::record_action(
            &state.pool,
            guild_id,
            "config_updated",
            None,
            Some(ctx.channel_id().get()),
            caller_id.get(),
            "Initiated clean bot and dashboard shutdown via /shutdown",
        )
        .await
        {
            warn!(guild_id, error = %err, "Failed to record /shutdown audit action");
        }
        let card = crate::bot::moderation::ModLogCard::new("🛑 Bot Shutdown", Color::DARK_GREY)
            .field("Initiated By", format!("<@{}>", caller_id.get()))
            .block("Details", "Clean shutdown confirmed via /shutdown.");
        crate::bot::moderation::send_mod_log_v2(ctx.http(), &state, GuildId::new(guild_id), card)
            .await;
    }
    state.shutdown.cancel();
    Ok(())
}

fn title_case_word(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase(),
    }
}

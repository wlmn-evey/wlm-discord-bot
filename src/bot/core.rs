use chrono::Utc;
use poise::serenity_prelude as serenity;
use serenity::{Color, CreateEmbed, CreateEmbedFooter, GuildId, OnlineStatus};

use crate::bot::{BotContext, BotError};
use crate::serde_snowflake::truncate_chars;

/// Browse all available bot commands grouped by category.
#[poise::command(slash_command)]
pub async fn help(
    ctx: BotContext<'_>,
    #[description = "Optional command name to inspect in detail"]
    #[max_length = 64]
    command: Option<String>,
) -> Result<(), BotError> {
    if let Some(cmd_name) = command {
        let needle = cmd_name.trim().trim_start_matches('/').to_lowercase();
        let found = ctx
            .framework()
            .options()
            .commands
            .iter()
            .find(|c| c.name.to_lowercase() == needle);

        let Some(cmd) = found else {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "No command found matching `/{needle}`. Use `/help` to list all commands."
                    ))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        };

        let mut embed = CreateEmbed::new()
            .title(format!("/{}", cmd.name))
            .description(
                cmd.description
                    .as_deref()
                    .unwrap_or("No description available."),
            )
            .color(Color::BLUE);

        if !cmd.parameters.is_empty() {
            let params = cmd
                .parameters
                .iter()
                .map(|p| {
                    let req = if p.required { "required" } else { "optional" };
                    let desc = p.description.as_deref().unwrap_or("");
                    format!("• `{}` ({req}) — {desc}", p.name)
                })
                .collect::<Vec<_>>()
                .join("\n");
            embed = embed.field("Parameters", params, false);
        }

        if !cmd.subcommands.is_empty() {
            let subs = cmd
                .subcommands
                .iter()
                .map(|s| {
                    format!(
                        "• `/{} {}` — {}",
                        cmd.name,
                        s.name,
                        s.description.as_deref().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            embed = embed.field("Subcommands", subs, false);
        }

        ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
            .await?;
        return Ok(());
    }

    let embed = CreateEmbed::new()
        .title("WLM Network Bot — Command Guide")
        .description("Use `/help command:<name>` for details on any command.")
        .color(Color::BLUE)
        .field(
            "🧭 Core & Profile",
            "`/ping` · `/about` · `/serverinfo` · `/pronouns` · `/help`",
            false,
        )
        .field(
            "✨ Levels & XP",
            "`/rank` · `/leaderboard`",
            false,
        )
        .field(
            "🍅 Tomato Game",
            "`/claim` · `/daily` · `/balance` · `/lootbox` · `/inventory` · `/tomato` · `/tomatostats` · `/give` · `/tomatoleaderboard`",
            false,
        )
        .field(
            "👋 Welcome Wagon (Staff)",
            "`/newmembers` · `/graduate` · `/setup-waiting-room`",
            false,
        )
        .field(
            "🛡️ Moderation & Flags (Staff)",
            "`/yellow` · `/red` · `/flags` · `/resolve-flag` · `/warn` · `/warnings` · `/timeout` · `/kick` · `/ban` · `/note` · `/notes`",
            false,
        )
        .field(
            "⚙️ Owner Operations",
            "`/sam-update` · `/sync` · `/shutdown`",
            false,
        )
        .footer(CreateEmbedFooter::new("WLM Network Bot (Rust)"));

    ctx.send(poise::CreateReply::default().embed(embed).ephemeral(true))
        .await?;
    Ok(())
}

/// Re-register guild slash commands on demand (Bot owner only).
#[poise::command(slash_command, owners_only)]
pub async fn sync(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let commands = &ctx.framework().options().commands;
    if let Some(guild_id) = ctx.data().config.guild_id {
        poise::builtins::register_in_guild(ctx.http(), commands, GuildId::new(guild_id)).await?;
        ctx.say(format!(
            "✅ Synced **{}** slash commands to guild `{guild_id}`.",
            commands.len()
        ))
        .await?;
    } else {
        poise::builtins::register_globally(ctx.http(), commands).await?;
        ctx.say(format!(
            "✅ Synced **{}** slash commands globally.",
            commands.len()
        ))
        .await?;
    }
    Ok(())
}

/// Check the bot's gateway responsiveness.
#[poise::command(slash_command)]
pub async fn ping(ctx: BotContext<'_>) -> Result<(), BotError> {
    let latency = ctx.ping().await;
    let ms = latency.as_millis();
    ctx.say(format!("🏓 Pong! Latency: {ms}ms")).await?;
    Ok(())
}

/// Show information and runtime status for the WLM Network bot.
#[poise::command(slash_command)]
pub async fn about(ctx: BotContext<'_>) -> Result<(), BotError> {
    let state = ctx.data();
    let started_at = state.runtime.read().await.started_at;
    let uptime = Utc::now().signed_duration_since(started_at);

    let days = uptime.num_days();
    let hours = uptime.num_hours() % 24;
    let minutes = uptime.num_minutes() % 60;
    let uptime_str = format!("{days}d {hours}h {minutes}m");

    let embed = CreateEmbed::new()
        .title("WLM Network Bot")
        .description(
            "A feature-rich Discord bot for the Wanna Learn More Network (powered by Rust).",
        )
        .color(Color::BLUE)
        .field("Uptime", uptime_str, true)
        .field("Version", env!("CARGO_PKG_VERSION"), true)
        .field("Runtime", "Rust / Poise + Serenity", true)
        .field(
            "Loaded Modules",
            "`Core`, `MemberApproval`, `WelcomeWagon`, `Moderation & Flag`, `Levels`, `SAM`, `TomatoGame`",
            false,
        )
        .footer(CreateEmbedFooter::new(
            "Use `/` to browse available slash commands",
        ));

    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

/// Display information about the current Discord server.
#[poise::command(slash_command, guild_only)]
pub async fn serverinfo(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        ctx.send(
            poise::CreateReply::default()
                .content("This command can only be used in a server.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    // Extract owned data from Serenity cache before any `.await`.
    let snapshot = ctx.cache().guild(guild_id).map(|guild| {
        let mut online = 0usize;
        let mut idle = 0usize;
        let mut dnd = 0usize;

        for presence in guild.presences.values() {
            match presence.status {
                OnlineStatus::Online => online += 1,
                OnlineStatus::Idle => idle += 1,
                OnlineStatus::DoNotDisturb => dnd += 1,
                _ => {}
            }
        }
        let offline = (guild.member_count as usize).saturating_sub(online + idle + dnd);

        let mut text_channels = 0usize;
        let mut voice_channels = 0usize;
        let mut categories = 0usize;
        for ch in guild.channels.values() {
            match ch.kind {
                serenity::ChannelType::Text | serenity::ChannelType::News => text_channels += 1,
                serenity::ChannelType::Voice | serenity::ChannelType::Stage => voice_channels += 1,
                serenity::ChannelType::Category => categories += 1,
                _ => {}
            }
        }

        let created_ts = guild_id.created_at();
        let created_at = created_ts.format("%B %d, %Y").to_string();
        let days_old = Utc::now()
            .signed_duration_since(*created_ts)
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
            guild.name.clone(),
            guild.icon_url(),
            guild.owner_id,
            guild.member_count,
            online,
            idle,
            dnd,
            offline,
            text_channels,
            voice_channels,
            categories,
            created_at,
            days_old,
            features,
            guild.premium_tier,
            guild.premium_subscription_count.unwrap_or(0),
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
                .content("Server details are not cached yet; please try again shortly.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let mut embed = CreateEmbed::new()
        .title(name)
        .description(format!("Created on {created_at} ({days_old} days ago)"))
        .color(Color::BLUE)
        .field("Owner", format!("<@{}>", owner_id.get()), true)
        .field("Members", format!("👥 {member_count}"), true)
        .field(
            "Status",
            format!("🟢 {online} 🟠 {idle} 🔴 {dnd} ⚪ {offline}"),
            false,
        )
        .field(
            "Channels",
            format!(
                "📝 {text_channels} text | 🎙️ {voice_channels} voice | 📂 {categories} categories"
            ),
            false,
        );

    if let Some(url) = icon_url {
        embed = embed.thumbnail(url);
    }

    if !features.is_empty() {
        let features_str = truncate_chars(&features.join(", "), 1020);
        embed = embed.field("Features", features_str, false);
    }

    let tier_num = u8::from(premium_tier);
    if tier_num > 0 {
        embed = embed.field(
            "Server Boost",
            format!("Level {tier_num} with {boost_count} boosts"),
            false,
        );
    }

    ctx.send(poise::CreateReply::default().embed(embed)).await?;
    Ok(())
}

/// Gracefully shut down the bot and dashboard server (Bot owner only).
#[poise::command(slash_command, owners_only)]
pub async fn shutdown(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.send(
        poise::CreateReply::default()
            .content("👋 Shutting down bot and dashboard cleanly...")
            .ephemeral(true),
    )
    .await?;
    ctx.data().shutdown.cancel();
    Ok(())
}

fn title_case_word(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase(),
    }
}

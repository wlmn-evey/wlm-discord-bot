use chrono::Utc;
use poise::serenity_prelude as serenity;
use serenity::{Color, CreateEmbed, CreateEmbedFooter, GuildId, OnlineStatus};

use crate::bot::moderation::is_staff_moderator;
use crate::bot::welcome_wagon::has_welcome_wagon_permission;
use crate::bot::{BotContext, BotError};
use crate::serde_snowflake::truncate_chars;

const WELCOME_WAGON_COMMANDS: &[&str] = &["newmembers", "graduate", "ungraduate"];
const MODERATOR_COMMANDS: &[&str] = &[
    "yellow",
    "red",
    "flags",
    "resolve-flag",
    "reopen-flag",
    "delwarn",
    "warn",
    "timeout",
    "untimeout",
    "kick",
    "ban",
    "unban",
    "note",
    "notes",
    "delnote",
    "modlogs",
    "approve",
    "sam-report",
];
const ADMIN_COMMANDS: &[&str] = &["sam-update"];
const OWNER_ONLY_COMMANDS: &[&str] = &["sync", "shutdown"];

struct CallerPerms {
    is_ww: bool,
    is_mod: bool,
    can_manage_roles: bool,
    is_admin: bool,
    is_owner: bool,
}

async fn caller_roles(ctx: BotContext<'_>) -> CallerPerms {
    let is_owner = ctx
        .data()
        .config
        .bot_owner_ids
        .contains(&ctx.author().id.get());
    let (guild_admin, can_manage_roles) = ctx
        .guild_id()
        .zip(ctx.author_member().await)
        .and_then(|(gid, m)| {
            ctx.cache().guild(gid).map(|g| {
                let perms = g.member_permissions(&m);
                let admin = g.owner_id == m.user.id || perms.administrator();
                (admin, admin || perms.manage_roles())
            })
        })
        .unwrap_or((false, false));
    let is_admin = is_owner || guild_admin;
    let is_mod = is_admin || is_staff_moderator(ctx).await;
    let is_ww = is_admin || has_welcome_wagon_permission(ctx).await;
    CallerPerms {
        is_ww,
        is_mod,
        can_manage_roles,
        is_admin,
        is_owner,
    }
}

fn can_view_command(name: &str, p: &CallerPerms) -> bool {
    if OWNER_ONLY_COMMANDS.contains(&name) {
        return p.is_owner;
    }
    if name == "setup-waiting-room" {
        return p.can_manage_roles;
    }
    if ADMIN_COMMANDS.contains(&name) {
        return p.is_admin;
    }
    if MODERATOR_COMMANDS.contains(&name) {
        return p.is_mod;
    }
    if WELCOME_WAGON_COMMANDS.contains(&name) {
        return p.is_ww;
    }
    true
}

async fn autocomplete_help_commands<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse {
    let perms = caller_roles(ctx).await;
    let needle = partial.trim().trim_start_matches('/').to_lowercase();
    let choices: Vec<serenity::AutocompleteChoice> = ctx
        .framework()
        .options()
        .commands
        .iter()
        .filter(|c| can_view_command(&c.name, &perms))
        .filter(|c| needle.is_empty() || c.name.to_lowercase().contains(&needle))
        .take(25)
        .map(|c| serenity::AutocompleteChoice::new(format!("/{}", c.name), c.name.clone()))
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

/// Browse available bot commands tailored to your server role.
#[poise::command(slash_command)]
pub async fn help(
    ctx: BotContext<'_>,
    #[description = "Optional command name to inspect in detail"]
    #[autocomplete = "autocomplete_help_commands"]
    #[max_length = 64]
    command: Option<String>,
) -> Result<(), BotError> {
    let perms = caller_roles(ctx).await;

    if let Some(cmd_name) = command {
        let needle = cmd_name.trim().trim_start_matches('/').to_lowercase();
        let found = ctx.framework().options().commands.iter().find(|c| {
            c.name.to_lowercase() == needle
                || c.subcommands
                    .iter()
                    .any(|s| format!("{} {}", c.name, s.name).to_lowercase() == needle)
        });

        let Some(cmd) = found.filter(|c| can_view_command(&c.name, &perms)) else {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!(
                        "No available command found matching `/{needle}`. Use `/help` to list commands you can use."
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

    let mut embed = CreateEmbed::new()
        .title("WLM Network Bot — Command Guide")
        .description("Use `/help command:<name>` for details on any command.")
        .color(Color::BLUE)
        .field(
            "🧭 Core & Profile",
            "`/ping` · `/about` · `/serverinfo` · `/pronouns` · `/warnings` · `/help`",
            false,
        )
        .field("✨ Levels & XP", "`/rank` · `/leaderboard`", false)
        .field(
            "🍅 Tomato Game",
            "`/claim` · `/daily` · `/balance` · `/lootbox` · `/inventory` · `/tomato` · `/tomato-info` · `/tomatostats` · `/give` · `/tomatoleaderboard`",
            false,
        );

    if perms.is_ww {
        embed = embed.field(
            "👋 Welcome Wagon (Staff)",
            "`/newmembers` · `/graduate` · `/ungraduate`",
            false,
        );
    }

    if perms.is_mod {
        embed = embed.field(
            "🛡️ Moderation & Flags (Staff)",
            "`/yellow` · `/red` · `/flags` · `/resolve-flag` · `/reopen-flag` · `/delwarn` · `/warn` · `/warnings` · `/timeout` · `/untimeout` · `/kick` · `/ban` · `/unban` · `/note` · `/notes` · `/delnote` · `/modlogs` · `/approve` · `/sam-report`",
            false,
        );
    }

    let mut admin_cmds = Vec::new();
    if perms.can_manage_roles {
        admin_cmds.push("`/setup-waiting-room`");
    }
    if perms.is_admin {
        admin_cmds.push("`/sam-update`");
    }
    if perms.is_owner {
        admin_cmds.push("`/sync`");
        admin_cmds.push("`/shutdown`");
    }
    if !admin_cmds.is_empty() {
        embed = embed.field("⚙️ Admin & Owner Operations", admin_cmds.join(" · "), false);
    }

    embed = embed.footer(CreateEmbedFooter::new("WLM Network Bot (Rust)"));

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
    let msg = if latency.is_zero() {
        "🏓 Pong! Latency: measuring… (first Discord heartbeat pending)".to_string()
    } else {
        format!("🏓 Pong! Latency: {}ms", latency.as_millis())
    };
    ctx.say(msg).await?;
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
    let seconds = uptime.num_seconds() % 60;
    let uptime_str = if days == 0 && hours == 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{days}d {hours}h {minutes}m")
    };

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
        .footer(CreateEmbedFooter::new("Use /help to browse commands"));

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
        let mut forum_channels = 0usize;
        let mut categories = 0usize;
        for ch in guild.channels.values() {
            match ch.kind {
                serenity::ChannelType::Text | serenity::ChannelType::News => text_channels += 1,
                serenity::ChannelType::Voice | serenity::ChannelType::Stage => voice_channels += 1,
                serenity::ChannelType::Forum => forum_channels += 1,
                serenity::ChannelType::Category => categories += 1,
                _ => {}
            }
        }
        let active_threads = guild.threads.len();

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
            forum_channels,
            active_threads,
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
                "📝 {text_channels} text | 🎙️ {voice_channels} voice | 💬 {forum_channels} forums | 🧵 {active_threads} threads | 📂 {categories} categories"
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

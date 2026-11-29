use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    Color, ComponentInteractionCollector, ComponentInteractionDataKind, CreateAllowedMentions,
    CreateComponent, CreateSelectMenu, CreateSelectMenuKind, CreateSelectMenuOption,
};

use crate::bot::moderation::{member_is_staff_moderator, resolve_live_member};
use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, container, divider, edit_v2_deferred, select_row, send_v2_deferred,
    spawn_ephemeral_click_notice, text, update_v2_component,
};
use crate::bot::welcome_wagon::member_has_welcome_wagon_permission;
use crate::bot::{BotContext, BotError};

const WELCOME_WAGON_COMMANDS: &[&str] = &["newmembers", "graduate", "ungraduate"];
const STAFF_MOD_COMMANDS: &[&str] = &[
    "yellow",
    "red",
    "flags",
    "resolve-flag",
    "reopen-flag",
    "delwarn",
    "warn",
    "note",
    "notes",
    "delnote",
    "modlogs",
    "dossier",
    "approve",
    "sam-report",
    "sam-channel",
    "sam-history",
];
const ADMIN_COMMANDS: &[&str] = &["sam-update", "sam-exclude", "xp"];
const OWNER_ONLY_COMMANDS: &[&str] = &["sync", "shutdown"];

struct CallerPerms {
    is_ww: bool,
    is_mod: bool,
    can_manage_roles: bool,
    can_manage_channels: bool,
    can_manage_messages: bool,
    can_moderate_members: bool,
    can_kick: bool,
    can_ban: bool,
    is_admin: bool,
    is_owner: bool,
}

impl CallerPerms {
    fn has_mod_category(&self) -> bool {
        self.is_mod
            || self.can_moderate_members
            || self.can_kick
            || self.can_ban
            || self.can_manage_channels
            || self.can_manage_messages
    }

    fn has_admin_category(&self) -> bool {
        self.can_manage_roles || self.is_admin || self.is_owner
    }
}

fn caller_roles_for_member(ctx: BotContext<'_>, member: Option<&serenity::Member>) -> CallerPerms {
    let state = ctx.data();
    let is_owner = state.config.bot_owner_ids.contains(&ctx.author().id.get());
    let guild_id = ctx.guild_id();

    let (
        guild_admin,
        can_manage_roles,
        can_manage_channels,
        can_manage_messages,
        can_moderate_members,
        can_kick,
        can_ban,
    ) = guild_id
        .zip(member)
        .and_then(|(gid, m)| {
            ctx.cache().guild(gid).map(|g| {
                let perms = g.member_permissions(m);
                let admin = g.owner_id == m.user.id || perms.administrator();
                (
                    admin,
                    admin || perms.manage_roles(),
                    admin || perms.manage_channels(),
                    admin || perms.manage_messages(),
                    admin || perms.moderate_members(),
                    admin || perms.kick_members(),
                    admin || perms.ban_members(),
                )
            })
        })
        .unwrap_or((false, false, false, false, false, false, false));

    let is_admin = is_owner || guild_admin;
    let is_mod = is_admin
        || guild_id
            .zip(member)
            .is_some_and(|(gid, m)| member_is_staff_moderator(ctx.cache(), gid, m, &state));
    let is_ww = is_admin
        || guild_id.zip(member).is_some_and(|(gid, m)| {
            member_has_welcome_wagon_permission(ctx.cache(), gid, m, &state)
        });
    CallerPerms {
        is_ww,
        is_mod,
        can_manage_roles: is_owner || can_manage_roles,
        can_manage_channels: is_owner || can_manage_channels,
        can_manage_messages: is_owner || can_manage_messages,
        can_moderate_members: is_owner || can_moderate_members,
        can_kick: is_owner || can_kick,
        can_ban: is_owner || can_ban,
        is_admin,
        is_owner,
    }
}

async fn caller_roles(ctx: BotContext<'_>) -> CallerPerms {
    let member = ctx.author_member().await;
    caller_roles_for_member(ctx, member.as_deref())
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
    match name {
        "slowmode" => return p.can_manage_channels,
        "lock" | "unlock" => return p.can_manage_channels && (p.can_manage_roles || p.is_mod),
        "purge" => return p.can_manage_messages,
        "timeout" | "untimeout" => return p.can_moderate_members,
        "kick" => return p.can_kick,
        "ban" | "unban" => return p.can_ban,
        _ => {}
    }
    if STAFF_MOD_COMMANDS.contains(&name) {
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
) -> serenity::CreateAutocompleteResponse<'a> {
    let perms = caller_roles(ctx).await;
    let needle = partial.trim().trim_start_matches('/').to_lowercase();
    let choices: Vec<serenity::AutocompleteChoice<'a>> = ctx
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

fn render_help_hub<'a>(
    perms: &CallerPerms,
    category: &str,
    select_id: Option<&str>,
) -> Vec<CreateComponent<'a>> {
    // Enforce permissions even if a manipulated category string is supplied.
    let active_cat = match category {
        "welcome" if perms.is_ww => "welcome",
        "mod" if perms.has_mod_category() => "mod",
        "admin" if perms.has_admin_category() => "admin",
        "core" | "levels" | "tomato" => category,
        _ => "overview",
    };

    let (accent, header, body) = match active_cat {
        "core" => (
            Color::from_rgb(88, 101, 242),
            "## 🧭 Core & Profile Commands",
            "• `/pronouns` — Set or update your server pronouns (V2 quick-pick & custom dialog)\n\
             • `/warnings` — View your recorded server warnings\n\
             • `/serverinfo` — View member counts, channel breakdown, boosts & server age\n\
             • `/ping` — Check Discord gateway latency\n\
             • `/about` — View bot version, uptime, and loaded modules\n\
             • `/help [command]` — Inspect any command's full parameters"
                .to_string(),
        ),
        "levels" => (
            Color::from_rgb(99, 102, 241),
            "## ✨ Levels & XP Commands",
            "• `/rank [member]` — Check your (or a friend's) level, server rank & XP progress bar\n\
             • `/leaderboard [page]` — Interactive paginated server XP leaderboard\n\n\
             *Earn 15–25 XP every minute while chatting outside `#waiting-room`!*"
                .to_string(),
        ),
        "tomato" => (
            Color::RED,
            "## 🍅 Tomato Game Commands",
            "• `/claim` — Free starter pack (5 Regular Tomatoes + 50 coins)\n\
             • `/daily` — Daily coin streak (22h cooldown) + free bonus box every 7 days\n\
             • `/inventory` — Interactive V2 Tomato Bag with quick lootbox & shop switcher\n\
             • `/tomato-shop` — Direct-buy Tomato Umbrellas, Regular 3-Packs & Mystery Tomatoes\n\
             • `/lootbox [count]` — Open 1–25 lootboxes (guaranteed Golden every 15!)\n\
             • `/tomato @member` — Throw a tomato (Perfect Catches & Throw Back rallies!)\n\
             • `/tomato-duel @member [wager]` — High-Noon Quick-Draw showdown\n\
             • `/tomatostats` · `/tomatoleaderboard` · `/balance` · `/give` · `/tomato-info` · `/tomato-optout`"
                .to_string(),
        ),
        "welcome" => (
            Color::DARK_GREEN,
            "## 👋 Welcome Wagon (Staff)",
            "• `/newmembers [ready_only]` — Interactive V2 roster of New In Town members\n\
             • `/graduate @member [announce]` — Remove New In Town role & celebrate\n\
             • `/ungraduate @member` — Restore New In Town role if graduated accidentally"
                .to_string(),
        ),
        "mod" => {
            let mut lines = Vec::new();
            if perms.is_mod {
                lines.push("• `/dossier @user` — Unified V2 dossier with live Add Note, Quick Warn & Timeout modals");
                lines.push("• `/yellow` · `/red` — Raise channel de-escalation or urgent staff alerts");
                lines.push("• `/flags` · `/resolve-flag` · `/reopen-flag` — Interactive flag queue & V2 resolution");
                lines.push("• `/warn` · `/delwarn` · `/note` · `/notes` · `/delnote` · `/modlogs`");
                lines.push("• `/approve @member` — Manually approve a waiting-room member");
                lines.push("• `/sam-report` · `/sam-channel` · `/sam-history` — Channel health scores & trends");
            }
            if perms.can_moderate_members {
                lines.push("• `/timeout` · `/untimeout` — Apply or lift Discord timeouts");
            }
            if perms.can_kick {
                lines.push("• `/kick` — Kick a member (DMs notice beforehand)");
            }
            if perms.can_ban {
                lines.push("• `/ban` · `/unban` — Ban (supports departed IDs) or unban users");
            }
            if perms.can_manage_channels {
                lines.push("• `/slowmode` — Configure channel or thread slowmode");
                if perms.can_manage_roles || perms.is_mod {
                    lines.push("• `/lock` · `/unlock` — Non-destructive channel lock with exact permission restore");
                }
            }
            if perms.can_manage_messages {
                lines.push("• `/purge` — Safe bulk message cleanup (skips pins, system messages, >14d)");
            }
            (
                Color::ORANGE,
                "## 🛡️ Moderation, Channels & SAM (Staff)",
                lines.join("\n"),
            )
        }
        "admin" => {
            let mut lines = Vec::new();
            if perms.can_manage_roles {
                lines.push("• `/setup-waiting-room [channel]` — Post the permanent V2 pronoun panel");
            }
            if perms.is_admin {
                lines.push("• `/sam-update` — Run an immediate SAM channel health appraisal");
                lines.push("• `/sam-exclude add|remove|list` — Manage excluded channels & categories");
                lines.push("• `/xp add|set|reset` — Adjust, set, or reset a member's server XP");
            }
            if perms.is_owner {
                lines.push("• `/sync` — Re-register guild slash commands on demand");
                lines.push("• `/shutdown` — Gracefully shut down the bot and dashboard");
            }
            (
                Color::from_rgb(168, 85, 247),
                "## ⚙️ Admin & Owner Operations",
                lines.join("\n"),
            )
        }
        _ => {
            let mut sections = vec![
                "**🧭 Core & Profile:** `/pronouns` · `/warnings` · `/serverinfo` · `/ping` · `/about` · `/help`",
                "**✨ Levels & XP:** `/rank` · `/leaderboard`",
                "**🍅 Tomato Game:** `/claim` · `/daily` · `/inventory` · `/tomato-shop` · `/lootbox` · `/tomato` · `/tomato-duel` · `/tomatostats` · `/tomatoleaderboard`",
            ];
            if perms.is_ww {
                sections.push("**👋 Welcome Wagon:** `/newmembers` · `/graduate` · `/ungraduate`");
            }
            if perms.has_mod_category() {
                sections.push(
                    "**🛡️ Moderation & SAM:** `/dossier` · `/flags` · `/warn` · `/yellow` · `/red` · `/modlogs` · `/sam-report` (+ channel & removal tools)",
                );
            }
            if perms.has_admin_category() {
                sections.push(
                    "**⚙️ Admin & Ops:** `/setup-waiting-room` · `/sam-update` · `/sam-exclude` · `/xp`",
                );
            }
            (
                Color::from_rgb(88, 101, 242),
                "## 📚 WLM Network Bot — Command Hub",
                format!(
                    "Use the menu below to explore detailed guides, or run `/help command:<name>` for exact parameters.\n\n{}",
                    sections.join("\n")
                ),
            )
        }
    };

    let mut children = vec![text(header), divider(), text(body)];

    if let Some(sid) = select_id {
        let mut options = vec![
            CreateSelectMenuOption::new("📚 Overview (All Categories)", "overview")
                .default_selection(active_cat == "overview"),
            CreateSelectMenuOption::new("🧭 Core & Profile", "core")
                .default_selection(active_cat == "core"),
            CreateSelectMenuOption::new("✨ Levels & XP", "levels")
                .default_selection(active_cat == "levels"),
            CreateSelectMenuOption::new("🍅 Tomato Game", "tomato")
                .default_selection(active_cat == "tomato"),
        ];
        if perms.is_ww {
            options.push(
                CreateSelectMenuOption::new("👋 Welcome Wagon (Staff)", "welcome")
                    .default_selection(active_cat == "welcome"),
            );
        }
        if perms.has_mod_category() {
            options.push(
                CreateSelectMenuOption::new("🛡️ Moderation & SAM (Staff)", "mod")
                    .default_selection(active_cat == "mod"),
            );
        }
        if perms.has_admin_category() {
            options.push(
                CreateSelectMenuOption::new("⚙️ Admin & Owner Operations", "admin")
                    .default_selection(active_cat == "admin"),
            );
        }
        children.push(divider());
        children.push(select_row(
            CreateSelectMenu::new(
                sid.to_string(),
                CreateSelectMenuKind::String {
                    options: options.into(),
                },
            )
            .placeholder("Choose a command category..."),
        ));
        children.push(text(
            "-# WLM Network Bot (Rust) · Tailored to your permissions · Menu closes after 2m idle.",
        ));
    } else {
        children.push(text(
            "-# WLM Network Bot (Rust) · Run `/help` again to browse categories.",
        ));
    }

    vec![container(accent, children)]
}

/// Browse available bot commands in an interactive V2 hub tailored to your server role.
#[poise::command(slash_command)]
pub async fn help(
    ctx: BotContext<'_>,
    #[description = "Optional command name to inspect in detail"]
    #[autocomplete = "autocomplete_help_commands"]
    #[max_length = 64]
    command: Option<String>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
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
            ctx.say(format!(
                "No available command found matching `/{needle}`. Use `/help` to list commands you can use."
            ))
            .await?;
            return Ok(());
        };

        let matched_sub = cmd
            .subcommands
            .iter()
            .find(|s| format!("{} {}", cmd.name, s.name).to_lowercase() == needle);

        let (title, desc, params_list, subs_list) = match matched_sub {
            Some(sub) => (
                format!("/{} {}", cmd.name, sub.name),
                sub.description
                    .as_deref()
                    .unwrap_or("No description available."),
                &sub.parameters,
                &sub.subcommands,
            ),
            None => (
                format!("/{}", cmd.name),
                cmd.description
                    .as_deref()
                    .unwrap_or("No description available."),
                &cmd.parameters,
                &cmd.subcommands,
            ),
        };

        let mut children = vec![text(format!("## 📘 `{title}`\n{desc}"))];

        if !params_list.is_empty() {
            let params = params_list
                .iter()
                .map(|p| {
                    let req = if p.required { "required" } else { "optional" };
                    let desc = p.description.as_deref().unwrap_or("");
                    format!("• `{}` *({req})* — {desc}", p.name)
                })
                .collect::<Vec<_>>()
                .join("\n");
            children.push(divider());
            children.push(text(format!("**Parameters**\n{params}")));
        }

        if !subs_list.is_empty() {
            let subs = subs_list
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
            children.push(divider());
            children.push(text(format!("**Subcommands**\n{subs}")));
        }

        let card = container(Color::from_rgb(88, 101, 242), children);
        send_v2_deferred(ctx, vec![card], CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    let select_id = format!("help_cat_{}", ctx.id());
    let mut active_cat = "overview".to_string();
    let initial = render_help_hub(&perms, &active_cat, Some(&select_id));
    send_v2_deferred(ctx, initial, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let mut perms = perms;
    let s_f = select_id.clone();
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| i.data.custom_id.as_str() == s_f)
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let state = ctx.data();
    loop {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => None,
            res = tokio::time::timeout_at(deadline, stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break;
        };
        if comp.user.id != caller_id {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Run `/help` to open your own command guide!",
            );
            continue;
        }
        // Re-evaluate live guild permissions on every interaction in case staff roles changed.
        let live_member = match ctx.guild_id() {
            Some(gid) => resolve_live_member(ctx, gid, caller_id, comp.member.as_deref()).await,
            None => None,
        };
        perms = caller_roles_for_member(ctx, live_member.as_ref());

        if let ComponentInteractionDataKind::StringSelect { values } = &comp.data.kind
            && let Some(val) = values.first()
        {
            active_cat = val.clone();
            let updated = render_help_hub(&perms, &active_cat, Some(&select_id));
            let _ =
                update_v2_component(ctx.http(), &comp, updated, CreateAllowedMentions::new()).await;
        } else {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Please pick a category from the menu.",
            );
        }
    }

    let final_card = render_help_hub(&perms, &active_cat, None);
    edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    Ok(())
}

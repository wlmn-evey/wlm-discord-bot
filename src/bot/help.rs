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
use crate::bot::welcome_wagon::member_has_welcome_wagon_permission_with_config;
use crate::bot::{BotContext, BotError};

const WELCOME_WAGON_COMMANDS: &[&str] = &["newmembers", "graduate", "ungraduate"];
const STAFF_MOD_COMMANDS: &[&str] = &[
    "status",
    "waitingroom",
    "locks",
    "flags",
    "flag-restrict",
    "resolve-flag",
    "reopen-flag",
    "delwarn",
    "warn",
    "note",
    "notes",
    "delnote",
    "modlogs",
    "modundo",
    "raidmode",
    "dossier",
    "approve",
    "sam-report",
    "sam-channel",
    "sam-history",
];
const ADMIN_COMMANDS: &[&str] = &[
    "setup",
    "promote",
    "tomato-admin",
    "sam-update",
    "sam-exclude",
    "sam-digest",
    "xp",
    "setup-qa-panel",
    "setup-suggestion-panel",
    "setup-ask-mod-panel",
    "setup-roles-panel",
    "setup-census-panel",
];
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

async fn caller_roles_for_member(
    ctx: BotContext<'_>,
    member: Option<&serenity::Member>,
) -> CallerPerms {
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
    let gcfg = match guild_id {
        Some(gid) => Some(state.guild_config(gid.get()).await),
        None => None,
    };
    let is_mod = is_admin
        || guild_id
            .zip(member)
            .zip(gcfg.as_deref())
            .is_some_and(|((gid, m), cfg)| {
                member_is_staff_moderator(ctx.cache(), gid, m, &state, cfg)
            });
    let is_ww = is_admin
        || guild_id
            .zip(member)
            .zip(gcfg.as_deref())
            .is_some_and(|((gid, m), cfg)| {
                member_has_welcome_wagon_permission_with_config(ctx.cache(), gid, m, &state, cfg)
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
    caller_roles_for_member(ctx, member.as_deref()).await
}

fn can_view_command(name: &str, p: &CallerPerms) -> bool {
    if OWNER_ONLY_COMMANDS.contains(&name) {
        return p.is_owner;
    }
    if name == "setup-waiting-room" || name == "role" {
        return p.can_manage_roles;
    }
    if ADMIN_COMMANDS.contains(&name) {
        return p.is_admin;
    }
    match name {
        "locks" => return p.is_mod || p.can_manage_channels,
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

fn can_view_subcommand(cmd_name: &str, sub_name: &str, p: &CallerPerms) -> bool {
    if !can_view_command(cmd_name, p) {
        return false;
    }
    if cmd_name == "role" && matches!(sub_name, "move" | "organize") {
        return p.is_admin;
    }
    true
}

async fn autocomplete_help_commands<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    let perms = caller_roles(ctx).await;
    let needle = partial.trim().trim_start_matches('/').to_lowercase();
    let mut scored: Vec<(u8, String, String)> = Vec::new();
    for cmd in &ctx.framework().options().commands {
        if cmd.slash_action.is_none() || !can_view_command(&cmd.name, &perms) {
            continue;
        }
        let mut entries: Vec<(String, &str)> = vec![(
            cmd.name.to_string(),
            cmd.description.as_deref().unwrap_or(""),
        )];
        for sub in &cmd.subcommands {
            if !can_view_subcommand(&cmd.name, &sub.name, &perms) {
                continue;
            }
            entries.push((
                format!("{} {}", cmd.name, sub.name),
                sub.description.as_deref().unwrap_or(""),
            ));
        }
        for (full_name, desc) in entries {
            let name_lc = full_name.to_lowercase();
            let desc_lc = desc.to_lowercase();
            let rank = if needle.is_empty() {
                if full_name.contains(' ') {
                    continue;
                }
                0
            } else if name_lc.starts_with(&needle) {
                0
            } else if name_lc.contains(&needle) {
                1
            } else if desc_lc.contains(&needle) {
                2
            } else {
                continue;
            };
            let label = if desc.is_empty() {
                format!("/{full_name}")
            } else {
                crate::serde_snowflake::truncate_chars(&format!("/{full_name} · {desc}"), 95)
            };
            scored.push((rank, label, full_name));
        }
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
    let choices: Vec<serenity::AutocompleteChoice<'a>> = scored
        .into_iter()
        .take(25)
        .map(|(_, label, value)| serenity::AutocompleteChoice::new(label, value))
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

/// Per-guild feature visibility snapshot used to dynamically filter `/help` so unconfigured or
/// disabled modules are never advertised to members of an existing server.
#[derive(Debug, Clone)]
pub struct GuildHelpFeatures {
    pub approval_enabled: bool,
    pub welcome_wagon_enabled: bool,
    pub self_roles_enabled: bool,
    pub census_enabled: bool,
    pub qa_enabled: bool,
    pub suggestions_enabled: bool,
    pub ask_mod_enabled: bool,
    pub donations_enabled: bool,
    pub xp_enabled: bool,
    pub tomato_enabled: bool,
    pub goose_enabled: bool,
    pub sam_enabled: bool,
    pub organization_name: String,
}

impl GuildHelpFeatures {
    pub fn all_enabled() -> Self {
        Self {
            approval_enabled: true,
            welcome_wagon_enabled: true,
            self_roles_enabled: true,
            census_enabled: true,
            qa_enabled: true,
            suggestions_enabled: true,
            ask_mod_enabled: true,
            donations_enabled: true,
            xp_enabled: true,
            tomato_enabled: true,
            goose_enabled: true,
            sam_enabled: true,
            organization_name: crate::config::DEFAULT_ORGANIZATION_NAME.to_string(),
        }
    }

    fn has_games_category(&self) -> bool {
        self.tomato_enabled || self.goose_enabled
    }
}

async fn load_guild_help_features(
    state: &crate::state::AppState,
    guild_id: Option<u64>,
) -> GuildHelpFeatures {
    let Some(gid) = guild_id else {
        return GuildHelpFeatures::all_enabled();
    };
    let gcfg = state.guild_config(gid).await;
    let org_name = gcfg.effective_organization_name(&state.config);

    let self_roles_enabled =
        crate::db::onboarding::self_roles::list_groups_with_options(&state.pool, gid, true)
            .await
            .map(|groups| groups.iter().any(|g| !g.options.is_empty()))
            .unwrap_or(false);
    let census_enabled = crate::db::onboarding::census::get_settings(&state.pool, gid)
        .await
        .map(|s| s.enabled)
        .unwrap_or(false);
    let qa_enabled = crate::db::qa::get_settings(&state.pool, gid)
        .await
        .map(|s| s.enabled)
        .unwrap_or(false);
    let suggestions_enabled = crate::db::suggestions::get_settings(&state.pool, gid)
        .await
        .map(|s| s.enabled)
        .unwrap_or(false);
    let ask_mod_enabled = crate::bot::is_ask_mod_ready(&state.pool, gid).await;
    let xp_enabled = crate::db::xp_ledger::get_xp_settings(&state.pool, gid)
        .await
        .map(|s| s.message_xp_enabled || s.voice_xp_enabled || s.reaction_xp_enabled)
        .unwrap_or(false);
    let goose_enabled = crate::db::goose::get_settings(&state.pool, gid)
        .await
        .map(|s| s.enabled)
        .unwrap_or(false);

    let donations_enabled = if gcfg.share_givebutter_supporters {
        let primary_gid = state.primary_guild_id().await.unwrap_or(gid);
        crate::db::donations::get_settings(
            &state.pool,
            primary_gid,
            &state.config.givebutter_donation_url,
            None,
        )
        .await
        .map(|s| s.enabled && crate::bot::donations::is_configured_donation_url(&s.donation_url))
        .unwrap_or(false)
    } else {
        false
    };

    GuildHelpFeatures {
        approval_enabled: gcfg.approval_enabled,
        welcome_wagon_enabled: gcfg.welcome_wagon_ready(),
        self_roles_enabled,
        census_enabled,
        qa_enabled,
        suggestions_enabled,
        ask_mod_enabled,
        donations_enabled,
        xp_enabled,
        tomato_enabled: gcfg.tomato_enabled,
        goose_enabled,
        sam_enabled: gcfg.sam_enabled,
        organization_name: org_name,
    }
}

#[cfg(test)]
fn render_help_hub<'a>(
    perms: &CallerPerms,
    bot_name: &str,
    category: &str,
    select_id: Option<&str>,
) -> Vec<CreateComponent<'a>> {
    render_help_hub_with_features(
        perms,
        &GuildHelpFeatures::all_enabled(),
        bot_name,
        category,
        select_id,
    )
}

fn render_help_hub_with_features<'a>(
    perms: &CallerPerms,
    features: &GuildHelpFeatures,
    bot_name: &str,
    category: &str,
    select_id: Option<&str>,
) -> Vec<CreateComponent<'a>> {
    // Enforce permissions and enabled module visibility even if a manipulated category string is supplied.
    let active_cat = match category {
        "welcome" if perms.is_ww && features.welcome_wagon_enabled => "welcome",
        "mod" if perms.has_mod_category() => "mod",
        "admin" if perms.has_admin_category() => "admin",
        "levels" if features.xp_enabled => "levels",
        "tomato" if features.has_games_category() => "tomato",
        "core" => "core",
        _ => "overview",
    };

    let (accent, header, body): (Color, String, String) = match active_cat {
        "core" => {
            let mut lines: Vec<String> = Vec::new();
            if features.approval_enabled {
                lines.push("• `/pronouns` · Set or update your server pronouns".to_string());
            }
            if features.self_roles_enabled {
                lines.push(
                    "• `/roles` · Pick your own optional ping, topic, and interest roles"
                        .to_string(),
                );
            }
            if features.census_enabled {
                lines.push(
                    "• `/census` · Complete or update your optional server Onboarding Census"
                        .to_string(),
                );
            }
            lines.push(
                "• `/profile view|edit|timezone|clear` · View or update your private community profile and optional birthday"
                    .to_string(),
            );
            lines.push(
                "• `/yellow` · `/red` · Anonymously ask chat to pause (`/yellow`) or stop (`/red`) an uncomfortable conversation and alert moderators privately"
                    .to_string(),
            );
            if features.ask_mod_enabled {
                lines.push(
                    "• `/ask-a-mod open|mine` · Open a private thread with moderators or view your threads"
                        .to_string(),
                );
            }
            if features.suggestions_enabled {
                lines.push(
                    "• `/suggest submit|browse|mine` · Submit ideas, vote on suggestions, or check your submissions"
                        .to_string(),
                );
            }
            if features.qa_enabled {
                lines.push("• `/qa ask|browse|search|mine` · Community Q&A questions and answers".to_string());
            }
            lines.push(
                "• `/privacy info|opt-out|opt-in|consent|revoke-consent|view-consent` · Manage your data, privacy choices, and opt-outs"
                    .to_string(),
            );
            if features.donations_enabled {
                lines.push(format!(
                    "• `/donate` · Support {} on Givebutter and optionally claim your Discord Supporter role",
                    features.organization_name
                ));
            }
            lines.push(
                "• `/appeal submit|status` · Appeal a moderation action on your account or check status"
                    .to_string(),
            );
            lines.push("• `/warnings` · Check your server warnings".to_string());
            lines.push("• `/serverinfo` · See server stats, channels, boosts, and age".to_string());
            lines.push("• `/ping` · Check how fast the bot is responding".to_string());
            lines.push("• `/about` · See bot version, uptime, and features".to_string());
            lines.push("• `/help [command]` · See details and options for any command".to_string());
            (
                Color::from_rgb(88, 101, 242),
                "## 🧭 Core & Safety".to_string(),
                lines.join("\n"),
            )
        }
        "levels" => (
            Color::from_rgb(99, 102, 241),
            "## ✨ Levels & XP".to_string(),
            "• `/rank [member]` · Check your (or someone else's) level, rank, active role multiplier, and XP progress\n\
             • `/leaderboard [window] [page]` · Browse the All Time, Last 7 Days, or Last 30 Days server XP leaderboard\n\
             • *Right-click shortcut:* `✨ Check Rank` on any member\n\n\
             *Earn XP from chatting (and Voice / Reactions when enabled by admins), with optional role multipliers and daily anti-farming caps.*"
                .to_string(),
        ),
        "tomato" => {
            let mut lines = Vec::new();
            if features.tomato_enabled {
                lines.push("• `/claim` · Grab your free starter pack (5 Regular Tomatoes + 2 Fresh Basil + 50 coins)");
                lines.push("• `/daily` · Claim daily coins + 1 Fresh Basil (every 22h) & a free bonus box every 7 days");
                lines.push("• `/inventory` · Check your bag, open lootboxes, or jump to `/tomato-shop`");
                lines.push("• `/tomato @member` · Toss a tomato (watch for Perfect Catches, Throw Backs & Caprese combos!)");
                lines.push("• `/basil @member` · Garnish a friend (or wipe off a 🍅 SPLATTED member for a +5c hero bonus!)");
                lines.push("• `/splatted` · See who's currently wearing the temporary 🍅 Splatted badge and needs wiping off");
                lines.push("• `/caprese` · Start a 45-second co-op Caprese Kitchen Rush in chat for coins & Fresh Basil");
                lines.push("• `/tomato-duel @member [wager]` · Challenge someone to a High-Noon Quick-Draw");
                lines.push("• `/tomato-optout` · Switch between Full Game, Cozy Basil-Only mode, or Opted Out");
            }
            if features.goose_enabled {
                lines.push("• `/goose status|feed|use|arsenal|me|history|info` · Wild Goose Chaos Events, collaborative feeding & 72h special ammo!");
            }
            if features.tomato_enabled {
                lines.push("• Also: `/lootbox` · `/tomatostats` · `/tomatoleaderboard` · `/balance` · `/give` · `/tomato-info`");
                lines.push("• *Right-click shortcut:* `🍅 Toss Tomato` on any member");
            }
            let heading = match (features.tomato_enabled, features.goose_enabled) {
                (true, true) => "## 🍅 Tomato Game & 🪿 Goose Chaos Events",
                (true, false) => "## 🍅 Tomato Game",
                _ => "## 🪿 Goose Chaos Events",
            };
            (Color::RED, heading.to_string(), lines.join("\n"))
        }
        "welcome" => (
            Color::DARK_GREEN,
            "## 👋 Welcome Wagon (Staff)".to_string(),
            "• `/newmembers [ready_only]` · Browse newcomer members, claim/engage in the Welcome Queue, and graduate them right from the list\n\
             • `/graduate @member [announce] [channel] [note] [dm_member]` · Graduate a member from the newcomer role\n\
             • `/ungraduate @member` · Restore the newcomer role if someone graduated by mistake"
                .to_string(),
        ),
        "mod" => {
            let mut lines = Vec::new();
            if perms.is_mod {
                lines.push("• `/status` · Check bot health, permissions, channels, and live queues");
                lines.push("• `/dossier @user` · Single-pane member workstation (overview, warnings, notes, logs, actions)");
                if features.approval_enabled {
                    lines.push("• `/waitingroom` · `/approve @member` · Review and quick-approve waiting members");
                }
                lines.push("• `/flags` · `/resolve-flag` · `/reopen-flag` · `/flag-restrict` · View, search, resolve channel flags & warnings, and manage temporary flag restrictions");
                lines.push("• `/warn` · `/warnings` · `/delwarn` · `/note` · `/notes` · `/delnote` · `/modlogs` · `/modundo` · `/raidmode`");
                if features.sam_enabled {
                    lines.push("• `/sam-report` · `/sam-channel` · `/sam-history` · Channel health, categories, and 7d trends");
                }
                lines.push("• *Right-click shortcuts:* `Staff Dossier`, `Quick Warn`, `Add Staff Note`, and `Warn & Log Message`");
            }
            if perms.can_moderate_members {
                lines.push("• `/timeout` · `/untimeout` · Put a member in timeout or lift it early");
            }
            if perms.can_kick {
                lines.push("• `/kick` · Kick a member (leave reason blank for a form)");
            }
            if perms.can_ban {
                lines.push("• `/ban` · `/unban` · Ban, softban, or unban (with ban-list search)");
            }
            if perms.can_manage_channels {
                lines.push("• `/slowmode` · Set channel or thread slowmode");
                if perms.can_manage_roles || perms.is_mod {
                    lines.push("• `/lock` · `/unlock` · Lock channels or threads (with optional auto-unlock timers)");
                }
            }
            if perms.is_mod || perms.can_manage_channels {
                lines.push("• `/locks` · View and unlock active channel or thread locks");
            }
            if perms.can_manage_messages {
                lines.push("• `/purge` · Bulk-delete messages (with user, bot, link, attachment, and text filters)");
            }
            (
                Color::ORANGE,
                "## 🛡️ Moderation, Channels & SAM (Staff)".to_string(),
                lines.join("\n"),
            )
        }
        "admin" => {
            let mut lines = Vec::new();
            if perms.is_admin {
                lines.push("• `/setup` · Run a preflight check for hierarchy, permissions, coverage & dashboard setup link");
            }
            if perms.can_manage_roles {
                if perms.is_admin {
                    lines.push("• `/role add|remove|hierarchy|move|organize` · Manage member roles, inspect hierarchy/ties, and reorder roles");
                } else {
                    lines.push("• `/role add|remove|hierarchy` · Manage member roles and inspect server role hierarchy");
                }
                if features.approval_enabled {
                    lines.push("• `/setup-waiting-room [channel]` · Post the waiting room pronoun panel");
                }
            }
            if perms.is_admin {
                lines.push("• `/promote @member @role` · Promote a member to a staff or community role");
                if features.tomato_enabled {
                    lines.push("• `/tomato-admin give|coins|lootbox|splat` · Manage Tomato Game coins, items, lootboxes, and splatted status");
                }
                if features.qa_enabled {
                    lines.push("• `/setup-qa-panel [channel]` · Post the permanent Community Q&A Hub panel");
                }
                if features.suggestions_enabled {
                    lines.push("• `/setup-suggestion-panel [channel]` · Post the permanent Suggestion Box panel");
                }
                if features.ask_mod_enabled {
                    lines.push("• `/setup-ask-mod-panel [channel]` · Post the permanent Ask a Mod panel");
                }
                if features.self_roles_enabled {
                    lines.push("• `/setup-roles-panel [channel]` · Post the permanent self-assignable role picker panel");
                }
                if features.census_enabled {
                    lines.push("• `/setup-census-panel [channel]` · Post the permanent Onboarding Census panel");
                }
                if features.sam_enabled {
                    lines.push("• `/sam-update` · Run a SAM channel health check right now");
                    lines.push("• `/sam-digest` · Configure automated daily, weekly, or alert-only SAM digests");
                    lines.push("• `/sam-exclude add|remove|list` · Manage channels and categories excluded from SAM");
                }
                if features.xp_enabled {
                    lines.push("• `/xp add|set|set-level|reset|ledger` · Adjust, jump, safely reset, or audit a member's immutable XP ledger");
                    lines.push("• `/xp exclude|settings|multipliers|rewards|reward-add|reward-remove` · Manage no-XP channels, role multipliers, level-up channel, and milestone rewards");
                }
            }
            if perms.is_owner {
                lines.push("• `/sync` · Refresh global slash commands and clear guild duplicates");
                lines.push("• `/shutdown` · Shut down the bot and dashboard cleanly");
            }
            (
                Color::from_rgb(168, 85, 247),
                "## ⚙️ Admin & Owner Operations".to_string(),
                lines.join("\n"),
            )
        }
        _ => {
            let mut core_cmds = vec!["`/yellow`", "`/red`"];
            if features.ask_mod_enabled {
                core_cmds.push("`/ask-a-mod`");
            }
            if features.approval_enabled {
                core_cmds.push("`/pronouns`");
            }
            if features.self_roles_enabled {
                core_cmds.push("`/roles`");
            }
            if features.census_enabled {
                core_cmds.push("`/census`");
            }
            core_cmds.push("`/profile`");
            if features.suggestions_enabled {
                core_cmds.push("`/suggest`");
            }
            if features.qa_enabled {
                core_cmds.push("`/qa`");
            }
            core_cmds.push("`/privacy`");
            if features.donations_enabled {
                core_cmds.push("`/donate`");
            }
            core_cmds.extend([
                "`/appeal`",
                "`/warnings`",
                "`/serverinfo`",
                "`/ping`",
                "`/about`",
                "`/help`",
            ]);

            let mut sections: Vec<String> = vec![format!(
                "**🧭 Core & Safety:** {}",
                core_cmds.join(" · ")
            )];
            if features.xp_enabled {
                sections.push("**✨ Levels & XP:** `/rank` · `/leaderboard`".into());
            }
            if features.has_games_category() {
                let mut game_cmds = Vec::new();
                if features.tomato_enabled {
                    game_cmds.extend([
                        "`/claim`",
                        "`/daily`",
                        "`/inventory`",
                        "`/tomato-shop`",
                        "`/tomato`",
                        "`/basil`",
                        "`/caprese`",
                        "`/tomato-duel`",
                    ]);
                }
                if features.goose_enabled {
                    game_cmds.push("`/goose`");
                }
                if features.tomato_enabled {
                    game_cmds.extend(["`/tomatostats`", "`/tomatoleaderboard`"]);
                }
                let game_label = match (features.tomato_enabled, features.goose_enabled) {
                    (true, true) => "🍅 Tomato & 🪿 Goose Games",
                    (true, false) => "🍅 Tomato Game",
                    _ => "🪿 Goose Chaos Events",
                };
                sections.push(format!("**{game_label}:** {}", game_cmds.join(" · ")));
            }
            if perms.is_ww && features.welcome_wagon_enabled {
                sections.push(
                    "**👋 Welcome Wagon:** `/newmembers` · `/graduate` · `/ungraduate`".into(),
                );
            }
            if perms.has_mod_category() {
                let sam_part = if features.sam_enabled {
                    " · `/sam-report`"
                } else {
                    ""
                };
                sections.push(format!(
                    "**🛡️ Moderation{}:** `/dossier` · `/flags` · `/warn` · `/modlogs` · `/locks`{sam_part} (+ channel & removal tools)",
                    if features.sam_enabled { " & SAM" } else { "" }
                ));
            }
            if perms.has_admin_category() {
                let mut ops = Vec::new();
                if perms.is_admin {
                    ops.push("`/setup`");
                }
                if perms.can_manage_roles {
                    ops.push("`/role`");
                    if features.approval_enabled {
                        ops.push("`/setup-waiting-room`");
                    }
                }
                if perms.is_admin {
                    ops.push("`/promote`");
                    if features.tomato_enabled {
                        ops.push("`/tomato-admin`");
                    }
                    if features.qa_enabled
                        || features.suggestions_enabled
                        || features.ask_mod_enabled
                        || features.self_roles_enabled
                        || features.census_enabled
                    {
                        ops.push("`/setup-*-panel`");
                    }
                    if features.sam_enabled {
                        ops.push("`/sam-update`");
                        ops.push("`/sam-digest`");
                        ops.push("`/sam-exclude`");
                    }
                    if features.xp_enabled {
                        ops.push("`/xp`");
                    }
                }
                if perms.is_owner {
                    ops.push("`/sync`");
                    ops.push("`/shutdown`");
                }
                if !ops.is_empty() {
                    sections.push(format!("**⚙️ Admin & Ops:** {}", ops.join(" · ")));
                }
            }
            (
                Color::from_rgb(88, 101, 242),
                format!("## 📚 {bot_name} Commands"),
                format!(
                    "Pick a category below to see what's available, or run `/help command:<name>` for details on one command.\n\n{}",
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
            CreateSelectMenuOption::new("🧭 Core & Safety", "core")
                .default_selection(active_cat == "core"),
        ];
        if features.xp_enabled {
            options.push(
                CreateSelectMenuOption::new("✨ Levels & XP", "levels")
                    .default_selection(active_cat == "levels"),
            );
        }
        if features.has_games_category() {
            let game_opt_label = match (features.tomato_enabled, features.goose_enabled) {
                (true, true) => "🍅 Tomato Game & 🪿 Goose Chaos",
                (true, false) => "🍅 Tomato Game",
                _ => "🪿 Goose Chaos Events",
            };
            options.push(
                CreateSelectMenuOption::new(game_opt_label, "tomato")
                    .default_selection(active_cat == "tomato"),
            );
        }
        if perms.is_ww && features.welcome_wagon_enabled {
            options.push(
                CreateSelectMenuOption::new("👋 Welcome Wagon (Staff)", "welcome")
                    .default_selection(active_cat == "welcome"),
            );
        }
        if perms.has_mod_category() {
            options.push(
                CreateSelectMenuOption::new(
                    if features.sam_enabled {
                        "🛡️ Moderation & SAM (Staff)"
                    } else {
                        "🛡️ Moderation (Staff)"
                    },
                    "mod",
                )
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
            "-# Only showing enabled features & commands you can use · Menu expires after 2m.",
        ));
    } else {
        children.push(text("-# Run `/help` anytime to open the menu again."));
    }

    vec![container(accent, children)]
}

fn find_visible_slash_command<'a, U, E>(
    commands: &'a [poise::Command<U, E>],
    needle: &str,
    perms: &CallerPerms,
) -> Option<&'a poise::Command<U, E>> {
    commands
        .iter()
        .filter(|c| c.slash_action.is_some())
        .find(|c| {
            c.name.to_lowercase() == needle
                || c.subcommands
                    .iter()
                    .any(|s| format!("{} {}", c.name, s.name).to_lowercase() == needle)
        })
        .filter(|c| can_view_command(&c.name, perms))
}

/// Browse bot commands or look up details for a specific one
#[poise::command(slash_command)]
pub async fn help(
    ctx: BotContext<'_>,
    #[description = "Specific command to look up"]
    #[autocomplete = "autocomplete_help_commands"]
    #[max_length = 64]
    command: Option<String>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let perms = caller_roles(ctx).await;

    if let Some(cmd_name) = command {
        let needle = cmd_name.trim().trim_start_matches('/').to_lowercase();
        let Some(cmd) =
            find_visible_slash_command(&ctx.framework().options().commands, &needle, &perms)
        else {
            ctx.say(format!(
                "Couldn't find a command matching `/{needle}`. Run `/help` to see what's available."
            ))
            .await?;
            return Ok(());
        };

        let matched_sub = cmd
            .subcommands
            .iter()
            .find(|s| format!("{} {}", cmd.name, s.name).to_lowercase() == needle);
        if let Some(sub) = matched_sub
            && !can_view_subcommand(&cmd.name, &sub.name, &perms)
        {
            ctx.say(format!(
                "Couldn't find a command matching `/{needle}`. Run `/help` to see what's available."
            ))
            .await?;
            return Ok(());
        }

        let (title, desc, params_list, subs_list) = match matched_sub {
            Some(sub) => (
                format!("/{} {}", cmd.name, sub.name),
                sub.description.as_deref().unwrap_or("No description yet."),
                &sub.parameters,
                &sub.subcommands,
            ),
            None => (
                format!("/{}", cmd.name),
                cmd.description.as_deref().unwrap_or("No description yet."),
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
                    let desc = p.description.as_deref().unwrap_or("").trim();
                    if desc.is_empty() {
                        format!("• `{}` *({req})*", p.name)
                    } else {
                        format!("• `{}` *({req})* · {desc}", p.name)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            children.push(divider());
            children.push(text(format!("**Parameters**\n{params}")));
        }

        let visible_subs: Vec<_> = subs_list
            .iter()
            .filter(|s| can_view_subcommand(&cmd.name, &s.name, &perms))
            .collect();
        if !visible_subs.is_empty() {
            let subs = visible_subs
                .iter()
                .map(|s| {
                    let d = s.description.as_deref().unwrap_or("").trim();
                    if d.is_empty() {
                        format!("• `/{} {}`", cmd.name, s.name)
                    } else {
                        format!("• `/{} {}` · {d}", cmd.name, s.name)
                    }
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

    let bot_name = ctx
        .data()
        .bot_display_name(ctx.guild_id().map(|g| g.get()))
        .await;
    let features = load_guild_help_features(&ctx.data(), ctx.guild_id().map(|g| g.get())).await;
    let select_id = format!("help_cat_{}", ctx.id());
    let mut active_cat = "overview".to_string();
    let initial =
        render_help_hub_with_features(&perms, &features, &bot_name, &active_cat, Some(&select_id));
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
        perms = caller_roles_for_member(ctx, live_member.as_ref()).await;

        if let ComponentInteractionDataKind::StringSelect { values } = &comp.data.kind
            && let Some(val) = values.first()
        {
            active_cat = val.clone();
            let updated = render_help_hub_with_features(
                &perms,
                &features,
                &bot_name,
                &active_cat,
                Some(&select_id),
            );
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

    let final_card = render_help_hub_with_features(&perms, &features, &bot_name, &active_cat, None);
    edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn regular_member_perms() -> CallerPerms {
        CallerPerms {
            is_ww: false,
            is_mod: false,
            can_manage_roles: false,
            can_manage_channels: false,
            can_manage_messages: false,
            can_moderate_members: false,
            can_kick: false,
            can_ban: false,
            is_admin: false,
            is_owner: false,
        }
    }

    #[test]
    fn regular_members_can_discover_yellow_and_red_but_not_staff_flag_triage() {
        let member = regular_member_perms();
        assert!(can_view_command("yellow", &member));
        assert!(can_view_command("red", &member));
        assert!(!can_view_command("flags", &member));
        assert!(!can_view_command("flag-restrict", &member));
        assert!(!can_view_command("resolve-flag", &member));
        assert!(!can_view_command("reopen-flag", &member));

        let overview_json =
            serde_json::to_string(&render_help_hub(&member, "WLMNOP", "overview", None))
                .expect("serialize overview help");
        assert!(overview_json.contains("/yellow"));
        assert!(overview_json.contains("/red"));
        assert!(!overview_json.contains("/flags"));

        let core_json = serde_json::to_string(&render_help_hub(&member, "WLMNOP", "core", None))
            .expect("serialize core help");
        assert!(core_json.contains("/yellow"));
        assert!(core_json.contains("/red"));

        let mut mod_perms = regular_member_perms();
        mod_perms.is_mod = true;
        assert!(can_view_command("flags", &mod_perms));
        assert!(can_view_command("flag-restrict", &mod_perms));
        assert!(can_view_command("resolve-flag", &mod_perms));
        assert!(can_view_command("reopen-flag", &mod_perms));
    }

    fn full_owner_perms() -> CallerPerms {
        CallerPerms {
            is_ww: true,
            is_mod: true,
            can_manage_roles: true,
            can_manage_channels: true,
            can_manage_messages: true,
            can_moderate_members: true,
            can_kick: true,
            can_ban: true,
            is_admin: true,
            is_owner: true,
        }
    }

    #[test]
    fn help_documents_every_registered_slash_command_and_hides_context_menus() {
        let commands = crate::bot::all_commands();
        let member = regular_member_perms();
        let owner = full_owner_perms();

        // 1. Context menus (slash_action.is_none()) MUST NOT be discoverable via `/help command:<name>`
        //    so regular members cannot inspect staff context menus like `📋 Staff Dossier`.
        for cmd in commands.iter().filter(|c| c.slash_action.is_none()) {
            let needle = cmd.name.to_lowercase();
            assert!(
                find_visible_slash_command(&commands, &needle, &member).is_none(),
                "context menu `{}` leaked to regular member via /help command lookup",
                cmd.name
            );
            assert!(
                find_visible_slash_command(&commands, &needle, &owner).is_none(),
                "context menu `{}` should be excluded from slash-only /help command lookup",
                cmd.name
            );
        }

        // 2. Every registered slash command MUST appear in at least one /help category page.
        let mut all_pages = String::new();
        for cat in ["core", "levels", "tomato", "welcome", "mod", "admin"] {
            let rendered = serde_json::to_string(&render_help_hub(
                &owner,
                "WLMNOP",
                cat,
                Some("help_cat_test"),
            ))
            .expect("serialize help category");
            all_pages.push_str(&rendered);
            all_pages.push('\n');
        }
        for cmd in commands.iter().filter(|c| c.slash_action.is_some()) {
            let token = format!("/{}", cmd.name);
            assert!(
                all_pages.contains(&token),
                "registered slash command `{token}` is missing from /help category pages"
            );
        }

        // 3. Verify synced copy details (Goose label, /graduate params, /tomato-admin, member shortcuts)
        assert!(all_pages.contains("🍅 Tomato Game & 🪿 Goose Chaos"));
        assert!(all_pages.contains("/graduate @member [announce] [channel] [note] [dm_member]"));
        assert!(!all_pages.contains("player settings"));
        assert!(all_pages.contains("🍅 Toss Tomato"));
        assert!(all_pages.contains("✨ Check Rank"));
        assert!(!all_pages.contains("Support WLMN"));
    }

    #[test]
    fn help_filters_disabled_modules_and_uses_guild_organization_name() {
        let member = regular_member_perms();
        let minimal = GuildHelpFeatures {
            approval_enabled: false,
            welcome_wagon_enabled: false,
            self_roles_enabled: false,
            census_enabled: false,
            qa_enabled: false,
            suggestions_enabled: false,
            ask_mod_enabled: false,
            donations_enabled: false,
            xp_enabled: false,
            tomato_enabled: false,
            goose_enabled: false,
            sam_enabled: false,
            organization_name: "Acme Guild".to_string(),
        };
        let overview_json = serde_json::to_string(&render_help_hub_with_features(
            &member,
            &minimal,
            "HelperBot",
            "overview",
            Some("sel"),
        ))
        .expect("serialize minimal overview");
        assert!(overview_json.contains("/yellow"));
        assert!(overview_json.contains("/help"));
        assert!(!overview_json.contains("/tomato"));
        assert!(!overview_json.contains("/donate"));
        assert!(!overview_json.contains("/qa"));
        assert!(!overview_json.contains("/suggest"));
        assert!(!overview_json.contains("/ask-a-mod"));
        assert!(!overview_json.contains("/pronouns"));
        assert!(!overview_json.contains("/roles"));
        assert!(!overview_json.contains("/census"));
        assert!(!overview_json.contains("/rank"));
        assert!(!overview_json.contains("/goose"));

        let mut with_donations = minimal.clone();
        with_donations.donations_enabled = true;
        let core_json = serde_json::to_string(&render_help_hub_with_features(
            &member,
            &with_donations,
            "HelperBot",
            "core",
            None,
        ))
        .expect("serialize core with donations");
        assert!(core_json.contains("Support Acme Guild"));
        assert!(!core_json.contains("WLMN"));
    }
}

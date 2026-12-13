use std::cmp::Reverse;
use std::collections::HashSet;

use ::serenity::small_fixed_array::FixedString;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelId, Color, ComponentInteraction, ComponentInteractionDataKind,
    CreateAllowedMentions, CreateButton, CreateComponent, CreateSelectMenu, CreateSelectMenuKind,
    CreateSelectMenuOption, EditInteractionResponse, EmojiId, Guild, GuildChannel, GuildId,
    GuildMemberFlags, Interaction, Member, MessageFlags, Permissions, ReactionType, Role, RoleId,
    UserId,
};
use tracing::{info, warn};

use crate::bot::ui::{
    button_row, container, divider, pagination_row, safe_v2_text, select_row, send_v2_deferred,
    text, unicode_emoji, v2_channel_message,
};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::guilds::ResolvedGuildConfig;
use crate::db::onboarding::self_roles::{self, SelfRoleGroupWithOptions};
use crate::serde_snowflake::{from_db_id, truncate_chars};
use crate::state::AppState;

pub const ROLES_CUSTOM_ID_PREFIX: &str = "roles:";
const GROUPS_PER_PAGE: usize = 3;

/// Shared strict permission denylist for cosmetic self-assignable roles and automatic XP level
/// milestone reward roles. Blocks all administrative, moderation, audit, expression, and event
/// management permissions.
pub fn dangerous_self_role_permissions() -> Permissions {
    Permissions::ADMINISTRATOR
        | Permissions::MANAGE_GUILD
        | Permissions::MANAGE_ROLES
        | Permissions::MANAGE_CHANNELS
        | Permissions::KICK_MEMBERS
        | Permissions::BAN_MEMBERS
        | Permissions::MODERATE_MEMBERS
        | Permissions::MANAGE_MESSAGES
        | Permissions::MENTION_EVERYONE
        | Permissions::MANAGE_WEBHOOKS
        | Permissions::VIEW_AUDIT_LOG
        | Permissions::MANAGE_THREADS
        | Permissions::MANAGE_NICKNAMES
        | Permissions::MUTE_MEMBERS
        | Permissions::DEAFEN_MEMBERS
        | Permissions::MOVE_MEMBERS
        | Permissions::MANAGE_EVENTS
        | Permissions::CREATE_EVENTS
        | Permissions::MANAGE_GUILD_EXPRESSIONS
}

/// Reject moderation/restriction role names (`Muted`, `Quarantine`, `Jailed`, `Restricted`, etc.)
/// from ever being exposed as self-assignable or automatic XP reward roles.
pub fn validate_self_assignable_role_name(role_name: &str) -> Result<(), &'static str> {
    if super::is_restricted_role_name(role_name) {
        return Err(
            "Moderation restriction roles (such as Muted, Quarantine, or Jailed) cannot be self-assigned or granted as automatic rewards.",
        );
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub struct SelfAssignableRoleCheckInput {
    pub guild_id: u64,
    pub role_id: u64,
    pub managed: bool,
    pub permissions: Permissions,
    pub role_position: i16,
    pub bot_top_rank: Option<(i16, Reverse<u64>)>,
    pub supporter_role_id: Option<u64>,
    pub splatted_role_id: Option<u64>,
}

/// Pure, unit-testable guardrail validating that a role is safe for self-assignment via `/roles`
/// or Onboarding Census. Rejects `@everyone`, managed/bot/booster roles, system/staff/supporter/
/// splatted roles, any role carrying moderation or management permissions, and any role at or
/// above the bot's top role.
pub fn validate_self_assignable_role_attrs(
    input: &SelfAssignableRoleCheckInput,
    gcfg: &ResolvedGuildConfig,
) -> Result<(), &'static str> {
    if input.role_id == input.guild_id || input.managed {
        return Err(
            "Pick a regular server role (not @everyone or a managed bot/booster integration role).",
        );
    }
    if gcfg.is_system_role(input.role_id) {
        return Err("System, staff, and onboarding access roles cannot be made self-assignable.");
    }
    if gcfg.restricted_role_ids.contains(&input.role_id) {
        return Err(
            "Moderation restriction roles cannot be self-assigned or granted as automatic rewards.",
        );
    }
    if input.supporter_role_id == Some(input.role_id) {
        return Err(
            "The Givebutter Supporter role is managed automatically and cannot be self-assigned.",
        );
    }
    if input.splatted_role_id == Some(input.role_id) {
        return Err(
            "The cosmetic Splatted role is managed by Tomato Game and cannot be self-assigned.",
        );
    }
    if input
        .permissions
        .intersects(dangerous_self_role_permissions())
    {
        return Err(
            "For safety, self-assignable roles cannot have admin, moderation, or management permissions.",
        );
    }
    let Some(bot_top) = input.bot_top_rank else {
        return Err("The bot's highest role must sit above this role so it can assign it.");
    };
    let target_rank = (input.role_position, Reverse(input.role_id));
    if bot_top <= target_rank {
        return Err("The bot's highest role must sit above this role so it can assign it.");
    }
    Ok(())
}

pub async fn resolve_reserved_extra_roles(
    state: &AppState,
    guild_id: u64,
) -> (Option<u64>, Option<u64>) {
    let env_supporter = if state.config.guild_id == Some(guild_id) {
        state.config.supporter_role_id
    } else {
        None
    };
    let supporter_role_id = db::donations::get_settings(&state.pool, guild_id, "", env_supporter)
        .await
        .ok()
        .and_then(|s| s.supporter_role_id)
        .and_then(from_db_id)
        .map(|nz| nz.get())
        .or(env_supporter);

    let gcfg = state.guild_config(guild_id).await;
    let splatted_role_id = gcfg.tomato_splatted_role_id;
    (supporter_role_id, splatted_role_id)
}

pub fn validate_self_assignable_role_in_guild(
    guild: &Guild,
    bot_id: UserId,
    role: &Role,
    gcfg: &ResolvedGuildConfig,
    supporter_role_id: Option<u64>,
    splatted_role_id: Option<u64>,
) -> Result<(), &'static str> {
    if super::is_restricted_role(role.id.get(), Some(&role.name), gcfg) {
        return Err(
            "Moderation restriction roles (such as Muted, Quarantine, or Jailed) cannot be self-assigned or granted as automatic rewards.",
        );
    }
    let bot_top_rank = guild.members.get(&bot_id).and_then(|bm| {
        bm.roles
            .iter()
            .filter_map(|r| {
                guild
                    .roles
                    .get(r)
                    .map(|rl| (rl.position, Reverse(rl.id.get())))
            })
            .max()
    });
    validate_self_assignable_role_attrs(
        &SelfAssignableRoleCheckInput {
            guild_id: guild.id.get(),
            role_id: role.id.get(),
            managed: role.managed(),
            permissions: role.permissions,
            role_position: role.position,
            bot_top_rank,
            supporter_role_id,
            splatted_role_id,
        },
        gcfg,
    )
}

pub(crate) async fn is_guild_admin(ctx: BotContext<'_>) -> bool {
    let state = ctx.data();
    if state.config.bot_owner_ids.contains(&ctx.author().id.get()) {
        return true;
    }
    let Some(guild_id) = ctx.guild_id() else {
        return false;
    };
    let Some(member) = ctx.author_member().await else {
        return false;
    };
    ctx.cache().guild(guild_id).is_some_and(|g| {
        g.owner_id == member.user.id || g.member_permissions(&member).administrator()
    })
}

/// Pure, unit-testable eligibility guard for `/roles` and `/census` self-service role pickers.
/// Blocks bots, pending/guest members, members holding any moderation restriction role
/// (`Muted`, `Quarantine`, `Jailed`, `Restricted`), unapproved waiting-room holders, and
/// stranded roleless joiners whenever `approval_enabled && approval_member_role_id.is_some()`.
///
/// Legacy wrapper passing `member_joined_at = None` (fails closed under `new_joins_only`).
pub fn check_member_self_service_eligible_attrs(
    is_bot: bool,
    is_pending: bool,
    is_guest: bool,
    has_restricted_role: bool,
    is_staff_or_owner: bool,
    member_roles: &[RoleId],
    gcfg: &ResolvedGuildConfig,
) -> Result<(), &'static str> {
    check_member_self_service_eligible_attrs_with_join(
        is_bot,
        is_pending,
        is_guest,
        has_restricted_role,
        is_staff_or_owner,
        member_roles,
        None,
        gcfg,
    )
}

/// Pure, unit-testable eligibility guard for `/roles` and `/census` self-service role pickers,
/// honoring `audit_only` and explicit `new_joins_only` grandfathering cutoffs for existing
/// server members while keeping bot/pending/guest/restricted/`@Unapproved` blocks unconditional.
#[allow(clippy::too_many_arguments)]
pub fn check_member_self_service_eligible_attrs_with_join(
    is_bot: bool,
    is_pending: bool,
    is_guest: bool,
    has_restricted_role: bool,
    is_staff_or_owner: bool,
    member_roles: &[RoleId],
    member_joined_at: Option<chrono::DateTime<chrono::Utc>>,
    gcfg: &ResolvedGuildConfig,
) -> Result<(), &'static str> {
    if is_bot {
        return Err("Bots cannot use self-service role pickers.");
    }
    if is_pending || is_guest {
        return Err("Please complete server onboarding before picking roles.");
    }
    if has_restricted_role {
        return Err(
            "Your account currently has a moderation restriction role and cannot use self-service role pickers.",
        );
    }
    if gcfg.approval_enabled {
        let has_unapproved = gcfg
            .approval_unapproved_role_id
            .is_some_and(|rid| member_roles.contains(&RoleId::new(rid)));
        if has_unapproved {
            return Err(
                "Please finish waiting-room approval before picking self-assignable roles.",
            );
        }
        if !is_staff_or_owner
            && !super::is_member_grandfathered_for_access(member_joined_at, has_unapproved, gcfg)
            && gcfg
                .approval_member_role_id
                .is_some_and(|rid| !member_roles.contains(&RoleId::new(rid)))
        {
            return Err(
                "Please finish waiting-room approval before picking self-assignable roles.",
            );
        }
    }
    Ok(())
}

pub(crate) fn check_member_self_service_eligible(
    cache: &serenity::Cache,
    guild_id: GuildId,
    member: &Member,
    config: &crate::config::AppConfig,
    gcfg: &ResolvedGuildConfig,
) -> Result<(), &'static str> {
    let has_restricted = super::member_has_restricted_role(cache, guild_id, &member.roles, gcfg);
    let is_staff_or_owner = config.bot_owner_ids.contains(&member.user.id.get())
        || cache.guild(guild_id).is_some_and(|g| {
            g.owner_id == member.user.id
                || super::is_staff_member(
                    config,
                    gcfg,
                    member.user.id.get(),
                    &member.roles,
                    g.member_permissions(member),
                )
        });
    let joined_at = super::member_joined_at_utc(member).or_else(|| {
        cache.guild(guild_id).and_then(|g| {
            g.members
                .get(&member.user.id)
                .and_then(super::member_joined_at_utc)
        })
    });
    check_member_self_service_eligible_attrs_with_join(
        member.user.bot(),
        member.pending(),
        member.flags.contains(GuildMemberFlags::IS_GUEST),
        has_restricted,
        is_staff_or_owner,
        &member.roles,
        joined_at,
        gcfg,
    )
}

/// Build the persistent Components V2 panel posted into a channel by `/setup-roles-panel` or the dashboard.
pub fn build_roles_panel_v2<'a>(
    guild_id: u64,
    guild_name: &str,
    title: Option<&str>,
    description: Option<&str>,
    groups: &[SelfRoleGroupWithOptions],
) -> Vec<CreateComponent<'a>> {
    let heading = title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 120))
        .unwrap_or_else(|| format!("Pick Your Roles in {guild_name}"));
    let intro = description
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 600))
        .unwrap_or_else(|| {
            "Choose optional ping, topic, and interest roles at your own pace. Clicking below opens a private menu with your current roles already selected."
                .to_string()
        });

    let mut children = vec![
        text(format!("## 🏷️ {heading}")),
        text(safe_v2_text(&intro, 700)),
    ];

    let active_groups: Vec<&SelfRoleGroupWithOptions> = groups
        .iter()
        .filter(|g| g.group.is_enabled && !g.options.is_empty())
        .collect();
    if !active_groups.is_empty() {
        let summary_lines: Vec<String> = active_groups
            .iter()
            .take(10)
            .map(|g| {
                let mode_tag = if g.group.selection_mode == "single" {
                    "pick 1"
                } else {
                    "pick any"
                };
                format!(
                    "• **{}** ({} options · {mode_tag})",
                    g.group.name,
                    g.options.len()
                )
            })
            .collect();
        children.push(divider());
        children.push(text(safe_v2_text(&summary_lines.join("\n"), 1_500)));
    }

    children.push(divider());
    children.push(button_row(vec![
        CreateButton::new(format!("roles:open:{guild_id}"))
            .label("Pick Your Roles")
            .emoji(unicode_emoji("🏷️"))
            .style(ButtonStyle::Primary),
    ]));
    children.push(text(
        "-# Tip: You can also run `/roles` anywhere in this server.",
    ));

    vec![container(Color::from_rgb(15, 118, 129), children)]
}

pub async fn post_roles_panel(
    http: &serenity::Http,
    pool: &sqlx::PgPool,
    guild_id: u64,
    channel_id: ChannelId,
    guild_name: &str,
    title: Option<&str>,
    description: Option<&str>,
) -> Result<serenity::model::channel::Message, BotError> {
    let groups = self_roles::list_groups_with_options(pool, guild_id, true).await?;
    let card = build_roles_panel_v2(guild_id, guild_name, title, description, &groups);
    let message = channel_id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await?;
    Ok(message)
}

/// Parse a stored emoji string into a valid Discord `ReactionType`, supporting both standard
/// Unicode emojis and Discord custom emojis (`<:name:id>` / `<a:name:id>`). Returns `None` for
/// invalid text/shortcodes so select menu payloads never trigger Discord HTTP 400 (`50035`).
pub fn parse_discord_emoji(raw: &str) -> Option<ReactionType> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((animated, name, id)) = crate::db::onboarding::parse_custom_emoji_parts(trimmed) {
        return Some(ReactionType::Custom {
            animated,
            id: EmojiId::new(id),
            name: Some(FixedString::from_str_trunc(name)),
        });
    }
    if crate::db::onboarding::is_valid_unicode_emoji(trimmed) {
        return Some(unicode_emoji(trimmed));
    }
    None
}

/// Build the personalized ephemeral self-role picker for a specific member.
pub fn render_member_roles_picker<'a>(
    guild_id: u64,
    guild_name: &str,
    groups: &[SelfRoleGroupWithOptions],
    member_roles: &HashSet<u64>,
    page: usize,
    feedback: Option<&str>,
) -> Vec<CreateComponent<'a>> {
    let valid_groups: Vec<&SelfRoleGroupWithOptions> = groups
        .iter()
        .filter(|g| g.group.is_enabled && !g.options.is_empty())
        .collect();

    if valid_groups.is_empty() {
        return vec![container(
            Color::LIGHT_GREY,
            vec![text(format!(
                "### 🏷️ Self-Assignable Roles · {guild_name}\nNo self-assignable role groups are configured yet. Ask a server admin to set them up in **Welcome Wagon → Self-Roles & Census**."
            ))],
        )];
    }

    let total_pages = valid_groups.len().div_ceil(GROUPS_PER_PAGE).max(1);
    let current_page = page.clamp(1, total_pages);
    let start = (current_page - 1) * GROUPS_PER_PAGE;
    let slice = &valid_groups[start.min(valid_groups.len())..];

    let mut children = vec![text(format!(
        "### 🏷️ Self-Assignable Roles · {guild_name}\nPick or uncheck roles in any dropdown below. Your currently held roles are already pre-selected."
    ))];

    if let Some(note) = feedback.map(str::trim).filter(|s| !s.is_empty()) {
        children.push(divider());
        children.push(text(safe_v2_text(note, 600)));
    }

    for entry in slice.iter().take(GROUPS_PER_PAGE) {
        children.push(divider());
        let mode_hint = if entry.group.selection_mode == "single" {
            "Pick up to 1"
        } else {
            "Pick any"
        };
        let header = if entry.group.description.is_empty() {
            format!("**{}** · _{mode_hint}_", entry.group.name)
        } else {
            format!(
                "**{}** · _{mode_hint}_\n{}",
                entry.group.name, entry.group.description
            )
        };
        children.push(text(safe_v2_text(&header, 400)));

        let options: Vec<CreateSelectMenuOption<'a>> = entry
            .options
            .iter()
            .take(25)
            .map(|opt| {
                let is_held = opt.role_id > 0 && member_roles.contains(&(opt.role_id as u64));
                let mut item = CreateSelectMenuOption::new(
                    truncate_chars(&opt.label, 95),
                    opt.role_id.to_string(),
                )
                .default_selection(is_held);
                if !opt.description.is_empty() {
                    item = item.description(truncate_chars(&opt.description, 95));
                }
                if let Some(emoji) = opt.emoji.as_deref().and_then(parse_discord_emoji) {
                    item = item.emoji(emoji);
                }
                item
            })
            .collect();

        let max_vals = if entry.group.selection_mode == "single" {
            1u8
        } else {
            (entry.group.max_selections.clamp(1, 25) as usize).min(options.len().max(1)) as u8
        };

        let menu = CreateSelectMenu::new(
            format!("roles:pick:{guild_id}:{}:{current_page}", entry.group.id),
            CreateSelectMenuKind::String {
                options: options.into(),
            },
        )
        .placeholder(truncate_chars(
            &format!("Choose {}...", entry.group.name),
            120,
        ))
        .min_values(0)
        .max_values(max_vals);

        children.push(select_row(menu));
    }

    if total_pages > 1 {
        children.push(divider());
        children.push(pagination_row(
            format!(
                "roles:page:{guild_id}:{}",
                current_page.saturating_sub(1).max(1)
            ),
            format!("roles:noop:{guild_id}:{current_page}"),
            format!(
                "roles:page:{guild_id}:{}",
                (current_page + 1).min(total_pages)
            ),
            current_page as i64,
            total_pages as i64,
        ));
    }

    vec![container(Color::from_rgb(15, 118, 129), children)]
}

/// Pick your own optional ping, topic, and interest roles in this server.
#[poise::command(slash_command, guild_only, rename = "roles")]
pub async fn roles(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    let gid = guild_id.get();
    let gcfg = state.guild_config(gid).await;

    let Ok(member) = guild_id.member(ctx.http(), ctx.author().id).await else {
        send_v2_deferred(
            ctx,
            vec![container(
                Color::RED,
                vec![text(
                    "### ⚠️ Could Not Verify Membership\nPlease try running `/roles` again in a moment.",
                )],
            )],
            CreateAllowedMentions::new(),
        )
        .await?;
        return Ok(());
    };

    if let Err(msg) =
        check_member_self_service_eligible(ctx.cache(), guild_id, &member, &state.config, &gcfg)
    {
        send_v2_deferred(
            ctx,
            vec![container(
                Color::GOLD,
                vec![text(format!("### ⏳ Not Yet Available\n{msg}"))],
            )],
            CreateAllowedMentions::new(),
        )
        .await?;
        return Ok(());
    }

    let groups = self_roles::list_groups_with_options(&state.pool, gid, true).await?;
    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "this server".to_string());
    let held: HashSet<u64> = member.roles.iter().map(|r| r.get()).collect();
    let card = render_member_roles_picker(gid, &guild_name, &groups, &held, 1, None);
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Admin-only: post a permanent self-assignable role picker panel in a channel.
#[poise::command(
    slash_command,
    guild_only,
    rename = "setup-roles-panel",
    default_member_permissions = "ADMINISTRATOR"
)]
pub async fn setup_roles_panel(
    ctx: BotContext<'_>,
    #[description = "Channel to post the role picker panel in (defaults to here)"] channel: Option<
        GuildChannel,
    >,
    #[description = "Optional custom panel heading"] title: Option<String>,
    #[description = "Optional custom description"] description: Option<String>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if !is_guild_admin(ctx).await {
        send_v2_deferred(
            ctx,
            vec![container(
                Color::RED,
                vec![text(
                    "### 🔒 Admin Only\nOnly server administrators can post a role picker panel.",
                )],
            )],
            CreateAllowedMentions::new(),
        )
        .await?;
        return Ok(());
    }

    let state = ctx.data();
    let gid = guild_id.get();

    // Prerequisite check: ensure at least one active self-role group with options is configured.
    let active_groups = self_roles::list_groups_with_options(&state.pool, gid, true).await?;
    if !active_groups.iter().any(|g| !g.options.is_empty()) {
        let setup_link = crate::bot::dashboard_guild_url(&state, gid, "configuration")
            .map(|u| format!(" ([Open Dashboard]({u}))"))
            .unwrap_or_default();
        send_v2_deferred(
            ctx,
            vec![container(
                Color::GOLD,
                vec![text(format!(
                    "### ⚠️ No Self-Assignable Roles Configured\nAdd at least one active role group with options in the Staff Dashboard{setup_link} before posting the role picker panel."
                ))],
            )],
            CreateAllowedMentions::new(),
        )
        .await?;
        return Ok(());
    }

    let target_channel = match crate::bot::resolve_panel_target_channel(
        ctx.cache(),
        ctx.framework().bot_id(),
        guild_id,
        channel.as_ref(),
        None,
        ctx.channel_id(),
    ) {
        Ok((cid, _)) => cid,
        Err(msg) => {
            send_v2_deferred(
                ctx,
                vec![container(
                    Color::GOLD,
                    vec![text(format!("### ⚠️ Invalid Channel\n{msg}"))],
                )],
                CreateAllowedMentions::new(),
            )
            .await?;
            return Ok(());
        }
    };

    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "this server".to_string());

    match post_roles_panel(
        ctx.http(),
        &state.pool,
        gid,
        target_channel,
        &guild_name,
        title.as_deref(),
        description.as_deref(),
    )
    .await
    {
        Ok(_) => {
            let _ = db::admin_audit::record(
                &state.pool,
                audit_entry(
                    ctx,
                    gid,
                    AuditCategory::Onboarding,
                    "onboarding.self_role_panel_posted",
                    format!(
                        "Posted self-roles panel in channel {}",
                        target_channel.get()
                    ),
                )
                .target(
                    AuditTargetType::Channel,
                    target_channel.get().to_string(),
                    format!("#{}", target_channel.get()),
                )
                .details(serde_json::json!({
                    "channel_id": target_channel.get().to_string(),
                })),
            )
            .await;
            info!(
                guild_id = gid,
                channel_id = target_channel.get(),
                "Posted self-roles panel"
            );
            send_v2_deferred(
                ctx,
                vec![container(
                    Color::DARK_GREEN,
                    vec![text(format!(
                        "### ✅ Role Picker Panel Posted\nPosted the persistent role picker panel in <#{}>.",
                        target_channel.get()
                    ))],
                )],
                CreateAllowedMentions::new(),
            )
            .await?;
        }
        Err(err) => {
            warn!(guild_id = gid, channel_id = target_channel.get(), error = %err, "Failed to post self-roles panel");
            send_v2_deferred(
                ctx,
                vec![container(
                    Color::RED,
                    vec![text(
                        "### ⚠️ Could Not Post Panel\nCheck that I have **View Channel** and **Send Messages** permissions in that channel.",
                    )],
                )],
                CreateAllowedMentions::new(),
            )
            .await?;
        }
    }
    Ok(())
}

async fn edit_comp_v2<'a>(
    http: &serenity::Http,
    comp: &ComponentInteraction,
    components: Vec<CreateComponent<'a>>,
) {
    if let Err(err) = comp
        .edit_response(
            http,
            EditInteractionResponse::new()
                .flags(MessageFlags::IS_COMPONENTS_V2)
                .components(components)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await
    {
        warn!(custom_id = %comp.data.custom_id, error = %err, "Failed to edit self-roles interaction response");
    }
}

/// Global persistent dispatcher for all `roles:*` component interactions.
pub async fn handle_self_roles_interaction(
    ctx: &serenity::Context,
    interaction: &Interaction,
    state: &AppState,
) -> bool {
    let Interaction::Component(comp) = interaction else {
        return false;
    };
    let cid = comp.data.custom_id.as_str();
    if !cid.starts_with(ROLES_CUSTOM_ID_PREFIX) {
        return false;
    }

    let parts: Vec<&str> = cid.split(':').collect();
    if parts.len() < 3 {
        return true;
    }
    let action = parts[1];
    let Ok(gid) = parts[2].parse::<u64>() else {
        return true;
    };
    if gid == 0 || !state.is_guild_allowed(gid) {
        return true;
    }
    if let Some(event_gid) = comp.guild_id
        && event_gid.get() != gid
    {
        return true;
    }

    let guild_id = GuildId::new(gid);
    let user_id = comp.user.id;
    let gcfg = state.guild_config(gid).await;

    match action {
        "open" => {
            let _ = comp.defer_ephemeral(&ctx.http).await;
            let Ok(member) = guild_id.member(&ctx.http, user_id).await else {
                edit_comp_v2(
                    &ctx.http,
                    comp,
                    vec![container(
                        Color::RED,
                        vec![text(
                            "### ⚠️ Could Not Verify Membership\nPlease try again in a moment.",
                        )],
                    )],
                )
                .await;
                return true;
            };
            if let Err(msg) = check_member_self_service_eligible(
                &ctx.cache,
                guild_id,
                &member,
                &state.config,
                &gcfg,
            ) {
                edit_comp_v2(
                    &ctx.http,
                    comp,
                    vec![container(
                        Color::GOLD,
                        vec![text(format!("### ⏳ Not Yet Available\n{msg}"))],
                    )],
                )
                .await;
                return true;
            }
            let groups = self_roles::list_groups_with_options(&state.pool, gid, true)
                .await
                .unwrap_or_default();
            let guild_name = ctx
                .cache
                .guild(guild_id)
                .map(|g| g.name.to_string())
                .unwrap_or_else(|| "this server".to_string());
            let held: HashSet<u64> = member.roles.iter().map(|r| r.get()).collect();
            let card = render_member_roles_picker(gid, &guild_name, &groups, &held, 1, None);
            edit_comp_v2(&ctx.http, comp, card).await;
        }
        "page" => {
            let _ = comp.defer(&ctx.http).await;
            let page = parts
                .get(3)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1);
            let Ok(member) = guild_id.member(&ctx.http, user_id).await else {
                edit_comp_v2(
                    &ctx.http,
                    comp,
                    vec![container(
                        Color::RED,
                        vec![text(
                            "### ⚠️ Could Not Verify Membership\nYou need to be a current member of this server to browse self-assignable roles.",
                        )],
                    )],
                )
                .await;
                return true;
            };
            if let Err(msg) = check_member_self_service_eligible(
                &ctx.cache,
                guild_id,
                &member,
                &state.config,
                &gcfg,
            ) {
                edit_comp_v2(
                    &ctx.http,
                    comp,
                    vec![container(
                        Color::GOLD,
                        vec![text(format!("### ⏳ Not Yet Available\n{msg}"))],
                    )],
                )
                .await;
                return true;
            }
            let groups = self_roles::list_groups_with_options(&state.pool, gid, true)
                .await
                .unwrap_or_default();
            let guild_name = ctx
                .cache
                .guild(guild_id)
                .map(|g| g.name.to_string())
                .unwrap_or_else(|| "this server".to_string());
            let held: HashSet<u64> = member.roles.iter().map(|r| r.get()).collect();
            let card = render_member_roles_picker(gid, &guild_name, &groups, &held, page, None);
            edit_comp_v2(&ctx.http, comp, card).await;
        }
        "pick" => {
            let _ = comp.defer(&ctx.http).await;
            let Some(group_id) = parts.get(3).and_then(|s| s.parse::<i64>().ok()) else {
                return true;
            };
            let page = parts
                .get(4)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1);
            let selected_values: Vec<String> = match &comp.data.kind {
                ComponentInteractionDataKind::StringSelect { values } => {
                    values.iter().map(|s| s.to_string()).collect()
                }
                _ => return true,
            };

            let Ok(member) = guild_id.member(&ctx.http, user_id).await else {
                edit_comp_v2(
                    &ctx.http,
                    comp,
                    vec![container(
                        Color::RED,
                        vec![text(
                            "### ⚠️ Could Not Verify Membership\nPlease try again in a moment.",
                        )],
                    )],
                )
                .await;
                return true;
            };
            if let Err(msg) = check_member_self_service_eligible(
                &ctx.cache,
                guild_id,
                &member,
                &state.config,
                &gcfg,
            ) {
                edit_comp_v2(
                    &ctx.http,
                    comp,
                    vec![container(
                        Color::GOLD,
                        vec![text(format!("### ⏳ Not Yet Available\n{msg}"))],
                    )],
                )
                .await;
                return true;
            }

            let Ok(Some(group_data)) =
                self_roles::get_group_with_options(&state.pool, gid, group_id).await
            else {
                edit_comp_v2(
                    &ctx.http,
                    comp,
                    vec![container(
                        Color::GOLD,
                        vec![text("### ⚠️ Role Group Removed\nThat role group is no longer configured. Run `/roles` to refresh.")],
                    )],
                )
                .await;
                return true;
            };
            if !group_data.group.is_enabled {
                edit_comp_v2(
                    &ctx.http,
                    comp,
                    vec![container(
                        Color::GOLD,
                        vec![text("### ⚠️ Role Group Disabled\nThat role group is currently disabled. Run `/roles` to see active role groups.")],
                    )],
                )
                .await;
                return true;
            }

            let (supporter_role_id, splatted_role_id) =
                resolve_reserved_extra_roles(state, gid).await;
            let reward_role_ids: HashSet<u64> =
                db::levels::list_level_role_rewards(&state.pool, gid)
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|r| from_db_id(r.role_id).map(|nz| nz.get()))
                    .collect();
            let bot_id = ctx.cache.current_user().id;

            let option_role_ids: HashSet<u64> = group_data
                .options
                .iter()
                .filter_map(|o| (o.role_id > 0).then_some(o.role_id as u64))
                .collect();
            let mut desired: HashSet<u64> = selected_values
                .iter()
                .filter_map(|s| s.parse::<u64>().ok())
                .filter(|rid| option_role_ids.contains(rid))
                .collect();
            if group_data.group.selection_mode == "single"
                && desired.len() > 1
                && let Some(&first) = desired.iter().next()
            {
                desired.clear();
                desired.insert(first);
            }

            let mut held: HashSet<u64> = member.roles.iter().map(|r| r.get()).collect();
            let to_add: Vec<u64> = desired
                .iter()
                .copied()
                .filter(|rid| !held.contains(rid))
                .collect();
            let to_remove: Vec<u64> = option_role_ids
                .iter()
                .copied()
                .filter(|rid| held.contains(rid) && !desired.contains(rid))
                .collect();

            let mut added_labels: Vec<String> = Vec::new();
            let mut removed_labels: Vec<String> = Vec::new();
            let mut skipped_errors: Vec<String> = Vec::new();

            let label_for = |rid: u64| -> String {
                group_data
                    .options
                    .iter()
                    .find(|o| o.role_id == rid as i64)
                    .map(|o| o.label.clone())
                    .unwrap_or_else(|| format!("<@&{rid}>"))
            };

            for rid in to_add {
                if reward_role_ids.contains(&rid) {
                    skipped_errors.push(format!(
                        "**{}** is an earned XP milestone role and cannot be self-assigned",
                        label_for(rid)
                    ));
                    continue;
                }
                let valid = ctx.cache.guild(guild_id).map(|g| {
                    g.roles.get(&RoleId::new(rid)).map(|role| {
                        validate_self_assignable_role_in_guild(
                            &g,
                            bot_id,
                            role,
                            &gcfg,
                            supporter_role_id,
                            splatted_role_id,
                        )
                    })
                });
                match valid {
                    Some(Some(Ok(()))) => {
                        match member
                            .add_role(
                                &ctx.http,
                                RoleId::new(rid),
                                Some("Self-assignable role picker (/roles)"),
                            )
                            .await
                        {
                            Ok(()) => {
                                held.insert(rid);
                                added_labels.push(label_for(rid));
                            }
                            Err(err) => {
                                warn!(guild_id = gid, role_id = rid, error = %err, "Failed adding self-role");
                                skipped_errors.push(format!("Couldn't add **{}**", label_for(rid)));
                            }
                        }
                    }
                    _ => {
                        skipped_errors.push(format!(
                            "**{}** is currently blocked by role safety checks",
                            label_for(rid)
                        ));
                    }
                }
            }

            for rid in to_remove {
                if reward_role_ids.contains(&rid) {
                    skipped_errors.push(format!(
                        "**{}** is an earned XP milestone role and cannot be changed here",
                        label_for(rid)
                    ));
                    continue;
                }
                let valid = ctx.cache.guild(guild_id).map(|g| {
                    g.roles.get(&RoleId::new(rid)).map(|role| {
                        validate_self_assignable_role_in_guild(
                            &g,
                            bot_id,
                            role,
                            &gcfg,
                            supporter_role_id,
                            splatted_role_id,
                        )
                    })
                });
                match valid {
                    Some(Some(Ok(()))) => {
                        match member
                            .remove_role(
                                &ctx.http,
                                RoleId::new(rid),
                                Some("Self-assignable role picker (/roles)"),
                            )
                            .await
                        {
                            Ok(()) => {
                                held.remove(&rid);
                                removed_labels.push(label_for(rid));
                            }
                            Err(err) => {
                                warn!(guild_id = gid, role_id = rid, error = %err, "Failed removing self-role");
                                skipped_errors
                                    .push(format!("Couldn't remove **{}**", label_for(rid)));
                            }
                        }
                    }
                    _ => {
                        skipped_errors.push(format!(
                            "**{}** is currently blocked by role safety checks",
                            label_for(rid)
                        ));
                    }
                }
            }

            let mut summary_parts = Vec::new();
            if !added_labels.is_empty() {
                summary_parts.push(format!("✅ **Added:** {}", added_labels.join(", ")));
            }
            if !removed_labels.is_empty() {
                summary_parts.push(format!("➖ **Removed:** {}", removed_labels.join(", ")));
            }
            if !skipped_errors.is_empty() {
                summary_parts.push(format!("⚠️ {}", skipped_errors.join(" · ")));
            }
            let feedback = if summary_parts.is_empty() {
                format!(
                    "ℹ️ No role changes needed for **{}**.",
                    group_data.group.name
                )
            } else {
                summary_parts.join("\n")
            };

            let groups = self_roles::list_groups_with_options(&state.pool, gid, true)
                .await
                .unwrap_or_default();
            let guild_name = ctx
                .cache
                .guild(guild_id)
                .map(|g| g.name.to_string())
                .unwrap_or_else(|| "this server".to_string());
            let card =
                render_member_roles_picker(gid, &guild_name, &groups, &held, page, Some(&feedback));
            edit_comp_v2(&ctx.http, comp, card).await;
        }
        _ => {
            let _ = comp.defer(&ctx.http).await;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, Utc};

    use super::*;

    fn approval_guild_config(
        policy: &str,
        grandfathered_before: Option<String>,
        setup_completed_at: Option<String>,
    ) -> ResolvedGuildConfig {
        ResolvedGuildConfig {
            guild_id: 100,
            approval_enabled: true,
            approval_waiting_room_channel_id: Some(500),
            approval_unapproved_role_id: Some(200),
            approval_member_role_id: Some(201),
            approval_existing_member_policy: policy.to_string(),
            approval_grandfathered_before: grandfathered_before,
            setup_completed_at,
            ..Default::default()
        }
    }

    #[test]
    fn self_service_gate_allows_grandfathered_and_audit_only_while_preserving_security_blocks() {
        let cutoff = Utc::now() - Duration::days(1);
        let cutoff_iso = cutoff.to_rfc3339();
        let veteran_joined = Some(cutoff - Duration::days(14));
        let newcomer_joined = Some(cutoff + Duration::minutes(10));
        let unapproved = RoleId::new(200);
        let vip_role = RoleId::new(999);

        // Instant Cutoff (`new_joins_only` + `approval_grandfathered_before`):
        let gcfg = approval_guild_config("new_joins_only", Some(cutoff_iso.clone()), None);
        // Pre-cutoff veteran without @Member (roleless or holding VIP role) -> allowed!
        assert!(
            check_member_self_service_eligible_attrs_with_join(
                false,
                false,
                false,
                false,
                false,
                &[],
                veteran_joined,
                &gcfg,
            )
            .is_ok()
        );
        assert!(
            check_member_self_service_eligible_attrs_with_join(
                false,
                false,
                false,
                false,
                false,
                &[vip_role],
                veteran_joined,
                &gcfg,
            )
            .is_ok()
        );
        // Restricted role, @Unapproved, pending, guest, bot -> ALWAYS blocked!
        assert!(
            check_member_self_service_eligible_attrs_with_join(
                false,
                false,
                false,
                true,
                false,
                &[vip_role],
                veteran_joined,
                &gcfg,
            )
            .is_err()
        );
        assert!(
            check_member_self_service_eligible_attrs_with_join(
                false,
                false,
                false,
                false,
                false,
                &[unapproved],
                veteran_joined,
                &gcfg,
            )
            .is_err()
        );
        assert!(
            check_member_self_service_eligible_attrs_with_join(
                false,
                true,
                false,
                false,
                false,
                &[],
                veteran_joined,
                &gcfg,
            )
            .is_err()
        );
        assert!(
            check_member_self_service_eligible_attrs_with_join(
                false,
                false,
                true,
                false,
                false,
                &[],
                veteran_joined,
                &gcfg,
            )
            .is_err()
        );
        // Post-cutoff newcomer and unknown joined_at -> blocked!
        assert!(
            check_member_self_service_eligible_attrs_with_join(
                false,
                false,
                false,
                false,
                false,
                &[],
                newcomer_joined,
                &gcfg,
            )
            .is_err()
        );
        assert!(
            check_member_self_service_eligible_attrs_with_join(
                false,
                false,
                false,
                false,
                false,
                &[],
                None,
                &gcfg,
            )
            .is_err()
        );

        // No cutoff (`None`) -> fails closed even for old members!
        let gcfg_no_cutoff = approval_guild_config("new_joins_only", None, None);
        assert!(
            check_member_self_service_eligible_attrs_with_join(
                false,
                false,
                false,
                false,
                false,
                &[],
                veteran_joined,
                &gcfg_no_cutoff,
            )
            .is_err()
        );

        // `audit_only` allows missing @Member, still blocks restricted and @Unapproved!
        let gcfg_audit = approval_guild_config("audit_only", None, None);
        assert!(
            check_member_self_service_eligible_attrs_with_join(
                false,
                false,
                false,
                false,
                false,
                &[],
                newcomer_joined,
                &gcfg_audit,
            )
            .is_ok()
        );
        assert!(
            check_member_self_service_eligible_attrs_with_join(
                false,
                false,
                false,
                true,
                false,
                &[],
                veteran_joined,
                &gcfg_audit,
            )
            .is_err()
        );
        assert!(
            check_member_self_service_eligible_attrs_with_join(
                false,
                false,
                false,
                false,
                false,
                &[unapproved],
                veteran_joined,
                &gcfg_audit,
            )
            .is_err()
        );

        // `enforce_all` blocks pre-cutoff veterans without @Member!
        let gcfg_enforce = approval_guild_config("enforce_all", Some(cutoff_iso), None);
        assert!(
            check_member_self_service_eligible_attrs_with_join(
                false,
                false,
                false,
                false,
                false,
                &[],
                veteran_joined,
                &gcfg_enforce,
            )
            .is_err()
        );
    }
}

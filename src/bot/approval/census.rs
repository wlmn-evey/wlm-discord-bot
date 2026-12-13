use std::collections::HashSet;
use std::time::Duration;

use crate::db::onboarding::census::grants::{self, Action, Grant};
use crate::state::DiscordHandle;

use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, ChannelId, Color, ComponentInteraction, ComponentInteractionDataKind,
    CreateAllowedMentions, CreateButton, CreateComponent, CreateSelectMenu, CreateSelectMenuKind,
    CreateSelectMenuOption, EditInteractionResponse, GuildChannel, GuildId, Interaction,
    MessageFlags, RoleId,
};
use tracing::{info, warn};

use crate::bot::ui::{
    button_row, container, divider, pagination_row, safe_v2_text, select_row, send_v2_deferred,
    text, unicode_emoji, v2_channel_message,
};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::onboarding::census::{self, CensusCategoryWithOptions, CensusSettingsRow};
use crate::serde_snowflake::{from_db_id, truncate_chars};
use crate::state::AppState;

use super::self_roles::{
    check_member_self_service_eligible, is_guild_admin, parse_discord_emoji,
    validate_self_assignable_role_in_guild,
};

pub const CENSUS_CUSTOM_ID_PREFIX: &str = "census:";
const CATEGORIES_PER_PAGE: usize = 3;

/// Button embedded inside the Welcome DM (and persistent channel panels) to open the Census.
pub fn build_welcome_dm_census_button<'a>(guild_id: u64) -> CreateButton<'a> {
    CreateButton::new(format!("census:open:{guild_id}"))
        .label("Complete Onboarding Census")
        .emoji(unicode_emoji("📋"))
        .style(ButtonStyle::Primary)
}

/// Build the persistent Components V2 panel posted into a channel by `/setup-census-panel` or the dashboard.
pub fn build_census_panel_v2<'a>(
    guild_id: u64,
    guild_name: &str,
    settings: &CensusSettingsRow,
    categories: &[CensusCategoryWithOptions],
) -> Vec<CreateComponent<'a>> {
    let mut children = vec![
        text(format!("## 📋 Community Onboarding Census · {guild_name}")),
        text(safe_v2_text(&settings.intro_text, 600)),
    ];

    let active_cats: Vec<&CensusCategoryWithOptions> = categories
        .iter()
        .filter(|c| c.category.is_enabled && !c.options.is_empty())
        .collect();
    if !active_cats.is_empty() {
        let lines: Vec<String> = active_cats
            .iter()
            .take(10)
            .map(|c| {
                let mode = if c.category.selection_mode == "single" {
                    "pick 1"
                } else {
                    "pick any"
                };
                format!("• **{}** ({mode})", c.category.name)
            })
            .collect();
        children.push(divider());
        children.push(text(safe_v2_text(&lines.join("\n"), 1_200)));
    }

    children.push(divider());
    children.push(button_row(vec![build_welcome_dm_census_button(guild_id)]));
    children.push(text(
        "-# Completely optional. You can update or clear your answers anytime with `/census`.",
    ));

    vec![container(Color::from_rgb(15, 118, 129), children)]
}

pub async fn post_census_panel(
    http: &serenity::Http,
    pool: &sqlx::PgPool,
    guild_id: u64,
    channel_id: ChannelId,
    guild_name: &str,
) -> Result<serenity::model::channel::Message, BotError> {
    let settings = census::get_settings(pool, guild_id).await?;
    let categories = census::list_categories_with_options(pool, guild_id, true).await?;
    let card = build_census_panel_v2(guild_id, guild_name, &settings, &categories);
    let message = channel_id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await?;
    Ok(message)
}

pub fn render_member_census_picker<'a>(
    guild_id: u64,
    guild_name: &str,
    settings: &CensusSettingsRow,
    categories: &[CensusCategoryWithOptions],
    selected_option_ids: &HashSet<i64>,
    page: usize,
    feedback: Option<&str>,
) -> Vec<CreateComponent<'a>> {
    render_picker(
        guild_id,
        guild_name,
        settings,
        categories,
        (selected_option_ids, 0),
        page,
        feedback,
    )
}

fn render_picker<'a>(
    guild_id: u64,
    guild_name: &str,
    settings: &CensusSettingsRow,
    categories: &[CensusCategoryWithOptions],
    (selected_option_ids, revision): (&HashSet<i64>, i64),
    page: usize,
    feedback: Option<&str>,
) -> Vec<CreateComponent<'a>> {
    let active_cats: Vec<&CensusCategoryWithOptions> = categories
        .iter()
        .filter(|c| c.category.is_enabled && !c.options.is_empty())
        .collect();

    if !settings.enabled || active_cats.is_empty() {
        return vec![container(
            Color::LIGHT_GREY,
            vec![text(format!(
                "### 📋 Onboarding Census · {guild_name}\nThe onboarding census is not currently enabled for this server."
            ))],
        )];
    }

    let total_pages = active_cats.len().div_ceil(CATEGORIES_PER_PAGE).max(1);
    let current_page = page.clamp(1, total_pages);
    let start = (current_page - 1) * CATEGORIES_PER_PAGE;
    let slice = &active_cats[start.min(active_cats.len())..];

    let mut children = vec![
        text(format!("### 📋 Onboarding Census · {guild_name}")),
        text(safe_v2_text(&settings.intro_text, 500)),
    ];

    if let Some(note) = feedback.map(str::trim).filter(|s| !s.is_empty()) {
        children.push(divider());
        children.push(text(safe_v2_text(note, 600)));
    }

    for entry in slice.iter().take(CATEGORIES_PER_PAGE) {
        children.push(divider());
        let mode_hint = if entry.category.selection_mode == "single" {
            "Pick up to 1"
        } else {
            "Pick any"
        };
        let header = if entry.category.prompt.is_empty() {
            format!("**{}** · _{mode_hint}_", entry.category.name)
        } else {
            format!(
                "**{}** · _{mode_hint}_\n{}",
                entry.category.name, entry.category.prompt
            )
        };
        children.push(text(safe_v2_text(&header, 400)));

        let options: Vec<CreateSelectMenuOption<'a>> = entry
            .options
            .iter()
            .take(25)
            .map(|opt| {
                let mut item =
                    CreateSelectMenuOption::new(truncate_chars(&opt.label, 95), opt.id.to_string())
                        .default_selection(selected_option_ids.contains(&opt.id));
                if !opt.description.is_empty() {
                    item = item.description(truncate_chars(&opt.description, 95));
                }
                if let Some(emoji) = opt.emoji.as_deref().and_then(parse_discord_emoji) {
                    item = item.emoji(emoji);
                }
                item
            })
            .collect();

        let max_vals = if entry.category.selection_mode == "single" {
            1u8
        } else {
            (entry.category.max_selections.clamp(1, 25) as usize).min(options.len().max(1)) as u8
        };

        let menu = CreateSelectMenu::new(
            format!(
                "census:pick:{guild_id}:{}:{current_page}:{revision}",
                entry.category.id
            ),
            CreateSelectMenuKind::String {
                options: options.into(),
            },
        )
        .placeholder(truncate_chars(
            &format!("Choose {}...", entry.category.name),
            120,
        ))
        .min_values(0)
        .max_values(max_vals);

        children.push(select_row(menu));
    }

    children.push(divider());
    if total_pages > 1 {
        children.push(pagination_row(
            format!(
                "census:page:{guild_id}:{}",
                current_page.saturating_sub(1).max(1)
            ),
            format!("census:noop:{guild_id}:{current_page}"),
            format!(
                "census:page:{guild_id}:{}",
                (current_page + 1).min(total_pages)
            ),
            current_page as i64,
            total_pages as i64,
        ));
    }
    children.push(button_row(vec![
        CreateButton::new(format!("census:clear:{guild_id}:{current_page}"))
            .label("Delete Answers and Pause")
            .emoji(unicode_emoji("🧹"))
            .style(ButtonStyle::Secondary)
            .disabled(selected_option_ids.is_empty()),
    ]));
    children.push(text(
        "-# Saving answers records your optional `census_data` privacy consent. You can clear answers or export/erase your data anytime via `/privacy`.",
    ));

    vec![container(Color::from_rgb(15, 118, 129), children)]
}

/// Complete or update your optional server Onboarding Census answers & mapped roles.
#[poise::command(slash_command, guild_only, rename = "census")]
pub async fn census_cmd(ctx: BotContext<'_>) -> Result<(), BotError> {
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
                    "### ⚠️ Could Not Verify Membership\nPlease try again in a moment.",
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
    if state
        .is_privacy_restricted(gid, ctx.author().id.get(), "census_data")
        .await
    {
        send_v2_deferred(
            ctx,
            vec![container(
                Color::GOLD,
                vec![text(
                    "### 🛡️ Census Data Paused\nYou have paused or revoked `census_data` consent for this server, so new census responses are blocked and any previous answers were cleared.\n\nRe-enable `census_data` in **Member Privacy Settings** or via `/privacy consent` if you want to participate again.",
                )],
            )],
            CreateAllowedMentions::new(),
        )
        .await?;
        return Ok(());
    }

    let settings = census::get_settings(&state.pool, gid).await?;
    let categories = census::list_categories_with_options(&state.pool, gid, true).await?;
    let (selected, revision) =
        census::picker_snapshot(&state.pool, gid, ctx.author().id.get()).await?;
    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "this server".to_string());

    let card = render_picker(
        gid,
        &guild_name,
        &settings,
        &categories,
        (&selected, revision),
        1,
        None,
    );
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Admin-only: post a permanent Onboarding Census panel in a channel.
#[poise::command(
    slash_command,
    guild_only,
    rename = "setup-census-panel",
    default_member_permissions = "ADMINISTRATOR"
)]
pub async fn setup_census_panel(
    ctx: BotContext<'_>,
    #[description = "Channel to post the Onboarding Census panel in (defaults to here)"]
    channel: Option<GuildChannel>,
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
                    "### 🔒 Admin Only\nOnly server administrators can post a Census panel.",
                )],
            )],
            CreateAllowedMentions::new(),
        )
        .await?;
        return Ok(());
    }

    let state = ctx.data();
    let gid = guild_id.get();

    // Prerequisite check: ensure Onboarding Census is enabled and has active options.
    let census_cfg = db::onboarding::census::get_settings(&state.pool, gid).await?;
    let active_cats =
        db::onboarding::census::list_categories_with_options(&state.pool, gid, true).await?;
    if !census_cfg.enabled || !active_cats.iter().any(|c| !c.options.is_empty()) {
        let setup_link = crate::bot::dashboard_guild_url(&state, gid, "configuration")
            .map(|u| format!(" ([Open Dashboard]({u}))"))
            .unwrap_or_default();
        send_v2_deferred(
            ctx,
            vec![container(
                Color::GOLD,
                vec![text(format!(
                    "### ⚠️ Onboarding Census Not Ready\nEnable **Onboarding Census** and add at least one active question with options in the Staff Dashboard{setup_link} before posting the panel."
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

    match post_census_panel(ctx.http(), &state.pool, gid, target_channel, &guild_name).await {
        Ok(_) => {
            let _ = db::admin_audit::record(
                &state.pool,
                audit_entry(
                    ctx,
                    gid,
                    AuditCategory::Onboarding,
                    "onboarding.census_panel_posted",
                    format!(
                        "Posted Onboarding Census panel in channel {}",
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
                "Posted Onboarding Census panel"
            );
            send_v2_deferred(
                ctx,
                vec![container(
                    Color::DARK_GREEN,
                    vec![text(format!(
                        "### ✅ Census Panel Posted\nPosted the persistent Onboarding Census panel in <#{}>.",
                        target_channel.get()
                    ))],
                )],
                CreateAllowedMentions::new(),
            )
            .await?;
        }
        Err(err) => {
            warn!(guild_id = gid, channel_id = target_channel.get(), error = %err, "Failed to post Census panel");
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
        warn!(custom_id = %comp.data.custom_id, error = %err, "Failed to edit Census interaction response");
    }
}

/// Global persistent dispatcher for all `census:*` component interactions (both guild channels & DMs).
pub async fn handle_census_interaction(
    ctx: &serenity::Context,
    interaction: &Interaction,
    state: &AppState,
) -> bool {
    let Interaction::Component(comp) = interaction else {
        return false;
    };
    let cid = comp.data.custom_id.as_str();
    if !cid.starts_with(CENSUS_CUSTOM_ID_PREFIX) {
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
    // Explicit guild allowlist verification (crucial for DM interactions where comp.guild_id is None).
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

    let guild_name = ctx
        .cache
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "this server".to_string());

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
                            "### ⚠️ Server Membership Required\nYou need to be a current member of that server to complete its onboarding census.",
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
            if state
                .is_privacy_restricted(gid, user_id.get(), "census_data")
                .await
            {
                edit_comp_v2(
                    &ctx.http,
                    comp,
                    vec![container(
                        Color::GOLD,
                        vec![text(
                            "### 🛡️ Census Data Paused\nYou have paused or revoked `census_data` consent for this server, so census submissions are currently disabled.\n\nRe-enable `census_data` in **Member Privacy Settings** or via `/privacy consent` if you want to participate again.",
                        )],
                    )],
                )
                .await;
                return true;
            }
            let settings = census::get_settings(&state.pool, gid)
                .await
                .unwrap_or_else(|_| CensusSettingsRow::default_for(gid));
            let categories = census::list_categories_with_options(&state.pool, gid, true)
                .await
                .unwrap_or_default();
            let Ok((selected, revision)) =
                census::picker_snapshot(&state.pool, gid, user_id.get()).await
            else {
                edit_comp_v2(&ctx.http, comp, vec![container(Color::GOLD, vec![text(
                    "Could not refresh your answers. Reopen `/census` to check your selections.",
                )])]).await;
                return true;
            };
            let card = render_picker(
                gid,
                &guild_name,
                &settings,
                &categories,
                (&selected, revision),
                1,
                None,
            );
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
                            "### ⚠️ Server Membership Required\nYou need to be a current member of that server to view its onboarding census.",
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
            if state
                .is_privacy_restricted(gid, user_id.get(), "census_data")
                .await
            {
                edit_comp_v2(
                    &ctx.http,
                    comp,
                    vec![container(
                        Color::GOLD,
                        vec![text(
                            "### 🛡️ Census Data Paused\nYou have paused or revoked `census_data` consent for this server.\n\nRe-enable `census_data` in **Member Privacy Settings** or via `/privacy consent` if you want to participate again.",
                        )],
                    )],
                )
                .await;
                return true;
            }
            let settings = census::get_settings(&state.pool, gid)
                .await
                .unwrap_or_else(|_| CensusSettingsRow::default_for(gid));
            let categories = census::list_categories_with_options(&state.pool, gid, true)
                .await
                .unwrap_or_default();
            let Ok((selected, revision)) =
                census::picker_snapshot(&state.pool, gid, user_id.get()).await
            else {
                edit_comp_v2(&ctx.http, comp, vec![container(Color::GOLD, vec![text(
                    "Could not refresh your answers. Reopen `/census` to check your selections.",
                )])]).await;
                return true;
            };
            let card = render_picker(
                gid,
                &guild_name,
                &settings,
                &categories,
                (&selected, revision),
                page,
                None,
            );
            edit_comp_v2(&ctx.http, comp, card).await;
        }
        "pick" => {
            let _ = comp.defer(&ctx.http).await;
            let Some(category_id) = parts.get(3).and_then(|s| s.parse::<i64>().ok()) else {
                return true;
            };
            let page = parts
                .get(4)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1);
            let selected_option_ids: Vec<i64> = match &comp.data.kind {
                ComponentInteractionDataKind::StringSelect { values } => values
                    .iter()
                    .filter_map(|s| s.parse::<i64>().ok())
                    .collect(),
                _ => return true,
            };

            let Ok(member) = guild_id.member(&ctx.http, user_id).await else {
                edit_comp_v2(
                    &ctx.http,
                    comp,
                    vec![container(
                        Color::RED,
                        vec![text(
                            "### ⚠️ Server Membership Required\nYou need to be a current member of that server to update census answers.",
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
            if state
                .is_privacy_restricted(gid, user_id.get(), "census_data")
                .await
            {
                edit_comp_v2(
                    &ctx.http,
                    comp,
                    vec![container(
                        Color::GOLD,
                        vec![text(
                            "### 🛡️ Census Data Paused\nYou have paused or revoked `census_data` consent for this server, so new census selections cannot be saved.\n\nRe-enable `census_data` in **Member Privacy Settings** or via `/privacy consent` first.",
                        )],
                    )],
                )
                .await;
                return true;
            }

            let current_settings = match census::get_settings(&state.pool, gid).await {
                Ok(s) => s,
                Err(err) => {
                    warn!(guild_id = gid, error = %err, "Failed loading census settings during census:pick");
                    edit_comp_v2(
                        &ctx.http,
                        comp,
                        vec![container(
                            Color::RED,
                            vec![text(format!(
                                "### ⚠️ Could Not Save Selection\n{}",
                                err.user_message()
                            ))],
                        )],
                    )
                    .await;
                    return true;
                }
            };
            if !current_settings.enabled {
                edit_comp_v2(
                    &ctx.http,
                    comp,
                    vec![container(
                        Color::GOLD,
                        vec![text(
                            "### ⚠️ Census Disabled\nThe onboarding census is not currently enabled for this server.",
                        )],
                    )],
                )
                .await;
                return true;
            }

            let Ok(Some(cat_data)) =
                census::get_category_with_options(&state.pool, gid, category_id).await
            else {
                edit_comp_v2(
                    &ctx.http,
                    comp,
                    vec![container(
                        Color::GOLD,
                        vec![text(
                            "### ⚠️ Category Removed\nThat census question is no longer active. Run `/census` to refresh.",
                        )],
                    )],
                )
                .await;
                return true;
            };
            if !cat_data.category.is_enabled {
                edit_comp_v2(
                    &ctx.http,
                    comp,
                    vec![container(
                        Color::GOLD,
                        vec![text(
                            "### ⚠️ Category Disabled\nThat census question is currently disabled. Run `/census` to refresh.",
                        )],
                    )],
                )
                .await;
                return true;
            }

            let Some(revision) = parts.get(5).and_then(|s| s.parse::<i64>().ok()) else {
                edit_comp_v2(
                    &ctx.http,
                    comp,
                    vec![container(
                        Color::GOLD,
                        vec![text(
                            "This census picker expired. Reopen `/census` to continue.",
                        )],
                    )],
                )
                .await;
                return true;
            };
            let saved = match census::replace_responses_at_revision(
                &state.pool,
                gid,
                user_id.get(),
                category_id,
                &selected_option_ids,
                Some(revision),
            )
            .await
            {
                Ok(v) => v,
                Err(err) => {
                    warn!(
                        guild_id = gid,
                        category_id,
                        user_id = user_id.get(),
                        error = %err,
                        "Failed saving census response"
                    );
                    edit_comp_v2(
                        &ctx.http,
                        comp,
                        vec![container(
                            Color::RED,
                            vec![text(format!(
                                "### ⚠️ Could Not Save Selection\n{}",
                                err.user_message()
                            ))],
                        )],
                    )
                    .await;
                    return true;
                }
            };

            // Sync optional Discord roles mapped to this category's options safely.
            let saved_set: HashSet<i64> = saved.iter().copied().collect();
            let desired_roles: HashSet<u64> = cat_data
                .options
                .iter()
                .filter(|o| saved_set.contains(&o.id))
                .filter_map(|o| o.role_id.and_then(|r| (r > 0).then_some(r as u64)))
                .collect();
            let mut note = format!("✅ Saved your **{}** selection.", cat_data.category.name);
            let mut skipped = false;
            let mut added = 0;
            for role_id in desired_roles {
                // Never assume we own a role the member held before this submission.
                if member.roles.contains(&RoleId::new(role_id)) {
                    continue;
                }
                let grant = Grant {
                    guild_id: gid as i64,
                    user_id: user_id.get() as i64,
                    role_id: role_id as i64,
                };
                let Some(handle) = state.discord_handle().await else {
                    skipped = true;
                    break;
                };
                match sync_role(state, &handle, grant, true).await {
                    Ok(Some(Action::Add)) => added += 1,
                    Ok(_) => skipped = true,
                    Err(_) => {
                        warn!(
                            guild_id = gid,
                            "Census role grant skipped or awaiting reconciliation"
                        );
                        skipped = true;
                    }
                }
            }
            if added > 0 {
                note.push_str(&format!(" Added {added} role(s)."));
            }
            if skipped {
                note.push_str(
                    " Some roles could not be assigned. Check your roles or contact a moderator.",
                );
            }
            if census::pending_role_cleanup_count(&state.pool, gid, user_id.get())
                .await
                .is_ok_and(|n| n > 0)
            {
                note.push_str(" Cleanup of previous roles is pending.");
            }

            let settings = census::get_settings(&state.pool, gid)
                .await
                .unwrap_or_else(|_| CensusSettingsRow::default_for(gid));
            let categories = census::list_categories_with_options(&state.pool, gid, true)
                .await
                .unwrap_or_default();
            let Ok((selected, revision)) =
                census::picker_snapshot(&state.pool, gid, user_id.get()).await
            else {
                edit_comp_v2(&ctx.http, comp, vec![container(Color::GOLD, vec![text(
                    "Could not refresh your answers. Reopen `/census` to check your selections.",
                )])]).await;
                return true;
            };
            let card = render_picker(
                gid,
                &guild_name,
                &settings,
                &categories,
                (&selected, revision),
                page,
                Some(&note),
            );
            edit_comp_v2(&ctx.http, comp, card).await;
        }
        "clear" => {
            let _ = comp.defer(&ctx.http).await;
            let mut items = vec![text("### Delete your census answers and pause collection?")];
            items.push(text(db::privacy::opt_out_persistence_notice("census_data")));
            items.push(button_row(vec![
                CreateButton::new(format!("census:confirm_clear:{gid}"))
                    .label("Delete answers and pause")
                    .style(ButtonStyle::Danger),
                CreateButton::new(format!("census:page:{gid}:1"))
                    .label("Cancel")
                    .style(ButtonStyle::Secondary),
            ]));
            edit_comp_v2(&ctx.http, comp, vec![container(Color::GOLD, items)]).await;
        }
        "confirm_clear" => {
            let _ = comp.defer(&ctx.http).await;
            // One transaction covers withdrawal, local and peer answers and all cleanup work.
            let result = db::privacy::revoke_consent_for_guild(
                &state.pool,
                gid,
                user_id.get(),
                "census_data",
            )
            .await;
            let (color, message) = match result {
                Ok(_) => (
                    Color::DARK_GREEN,
                    "### Census answers deleted\nCollection is paused across servers sharing this preference. Removal of bot-assigned roles can take longer. If an older role remains visible, ask a moderator to review it. Use `/privacy consent` to re-enable the census.",
                ),
                Err(_) => {
                    warn!(guild_id = gid, "Failed clearing census answers and consent");
                    (
                        Color::RED,
                        "### Could not clear your census answers\nPlease try again or check Privacy Settings.",
                    )
                }
            };
            edit_comp_v2(&ctx.http, comp, vec![container(color, vec![text(message)])]).await;
        }
        _ => {
            let _ = comp.defer(&ctx.http).await;
        }
    }
    true
}

/// Only the interactive picker may request a fresh role. The restart worker is
/// limited to verifying uncertain grants and removing bot-owned assignments.
async fn sync_role(
    state: &AppState,
    handle: &DiscordHandle,
    grant: Grant,
    new_grant: bool,
) -> anyhow::Result<Option<Action>> {
    let gid = grant.guild_id as u64;
    let guild = GuildId::new(gid);
    let uid = serenity::UserId::new(grant.user_id as u64);
    let rid = RoleId::new(grant.role_id as u64);
    anyhow::ensure!(state.is_guild_allowed(gid), "Server outside bot allowlist");
    let member = match handle.http.get_member(guild, uid).await {
        Ok(member) => Some(member),
        Err(serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(resp)))
            if resp.error.code.0 == 10007 =>
        {
            None
        }
        Err(err) => return Err(err.into()),
    };
    let held = member.as_ref().is_some_and(|m| m.roles.contains(&rid));
    if new_grant && (held || member.is_none()) {
        return Ok(None);
    }

    if new_grant || held {
        // The fallback config used by presentation code cannot authorize a role write.
        let cfg = db::guilds::load_resolved_guild_config(&state.pool, &state.config, gid).await?;
        anyhow::ensure!(cfg.is_active && !cfg.rehearsal_mode, "Server is not live");
        if new_grant && let Some(member) = &member {
            check_member_self_service_eligible(&handle.cache, guild, member, &state.config, &cfg)
                .map_err(anyhow::Error::msg)?;
        }
        let default_supporter = if state.config.guild_id == Some(gid) {
            state.config.supporter_role_id
        } else {
            None
        };
        let supporter = db::donations::get_settings(&state.pool, gid, "", default_supporter)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .supporter_role_id
            .and_then(from_db_id)
            .map(|n| n.get())
            .or(default_supporter);
        let bot_id = handle.cache.current_user().id;
        let allowed = handle.cache.guild(guild).is_some_and(|g| {
            g.roles.get(&rid).is_some_and(|role| {
                validate_self_assignable_role_in_guild(
                    &g,
                    bot_id,
                    role,
                    &cfg,
                    supporter,
                    cfg.tomato_splatted_role_id,
                )
                .is_ok()
            })
        });
        anyhow::ensure!(allowed, "Role safety or hierarchy check failed");
    }
    if new_grant && !grant.reserve(&state.pool).await? {
        return Ok(None);
    }

    let mut tx = state.pool.begin().await?;
    let Some(action) = grant.plan(&mut tx, new_grant, held).await? else {
        return Ok(None);
    };
    // Keep the member lock until Discord acknowledges the single mutation. Bound the
    // wait to avoid starving the pool. A timeout leaves the committed retry marker.
    let deadline = Duration::from_secs(8);
    match action {
        Action::Add => {
            tokio::time::timeout(
                deadline,
                handle
                    .http
                    .add_member_role(guild, uid, rid, Some("Onboarding Census role sync")),
            )
            .await??
        }
        Action::Remove => {
            tokio::time::timeout(
                deadline,
                handle
                    .http
                    .remove_member_role(guild, uid, rid, Some("Cleared census answers")),
            )
            .await??
        }
        Action::Keep | Action::Forget => {}
    }
    grant.finish(tx, action).await?;
    Ok(Some(action))
}

pub fn spawn_census_role_worker(state: AppState) {
    let worker = state.clone();
    state.spawn_tracked(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(10));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = worker.shutdown.cancelled() => break,
                _ = interval.tick() => {}
            }
            let Some(handle) = worker.discord_handle().await else {
                continue;
            };
            for _ in 0..25 {
                if worker.shutdown.is_cancelled() {
                    return;
                }
                let grant = match grants::claim_due(&worker.pool).await {
                    Ok(Some(grant)) => grant,
                    Ok(None) => break,
                    Err(err) => {
                        warn!(error = %err, "Unable to claim pending census role cleanup");
                        break;
                    }
                };
                if sync_role(&worker, &handle, grant, false).await.is_err() {
                    warn!(guild_id = grant.guild_id, "Census role cleanup pending. Check bot permissions, role safety and Discord connectivity. Will retry.");
                }
            }
        }
    });
}

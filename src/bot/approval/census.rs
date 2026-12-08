use std::collections::HashSet;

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
    resolve_reserved_extra_roles, validate_self_assignable_role_in_guild,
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
) -> Result<(), BotError> {
    let settings = census::get_settings(pool, guild_id).await?;
    let categories = census::list_categories_with_options(pool, guild_id, true).await?;
    let card = build_census_panel_v2(guild_id, guild_name, &settings, &categories);
    channel_id
        .widen()
        .send_message(http, v2_channel_message(card, CreateAllowedMentions::new()))
        .await?;
    Ok(())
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
                "census:pick:{guild_id}:{}:{current_page}",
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
            .label("Clear My Answers")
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
    let selected =
        census::get_member_selected_option_ids(&state.pool, gid, ctx.author().id.get()).await?;
    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "this server".to_string());

    let card =
        render_member_census_picker(gid, &guild_name, &settings, &categories, &selected, 1, None);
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
        Ok(()) => {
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
            let selected = census::get_member_selected_option_ids(&state.pool, gid, user_id.get())
                .await
                .unwrap_or_default();
            let card = render_member_census_picker(
                gid,
                &guild_name,
                &settings,
                &categories,
                &selected,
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
            let selected = census::get_member_selected_option_ids(&state.pool, gid, user_id.get())
                .await
                .unwrap_or_default();
            let card = render_member_census_picker(
                gid,
                &guild_name,
                &settings,
                &categories,
                &selected,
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

            if !selected_option_ids.is_empty()
                && let Err(err) = db::privacy::consents::grant_consent(
                    &state.pool,
                    &gcfg.privacy_scope_key,
                    user_id.get(),
                    "census_data",
                    "onboarding",
                )
                .await
            {
                warn!(
                    guild_id = gid,
                    user_id = user_id.get(),
                    error = %err,
                    "Failed recording census_data GDPR consent before saving census selection"
                );
                edit_comp_v2(
                    &ctx.http,
                    comp,
                    vec![container(
                        Color::RED,
                        vec![text(
                            "### ⚠️ Could Not Record Privacy Consent\nSomething went wrong recording your `census_data` consent, so your selection was not saved. Please try again in a moment.",
                        )],
                    )],
                )
                .await;
                return true;
            }

            let saved = match census::replace_member_category_responses(
                &state.pool,
                gid,
                user_id.get(),
                category_id,
                &selected_option_ids,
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
            let category_roles: HashSet<u64> = cat_data
                .options
                .iter()
                .filter_map(|o| o.role_id.and_then(|r| (r > 0).then_some(r as u64)))
                .collect();

            let held: HashSet<u64> = member.roles.iter().map(|r| r.get()).collect();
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

            let mut roles_added = 0usize;
            let mut roles_removed = 0usize;
            let mut roles_skipped = 0usize;

            for rid in desired_roles.iter().copied().filter(|r| !held.contains(r)) {
                if reward_role_ids.contains(&rid) {
                    roles_skipped += 1;
                    continue;
                }
                let allowed = ctx.cache.guild(guild_id).is_some_and(|g| {
                    g.roles.get(&RoleId::new(rid)).is_some_and(|role| {
                        validate_self_assignable_role_in_guild(
                            &g,
                            bot_id,
                            role,
                            &gcfg,
                            supporter_role_id,
                            splatted_role_id,
                        )
                        .is_ok()
                    })
                });
                if allowed
                    && member
                        .add_role(
                            &ctx.http,
                            RoleId::new(rid),
                            Some("Onboarding Census role sync"),
                        )
                        .await
                        .is_ok()
                {
                    roles_added += 1;
                } else {
                    roles_skipped += 1;
                }
            }

            for rid in category_roles
                .iter()
                .copied()
                .filter(|r| held.contains(r) && !desired_roles.contains(r))
            {
                if reward_role_ids.contains(&rid) {
                    roles_skipped += 1;
                    continue;
                }
                let allowed = ctx.cache.guild(guild_id).is_some_and(|g| {
                    g.roles.get(&RoleId::new(rid)).is_some_and(|role| {
                        validate_self_assignable_role_in_guild(
                            &g,
                            bot_id,
                            role,
                            &gcfg,
                            supporter_role_id,
                            splatted_role_id,
                        )
                        .is_ok()
                    })
                });
                if allowed
                    && member
                        .remove_role(
                            &ctx.http,
                            RoleId::new(rid),
                            Some("Onboarding Census role sync"),
                        )
                        .await
                        .is_ok()
                {
                    roles_removed += 1;
                } else {
                    roles_skipped += 1;
                }
            }

            let mut note = format!("✅ Saved your **{}** selection.", cat_data.category.name);
            if roles_added > 0 || roles_removed > 0 {
                note.push_str(&format!(
                    " Synced roles (+{roles_added} / -{roles_removed})."
                ));
            }
            if roles_skipped > 0 {
                note.push_str(" (Some mapped roles were skipped by safety checks.)");
            }

            let settings = census::get_settings(&state.pool, gid)
                .await
                .unwrap_or_else(|_| CensusSettingsRow::default_for(gid));
            let categories = census::list_categories_with_options(&state.pool, gid, true)
                .await
                .unwrap_or_default();
            let all_selected =
                census::get_member_selected_option_ids(&state.pool, gid, user_id.get())
                    .await
                    .unwrap_or_default();
            let card = render_member_census_picker(
                gid,
                &guild_name,
                &settings,
                &categories,
                &all_selected,
                page,
                Some(&note),
            );
            edit_comp_v2(&ctx.http, comp, card).await;
        }
        "clear" => {
            let _ = comp.defer(&ctx.http).await;
            let page = parts
                .get(3)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1);
            let (deleted, mapped_roles) = match census::clear_member_responses(
                &state.pool,
                gid,
                user_id.get(),
            )
            .await
            {
                Ok(res) => res,
                Err(err) => {
                    warn!(
                        guild_id = gid,
                        user_id = user_id.get(),
                        error = %err,
                        "Failed clearing census responses"
                    );
                    edit_comp_v2(
                            &ctx.http,
                            comp,
                            vec![container(
                                Color::RED,
                                vec![text(
                                    "### ⚠️ Could Not Clear Census Answers\nSomething went wrong clearing your saved answers. Please try again in a moment.",
                                )],
                            )],
                        )
                        .await;
                    return true;
                }
            };

            let consent_revoked = match db::privacy::consents::revoke_consent(
                &state.pool,
                &gcfg.privacy_scope_key,
                user_id.get(),
                "census_data",
            )
            .await
            {
                Ok(_) => true,
                Err(err) => {
                    warn!(
                        guild_id = gid,
                        user_id = user_id.get(),
                        error = %err,
                        "Failed revoking census_data GDPR consent during census:clear"
                    );
                    false
                }
            };

            if !mapped_roles.is_empty()
                && let Ok(member) = guild_id.member(&ctx.http, user_id).await
            {
                let held: HashSet<u64> = member.roles.iter().map(|r| r.get()).collect();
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
                for rid in mapped_roles
                    .into_iter()
                    .filter(|r| held.contains(r) && !reward_role_ids.contains(r))
                {
                    let allowed = ctx.cache.guild(guild_id).is_some_and(|g| {
                        g.roles.get(&RoleId::new(rid)).is_some_and(|role| {
                            validate_self_assignable_role_in_guild(
                                &g,
                                bot_id,
                                role,
                                &gcfg,
                                supporter_role_id,
                                splatted_role_id,
                            )
                            .is_ok()
                        })
                    });
                    if allowed {
                        let _ = member
                            .remove_role(
                                &ctx.http,
                                RoleId::new(rid),
                                Some("Cleared Census answers"),
                            )
                            .await;
                    }
                }
            }

            let settings = census::get_settings(&state.pool, gid)
                .await
                .unwrap_or_else(|_| CensusSettingsRow::default_for(gid));
            let categories = census::list_categories_with_options(&state.pool, gid, true)
                .await
                .unwrap_or_default();
            let note = if !consent_revoked {
                if deleted > 0 {
                    "⚠️ Cleared your Onboarding Census answers, but we couldn't update your `census_data` consent record right now. Please run `/privacy` to verify your privacy settings."
                } else {
                    "⚠️ Couldn't update your `census_data` consent record right now. Please try again or run `/privacy`."
                }
            } else if deleted > 0 {
                "🧹 Cleared all of your Onboarding Census answers and revoked `census_data` consent. Re-enable `census_data` via `/privacy consent` if you want to submit answers again."
            } else {
                "ℹ️ You didn't have any saved census answers (`census_data` consent is revoked)."
            };
            let card = render_member_census_picker(
                gid,
                &guild_name,
                &settings,
                &categories,
                &HashSet::new(),
                page,
                Some(note),
            );
            edit_comp_v2(&ctx.http, comp, card).await;
        }
        _ => {
            let _ = comp.defer(&ctx.http).await;
        }
    }
    true
}

use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, CreateInteractionResponse,
    CreateInteractionResponseMessage, Message, MessageFlags,
};

use crate::bot::ui::{send_v2_deferred, v2_channel_message};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::suggestions::{self, SuggestionFilter, SuggestionSort};
use crate::state::AppState;

use super::cards::{
    LIST_PAGE_SIZE, build_browse_card, build_hub_panel_components, build_info_card, build_mine_card,
};
use super::modals::build_submit_modal;

/// Server Suggestion Box — submit ideas, browse community suggestions, or check your own.
#[poise::command(
    slash_command,
    guild_only,
    subcommands("submit", "browse", "mine"),
    subcommand_required
)]
pub async fn suggest(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Submit a new suggestion to the Suggestion Box (opens a private form).
#[poise::command(slash_command, guild_only)]
pub async fn submit(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    let (gcfg, author_member, cfg_res) = tokio::join!(
        state.guild_config(guild_id.get()),
        ctx.author_member(),
        suggestions::get_settings(&state.pool, guild_id.get()),
    );
    let approval_err = match author_member {
        Some(member) => crate::bot::approval::is_member_approved_for_community(
            ctx.cache(),
            guild_id,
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
        ctx.defer_ephemeral().await?;
        let card = build_info_card(Color::GOLD, "Not Yet Available", msg);
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }
    let cfg = cfg_res?;
    if !cfg.enabled {
        ctx.defer_ephemeral().await?;
        let card = build_info_card(
            Color::DARK_GREY,
            "Suggestion Box Paused",
            "The Suggestion Box is currently paused by server staff.",
        );
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    if let poise::Context::Application(app_ctx) = ctx {
        let modal = build_submit_modal(cfg.allow_anonymous, cfg.require_approval);
        app_ctx
            .interaction
            .create_response(ctx.http(), CreateInteractionResponse::Modal(modal))
            .await?;
    }
    Ok(())
}

/// Browse public suggestions and vote on community ideas.
#[poise::command(slash_command, guild_only)]
pub async fn browse(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    let cfg = suggestions::get_settings(&state.pool, guild_id.get()).await?;
    if !cfg.enabled {
        let card = build_info_card(
            Color::DARK_GREY,
            "Suggestion Box Paused",
            "The Suggestion Box is currently paused by server staff.",
        );
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    let (items, total) = suggestions::list_suggestions(
        &state.pool,
        guild_id.get(),
        &SuggestionFilter {
            public_only: true,
            sort: Some(SuggestionSort::TopVoted),
            limit: LIST_PAGE_SIZE,
            offset: 0,
            ..Default::default()
        },
    )
    .await?;
    let card = build_browse_card("all", SuggestionSort::TopVoted, &items, 1, total);
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// View all of your own submitted suggestions, status updates, and name visibility.
#[poise::command(slash_command, guild_only)]
pub async fn mine(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    let cfg = suggestions::get_settings(&state.pool, guild_id.get()).await?;

    let (items, total) = suggestions::list_suggestions(
        &state.pool,
        guild_id.get(),
        &SuggestionFilter {
            author_id: Some(ctx.author().id.get()),
            sort: Some(SuggestionSort::Newest),
            limit: LIST_PAGE_SIZE,
            offset: 0,
            ..Default::default()
        },
    )
    .await?;
    let card = build_mine_card(&items, 1, total, cfg.allow_anonymous, None);
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Post a permanent Suggestion Box panel with Submit, Browse, and My Suggestions buttons (Admin only).
#[poise::command(
    slash_command,
    rename = "setup-suggestion-panel",
    guild_only,
    default_member_permissions = "ADMINISTRATOR"
)]
pub async fn setup_suggestion_panel(
    ctx: BotContext<'_>,
    #[description = "Channel to post the permanent Suggestion Box panel in (defaults to here)"]
    #[channel_types("Text", "News")]
    channel: Option<serenity::GuildChannel>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    let is_owner = state.config.bot_owner_ids.contains(&ctx.author().id.get());
    let is_admin = is_owner
        || ctx
            .author_member()
            .await
            .and_then(|m| {
                ctx.cache()
                    .guild(guild_id)
                    .map(|g| g.owner_id == m.user.id || g.member_permissions(&m).administrator())
            })
            .unwrap_or(false);

    if !is_admin {
        if let poise::Context::Application(app_ctx) = ctx {
            let card = build_info_card(
                Color::RED,
                "Admin Permission Required",
                "Only server administrators can post the permanent Suggestion Box panel.",
            );
            let _ = app_ctx
                .interaction
                .create_response(
                    ctx.http(),
                    CreateInteractionResponse::Message(
                        CreateInteractionResponseMessage::new()
                            .flags(MessageFlags::IS_COMPONENTS_V2 | MessageFlags::EPHEMERAL)
                            .components(card)
                            .allowed_mentions(CreateAllowedMentions::new()),
                    ),
                )
                .await;
        }
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    let gid = guild_id.get();

    // Validate Suggestion Box prerequisites before posting a permanent panel.
    let s_cfg = suggestions::get_settings(&state.pool, gid).await?;
    if !s_cfg.enabled {
        let setup_link = crate::bot::dashboard_guild_url(&state, gid, "configuration")
            .map(|u| format!(" ([Open Setup & Settings]({u}))"))
            .unwrap_or_default();
        let card = build_info_card(
            Color::GOLD,
            "Suggestion Box Is Disabled",
            format!(
                "Enable **Suggestion Box** in the Staff Dashboard{setup_link} before posting the panel so submissions work cleanly."
            ),
        );
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    let target_ch = match crate::bot::resolve_panel_target_channel(
        ctx.cache(),
        ctx.framework().bot_id(),
        guild_id,
        channel.as_ref(),
        None,
        ctx.channel_id(),
    ) {
        Ok((cid, _)) => cid,
        Err(msg) => {
            let card = build_info_card(Color::GOLD, "Invalid Panel Channel", msg);
            send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
            return Ok(());
        }
    };

    match post_suggestion_hub_panel(ctx.http(), &state, gid, target_ch).await {
        Ok(msg) => {
            let _ = db::admin_audit::record(
                &state.pool,
                audit_entry(
                    ctx,
                    guild_id.get(),
                    AuditCategory::Community,
                    "community.suggestion_panel_posted",
                    format!("Posted Suggestion Box panel in channel {}", target_ch.get()),
                )
                .target(
                    AuditTargetType::Channel,
                    target_ch.get().to_string(),
                    format!("#{}", target_ch.get()),
                )
                .details(serde_json::json!({
                    "channel_id": target_ch.get().to_string(),
                    "message_id": msg.id.get().to_string(),
                })),
            )
            .await;
            let card = build_info_card(
                Color::DARK_GREEN,
                "Suggestion Box Panel Posted",
                format!(
                    "Posted the permanent Suggestion Box panel in <#{}> (message `{}`).\n\
                     Its **Submit a Suggestion**, **Browse Suggestions**, and **My Suggestions** buttons stay active across bot restarts.",
                    target_ch.get(),
                    msg.id.get()
                ),
            );
            send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        }
        Err(err) => {
            tracing::warn!(
                guild_id = guild_id.get(),
                channel_id = target_ch.get(),
                error = %err,
                "Failed to post Suggestion Box panel"
            );
            let card = build_info_card(
                Color::RED,
                "Couldn't Post Suggestion Box Panel",
                format!(
                    "Failed to post in <#{}>. Please check that it is a text/announcement channel and the bot has View Channel and Send Messages permissions there.",
                    target_ch.get()
                ),
            );
            send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        }
    }
    Ok(())
}

/// Shared helper to post the permanent Suggestion Box Hub panel from `/setup-suggestion-panel` or the dashboard.
pub async fn post_suggestion_hub_panel(
    http: &serenity::Http,
    state: &AppState,
    guild_id: u64,
    channel_id: ChannelId,
) -> Result<Message, BotError> {
    let cfg = suggestions::get_settings(&state.pool, guild_id).await?;
    let (_, public_count) = suggestions::list_suggestions(
        &state.pool,
        guild_id,
        &SuggestionFilter {
            public_only: true,
            limit: 1,
            offset: 0,
            ..Default::default()
        },
    )
    .await?;

    let components =
        build_hub_panel_components(public_count, cfg.require_approval, cfg.allow_anonymous);
    let msg = channel_id
        .widen()
        .send_message(
            http,
            v2_channel_message(components, CreateAllowedMentions::new()),
        )
        .await?;
    Ok(msg)
}

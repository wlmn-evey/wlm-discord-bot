use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, CreateInteractionResponse,
    CreateInteractionResponseMessage, Message, MessageFlags,
};

use crate::bot::ui::{send_v2_deferred, v2_channel_message};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::ask_mod::{self, AskModFilter};
use crate::state::AppState;

use super::cards::{LIST_PAGE_SIZE, build_hub_panel_components, build_info_card, build_mine_card};
use super::modals::build_ask_mod_modal;

/// Ask a Mod — open a private question thread with server moderators or view your threads.
#[poise::command(
    slash_command,
    rename = "ask-a-mod",
    guild_only,
    subcommands("open", "mine"),
    subcommand_required
)]
pub async fn ask_a_mod(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Open a private thread with server moderators to ask a question.
#[poise::command(slash_command, guild_only)]
pub async fn open(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    if let Err(err) =
        ask_mod::check_can_open_inquiry(&state.pool, guild_id.get(), ctx.author().id.get()).await
    {
        ctx.defer_ephemeral().await?;
        let card = build_info_card(
            Color::GOLD,
            "Can't Open Thread Right Now",
            err.user_message(),
        );
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    if let poise::Context::Application(app_ctx) = ctx {
        let modal = build_ask_mod_modal();
        app_ctx
            .interaction
            .create_response(ctx.http(), CreateInteractionResponse::Modal(modal))
            .await?;
    }
    Ok(())
}

/// View your open and recent Ask a Mod threads.
#[poise::command(slash_command, guild_only)]
pub async fn mine(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    let (items, total) = ask_mod::list_inquiries(
        &state.pool,
        guild_id.get(),
        &AskModFilter {
            author_id: Some(ctx.author().id.get()),
            limit: LIST_PAGE_SIZE,
            offset: 0,
            ..Default::default()
        },
    )
    .await?;
    let card = build_mine_card(&items, guild_id.get(), 1, total);
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Post a permanent Ask a Mod panel with an "Ask a Mod" private-thread button (Admin only).
#[poise::command(
    slash_command,
    rename = "setup-ask-mod-panel",
    guild_only,
    default_member_permissions = "ADMINISTRATOR"
)]
pub async fn setup_ask_mod_panel(
    ctx: BotContext<'_>,
    #[description = "Channel to post the permanent Ask a Mod panel in (defaults to here)"]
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
                "Only server administrators can post the permanent Ask a Mod panel.",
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
    let target_ch = channel
        .map(|c| c.id)
        .unwrap_or_else(|| ctx.channel_id().expect_channel());

    match post_ask_mod_hub_panel(ctx.http(), &state, guild_id.get(), target_ch).await {
        Ok(msg) => {
            let _ = db::admin_audit::record(
                &state.pool,
                audit_entry(
                    ctx,
                    guild_id.get(),
                    AuditCategory::Moderation,
                    "moderation.ask_mod_panel_posted",
                    format!("Posted Ask a Mod panel in channel {}", target_ch.get()),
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
                "Ask a Mod Panel Posted",
                format!(
                    "Posted the permanent Ask a Mod panel in <#{}> (message `{}`).\n\
                     Its **Ask a Mod** and **My Questions** buttons stay active across bot restarts.",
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
                "Failed to post Ask a Mod panel"
            );
            let card = build_info_card(
                Color::RED,
                "Couldn't Post Ask a Mod Panel",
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

/// Shared helper to post the permanent Ask a Mod panel from `/setup-ask-mod-panel` or the dashboard.
pub async fn post_ask_mod_hub_panel(
    http: &serenity::Http,
    state: &AppState,
    guild_id: u64,
    channel_id: ChannelId,
) -> Result<Message, BotError> {
    let cfg = ask_mod::get_settings(&state.pool, guild_id).await?;
    let components = build_hub_panel_components(cfg.welcome_message.as_deref());
    let msg = channel_id
        .widen()
        .send_message(
            http,
            v2_channel_message(components, CreateAllowedMentions::new()),
        )
        .await?;
    Ok(msg)
}

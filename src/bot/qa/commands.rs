use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, CreateInteractionResponse,
    CreateInteractionResponseMessage, Message, MessageFlags,
};
use tracing::warn;

use crate::bot::ui::{send_v2_deferred, v2_channel_message};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::qa::{self, QuestionFilter};
use crate::state::AppState;

use super::cards::{
    LIST_PAGE_SIZE, build_ask_category_picker_card, build_browse_card, build_hub_panel_components,
    build_info_card, build_mine_card, build_search_card,
};
use super::modals::{MAX_DISCORD_SELECT_OPTIONS, build_ask_modal};

/// Community Q&A — ask questions, browse approved answers, search, or check your submissions.
#[poise::command(
    slash_command,
    guild_only,
    subcommands("ask", "browse", "search", "mine"),
    subcommand_required
)]
pub async fn qa(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Ask a new community Q&A question (opens a private form).
#[poise::command(slash_command, guild_only)]
pub async fn ask(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    if !state.is_guild_allowed(guild_id.get()) {
        ctx.defer_ephemeral().await?;
        let card = build_info_card(
            Color::DARK_GREY,
            "Q&A Unavailable",
            "Community Q&A isn't enabled in this server.",
        );
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }
    let (gcfg, author_member, restricted, cfg_res, categories_res, tags_res) = tokio::join!(
        state.guild_config(guild_id.get()),
        ctx.author_member(),
        state.is_privacy_restricted(guild_id.get(), ctx.author().id.get(), "qa_participation"),
        qa::get_settings(&state.pool, guild_id.get()),
        qa::list_categories(&state.pool, guild_id.get(), true),
        qa::list_tags(&state.pool, guild_id.get()),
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
    if restricted {
        ctx.defer_ephemeral().await?;
        let card = build_info_card(
            Color::GOLD,
            "Q&A Opt-Out Active",
            "You currently have a privacy opt-out active for Q&A participation. Run `/privacy opt-in` if you'd like to ask or answer questions again.",
        );
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }
    let cfg = cfg_res?;
    if !cfg.enabled {
        ctx.defer_ephemeral().await?;
        let card = build_info_card(
            Color::DARK_GREY,
            "Q&A Unavailable",
            "The Q&A system is currently paused by server staff.",
        );
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    let categories = categories_res?;
    if categories.is_empty() {
        ctx.defer_ephemeral().await?;
        let card = build_info_card(
            Color::GOLD,
            "Q&A Isn't Set Up Yet",
            "Server admins haven't added any active Q&A categories yet. Please check back soon!",
        );
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    if categories.len() <= MAX_DISCORD_SELECT_OPTIONS
        && let poise::Context::Application(app_ctx) = ctx
    {
        let tags = tags_res?;
        let modal = build_ask_modal(&categories, &tags);
        app_ctx
            .interaction
            .create_response(ctx.http(), CreateInteractionResponse::Modal(modal))
            .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    let card = build_ask_category_picker_card(&categories, 1);
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Browse approved community Q&A questions by category.
#[poise::command(slash_command, guild_only)]
pub async fn browse(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    if !state.is_guild_allowed(guild_id.get()) {
        let card = build_info_card(
            Color::DARK_GREY,
            "Q&A Unavailable",
            "Community Q&A isn't enabled in this server.",
        );
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }
    let cfg = qa::get_settings(&state.pool, guild_id.get()).await?;
    if !cfg.enabled {
        let card = build_info_card(
            Color::DARK_GREY,
            "Q&A Unavailable",
            "The Q&A system is currently paused by server staff.",
        );
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    let categories = qa::list_public_categories(&state.pool, guild_id.get()).await?;
    let (questions, total) = qa::list_questions(
        &state.pool,
        guild_id.get(),
        &QuestionFilter {
            status: Some("approved"),
            enabled_categories_only: true,
            limit: LIST_PAGE_SIZE,
            offset: 0,
            ..Default::default()
        },
    )
    .await?;
    let qids: Vec<i64> = questions.iter().map(|q| q.id).collect();
    let tags_by_q = qa::list_tags_for_questions(&state.pool, guild_id.get(), &qids).await?;
    let card = build_browse_card(&categories, None, &questions, &tags_by_q, 1, total);
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Search approved Q&A questions by keyword.
#[poise::command(slash_command, guild_only)]
pub async fn search(
    ctx: BotContext<'_>,
    #[description = "Keywords to search for (1–200 characters)"]
    #[min_length = 1]
    #[max_length = 200]
    query: String,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    if !state.is_guild_allowed(guild_id.get()) {
        let card = build_info_card(
            Color::DARK_GREY,
            "Q&A Unavailable",
            "Community Q&A isn't enabled in this server.",
        );
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }
    let cfg = qa::get_settings(&state.pool, guild_id.get()).await?;
    if !cfg.enabled {
        let card = build_info_card(
            Color::DARK_GREY,
            "Q&A Unavailable",
            "The Q&A system is currently paused by server staff.",
        );
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    match qa::search_public_questions(
        &state.pool,
        guild_id.get(),
        &query,
        None,
        None,
        LIST_PAGE_SIZE,
        0,
    )
    .await
    {
        Ok((questions, total)) => {
            let qids: Vec<i64> = questions.iter().map(|q| q.id).collect();
            let tags_by_q = qa::list_tags_for_questions(&state.pool, guild_id.get(), &qids).await?;
            let card = build_search_card(query.trim(), &questions, &tags_by_q, 1, total);
            send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        }
        Err(err) => {
            warn!(guild_id = guild_id.get(), error = %err, "Q&A search failed");
            let card = build_info_card(Color::GOLD, "Search Issue", err.user_message());
            send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        }
    }
    Ok(())
}

/// View all of your own Q&A questions (pending, approved, rejected, or closed).
#[poise::command(slash_command, guild_only)]
pub async fn mine(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    if !state.is_guild_allowed(guild_id.get()) {
        let card = build_info_card(
            Color::DARK_GREY,
            "Q&A Unavailable",
            "Community Q&A isn't enabled in this server.",
        );
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }
    let cfg = qa::get_settings(&state.pool, guild_id.get()).await?;
    if !cfg.enabled {
        let card = build_info_card(
            Color::DARK_GREY,
            "Q&A Unavailable",
            "The Q&A system is currently paused by server staff.",
        );
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    let (questions, total) = qa::list_questions(
        &state.pool,
        guild_id.get(),
        &QuestionFilter {
            author_id: Some(ctx.author().id.get()),
            limit: LIST_PAGE_SIZE,
            offset: 0,
            ..Default::default()
        },
    )
    .await?;
    let qids: Vec<i64> = questions.iter().map(|q| q.id).collect();
    let tags_by_q = qa::list_tags_for_questions(&state.pool, guild_id.get(), &qids).await?;
    let card = build_mine_card(&questions, &tags_by_q, 1, total);
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Post a permanent Community Q&A Hub panel with Ask / Browse / My Questions buttons (Admin only).
#[poise::command(
    slash_command,
    rename = "setup-qa-panel",
    guild_only,
    default_member_permissions = "ADMINISTRATOR"
)]
pub async fn setup_qa_panel(
    ctx: BotContext<'_>,
    #[description = "Channel to post the permanent Q&A Hub panel in (defaults to current channel)"]
    #[channel_types("Text", "News")]
    channel: Option<serenity::GuildChannel>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let state = ctx.data();
    if !state.is_guild_allowed(guild_id.get()) {
        ctx.defer_ephemeral().await?;
        let card = build_info_card(
            Color::DARK_GREY,
            "Q&A Unavailable",
            "Community Q&A isn't enabled in this server.",
        );
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }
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
                "Only server administrators can post the permanent Q&A Hub panel.",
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

    // Validate Q&A feature prerequisites before posting a permanent panel.
    let qa_cfg = qa::get_settings(&state.pool, gid).await?;
    if !qa_cfg.enabled {
        let setup_link = crate::bot::dashboard_guild_url(&state, gid, "configuration")
            .map(|u| format!(" ([Open Setup & Settings]({u}))"))
            .unwrap_or_default();
        let card = build_info_card(
            Color::GOLD,
            "Community Q&A Is Disabled",
            format!(
                "Enable **Community Q&A** in the Staff Dashboard{setup_link} before posting the Q&A Hub panel so its buttons work for members."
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

    match post_qa_hub_panel(ctx.http(), &state, gid, target_ch).await {
        Ok(msg) => {
            let _ = db::admin_audit::record(
                &state.pool,
                audit_entry(
                    ctx,
                    guild_id.get(),
                    AuditCategory::Community,
                    "community.qa_panel_posted",
                    format!("Posted Q&A Hub panel in channel {}", target_ch.get()),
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
                "Q&A Hub Panel Posted",
                format!(
                    "Posted the permanent Q&A Hub panel in <#{}> (message `{}`).\n\
                     Its **Ask a Question**, **Browse Q&A**, and **My Questions** buttons will stay active across bot restarts.",
                    target_ch.get(),
                    msg.id.get()
                ),
            );
            send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        }
        Err(err) => {
            warn!(channel_id = target_ch.get(), error = %err, "Failed to post Q&A Hub panel via /setup-qa-panel");
            let card = build_info_card(
                Color::RED,
                "Couldn't Post Q&A Hub Panel",
                format!(
                    "Failed to post in <#{}>. Please check that the bot has View Channel and Send Messages permissions there.",
                    target_ch.get()
                ),
            );
            send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        }
    }
    Ok(())
}

/// Shared helper to post the permanent Q&A Hub panel from `/setup-qa-panel` or the Staff Dashboard.
pub async fn post_qa_hub_panel(
    http: &serenity::Http,
    state: &AppState,
    guild_id: u64,
    channel_id: ChannelId,
) -> Result<Message, BotError> {
    let categories = qa::list_categories(&state.pool, guild_id, true).await?;
    let approved_count = qa::count_approved_questions(&state.pool, guild_id).await?;

    let components = build_hub_panel_components(approved_count, categories.len());
    let msg = channel_id
        .widen()
        .send_message(
            http,
            v2_channel_message(components, CreateAllowedMentions::new()),
        )
        .await?;
    Ok(msg)
}

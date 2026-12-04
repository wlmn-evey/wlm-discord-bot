use std::collections::HashMap;
use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ComponentInteractionCollector, ComponentInteractionDataKind, CreateAllowedMentions,
    CreateInteractionResponse, CreateInteractionResponseFollowup,
};
use tracing::warn;

use crate::bot::busy::handle_paginated_share_click;
use crate::bot::moderation::invoker_display_name;
use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, edit_v2_deferred, send_v2_deferred, spawn_ephemeral_click_notice,
    update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db::tomato::TomatoStatField;

use super::ensure_configured_guild;
use super::stats_render::{
    BOARD_PER_PAGE, TomatoBoardControls, board_from_key, render_tomato_board,
};

/// See the Tomato Game leaderboards (private to you, with a Share button)
#[poise::command(
    slash_command,
    guild_only,
    subcommands(
        "thrown",
        "landed",
        "hit",
        "dodged",
        "coins",
        "catches",
        "streaks",
        "duels",
        "reflex",
        "basil_board",
        "caprese_board"
    ),
    subcommand_required
)]
pub async fn tomatoleaderboard(_ctx: BotContext<'_>) -> Result<(), BotError> {
    Ok(())
}

/// Most tomatoes thrown
#[poise::command(slash_command, guild_only)]
pub async fn thrown(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::TomatoesThrown, page.unwrap_or(1)).await
}

/// Most tomatoes landed
#[poise::command(slash_command, guild_only)]
pub async fn landed(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::TomatoesLanded, page.unwrap_or(1)).await
}

/// Most times hit by tomatoes
#[poise::command(slash_command, guild_only)]
pub async fn hit(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::TimesHit, page.unwrap_or(1)).await
}

/// Most tomatoes dodged
#[poise::command(slash_command, guild_only)]
pub async fn dodged(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::TomatoesDodged, page.unwrap_or(1)).await
}

/// Richest Tomato Coin holders
#[poise::command(slash_command, guild_only)]
pub async fn coins(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::Coins, page.unwrap_or(1)).await
}

/// Most Perfect Catches
#[poise::command(slash_command, guild_only)]
pub async fn catches(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::PerfectCatches, page.unwrap_or(1)).await
}

/// Longest hit streaks
#[poise::command(slash_command, guild_only)]
pub async fn streaks(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::BestHitStreak, page.unwrap_or(1)).await
}

/// Most High-Noon duel wins
#[poise::command(slash_command, guild_only)]
pub async fn duels(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::DuelsWon, page.unwrap_or(1)).await
}

/// Fastest Perfect Catch reflex times
#[poise::command(slash_command, guild_only)]
pub async fn reflex(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::FastestReflex, page.unwrap_or(1)).await
}

/// Most Fresh Basil shared with friends
#[poise::command(slash_command, guild_only, rename = "basil")]
pub async fn basil_board(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::BasilGiven, page.unwrap_or(1)).await
}

/// Most Caprese salads plated
#[poise::command(slash_command, guild_only, rename = "caprese")]
pub async fn caprese_board(
    ctx: BotContext<'_>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    send_leaderboard(ctx, TomatoStatField::CapresePlated, page.unwrap_or(1)).await
}

struct BoardIds {
    select: String,
    prev: String,
    ind: String,
    next: String,
    me: String,
    share: String,
}

impl BoardIds {
    fn new(inv_id: u64) -> Self {
        Self {
            select: format!("tlb_cat_{inv_id}"),
            prev: format!("tlb_prev_{inv_id}"),
            ind: format!("tlb_ind_{inv_id}"),
            next: format!("tlb_next_{inv_id}"),
            me: format!("tlb_me_{inv_id}"),
            share: format!("tlb_share_{inv_id}"),
        }
    }

    fn controls(&self, shared: bool) -> TomatoBoardControls<'_> {
        TomatoBoardControls {
            select_id: &self.select,
            prev_id: &self.prev,
            ind_id: &self.ind,
            next_id: &self.next,
            me_id: &self.me,
            share_id: &self.share,
            shared,
        }
    }
}

async fn send_leaderboard(
    ctx: BotContext<'_>,
    initial_field: TomatoStatField,
    page: i64,
) -> Result<(), BotError> {
    let Some(gid) = ensure_configured_guild(ctx).await? else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let member_names: HashMap<i64, String> = ctx
        .cache()
        .guild(serenity::GuildId::new(gid))
        .map(|g| {
            g.members
                .iter()
                .map(|m| (m.user.id.get() as i64, m.display_name().to_string()))
                .collect()
        })
        .unwrap_or_default();

    let ids = BoardIds::new(ctx.id());
    let state = ctx.data();
    let gcfg = state.guild_config(gid).await;
    let scope_key = gcfg.tomato_scope_key.as_str();
    let privacy_scope_key = gcfg.privacy_scope_key.as_str();
    let shared_net = super::shared_network_label(&gcfg);
    let caller_id = ctx.author().id;
    let mut field = initial_field;
    let mut shared = false;
    let initial = render_tomato_board(
        &state.pool,
        scope_key,
        privacy_scope_key,
        caller_id.get(),
        &member_names,
        field,
        page.clamp(1, 100),
        Some(ids.controls(shared)),
        None,
        shared_net.as_deref(),
    )
    .await?;

    let mut current_page = initial.current_page;
    let mut total_pages = initial.total_pages;
    let mut caller_rank = initial.caller_rank;
    send_v2_deferred(ctx, initial.components, CreateAllowedMentions::new()).await?;

    let filter_ids = [
        ids.select.clone(),
        ids.prev.clone(),
        ids.next.clone(),
        ids.me.clone(),
        ids.share.clone(),
    ];
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| filter_ids.iter().any(|id| id == i.data.custom_id.as_str()))
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    loop {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => None,
            res = tokio::time::timeout_at(deadline, stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break;
        };
        if comp.guild_id != ctx.guild_id() {
            continue;
        }
        if comp.user.id != caller_id {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Run `/tomatoleaderboard` to browse your own copy!",
            );
            continue;
        }
        let cid = comp.data.custom_id.as_str();
        if cid == ids.share {
            let _ = comp
                .create_response(ctx.http(), CreateInteractionResponse::Acknowledge)
                .await;
            let sharer = invoker_display_name(ctx).await;
            match (
                render_tomato_board(
                    &state.pool,
                    scope_key,
                    privacy_scope_key,
                    caller_id.get(),
                    &member_names,
                    field,
                    current_page,
                    None,
                    Some(&sharer),
                    shared_net.as_deref(),
                )
                .await,
                render_tomato_board(
                    &state.pool,
                    scope_key,
                    privacy_scope_key,
                    caller_id.get(),
                    &member_names,
                    field,
                    current_page,
                    Some(ids.controls(true)),
                    None,
                    shared_net.as_deref(),
                )
                .await,
            ) {
                (Ok(pub_board), Ok(eph_board)) => {
                    if handle_paginated_share_click(
                        ctx,
                        &comp,
                        pub_board.components,
                        eph_board.components,
                    )
                    .await
                    {
                        shared = true;
                    }
                }
                _ => {
                    let _ = comp
                        .create_followup(
                            ctx.http(),
                            CreateInteractionResponseFollowup::new()
                                .content(
                                    "Couldn't load the leaderboard to share right now. Try again in a moment!",
                                )
                                .ephemeral(true),
                        )
                        .await;
                }
            }
            continue;
        }
        if cid == ids.select {
            if let ComponentInteractionDataKind::StringSelect { values } = &comp.data.kind
                && let Some(val) = values.first()
            {
                field = board_from_key(val);
                current_page = 1;
                shared = false;
            }
        } else if cid == ids.prev {
            current_page = (current_page - 1).max(1);
            shared = false;
        } else if cid == ids.next {
            current_page = (current_page + 1).min(total_pages);
            shared = false;
        } else if cid == ids.me
            && let Some(r) = caller_rank
        {
            current_page = (((r - 1) / BOARD_PER_PAGE) + 1).clamp(1, total_pages);
            shared = false;
        }

        match render_tomato_board(
            &state.pool,
            scope_key,
            privacy_scope_key,
            caller_id.get(),
            &member_names,
            field,
            current_page,
            Some(ids.controls(shared)),
            None,
            shared_net.as_deref(),
        )
        .await
        {
            Ok(board) => {
                current_page = board.current_page;
                total_pages = board.total_pages;
                caller_rank = board.caller_rank;
                let _ = update_v2_component(
                    ctx.http(),
                    &comp,
                    board.components,
                    CreateAllowedMentions::new(),
                )
                .await;
            }
            Err(err) => {
                warn!(error = %err, "Failed to render tomato leaderboard page");
                spawn_ephemeral_click_notice(
                    ctx.serenity_context().http.clone(),
                    comp,
                    "Couldn't load the leaderboard right now. Try again in a moment!",
                );
            }
        }
    }

    if let Ok(final_board) = render_tomato_board(
        &state.pool,
        scope_key,
        privacy_scope_key,
        caller_id.get(),
        &member_names,
        field,
        current_page,
        None,
        None,
        shared_net.as_deref(),
    )
    .await
    {
        edit_v2_deferred(ctx, final_board.components, CreateAllowedMentions::new()).await;
    }
    Ok(())
}

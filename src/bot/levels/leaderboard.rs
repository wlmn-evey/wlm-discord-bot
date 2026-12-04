use std::collections::HashMap;
use std::time::Duration;

use chrono::Utc;
use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateButton,
    CreateComponent, CreateInteractionResponse, CreateInteractionResponseFollowup,
    EditInteractionResponse, GuildId, MessageFlags,
};
use tracing::warn;

use crate::bot::busy::{handle_paginated_share_click, make_share_button, make_shared_done_button};
use crate::bot::moderation::invoker_display_name;
use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, button_row, container, divider, edit_v2_deferred, safe_v2_text,
    send_v2_deferred, spawn_ephemeral_click_notice, text, unicode_emoji,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::xp_ledger::XpLeaderboardWindow;

use super::rewards::format_with_commas;

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum LeaderboardWindowChoice {
    #[name = "All Time"]
    AllTime,
    #[name = "Last 7 Days"]
    Days7,
    #[name = "Last 30 Days"]
    Days30,
}

impl LeaderboardWindowChoice {
    fn to_db_window(self) -> XpLeaderboardWindow {
        match self {
            Self::AllTime => XpLeaderboardWindow::AllTime,
            Self::Days7 => XpLeaderboardWindow::Days7,
            Self::Days30 => XpLeaderboardWindow::Days30,
        }
    }
}

struct XpBoardState<'a> {
    components: Vec<CreateComponent<'a>>,
    current_page: i64,
    total_pages: i64,
    caller_rank: Option<i64>,
}

struct XpBoardControls<'a> {
    prev_id: &'a str,
    ind_id: &'a str,
    next_id: &'a str,
    my_rank_id: &'a str,
    share_id: &'a str,
    shared: bool,
}

#[allow(clippy::too_many_arguments)]
async fn render_xp_leaderboard<'a>(
    pool: &sqlx::PgPool,
    guild_id: GuildId,
    privacy_scope_key: &str,
    caller_uid: u64,
    member_names: &HashMap<i64, String>,
    window: XpLeaderboardWindow,
    page: i64,
    controls: Option<XpBoardControls<'a>>,
    shared_by: Option<&str>,
) -> Result<XpBoardState<'a>, BotError> {
    let now = Utc::now();
    let per_page = 10i64;
    let total_ranked = db::xp_ledger::count_public_ranked_users_window(
        pool,
        guild_id.get(),
        privacy_scope_key,
        window,
        now,
    )
    .await?;
    let total_pages = ((total_ranked + per_page - 1) / per_page).max(1);
    let current_page = page.clamp(1, total_pages);
    let offset = current_page.saturating_sub(1).saturating_mul(per_page);

    let entries = db::xp_ledger::get_public_leaderboard_window(
        pool,
        guild_id.get(),
        privacy_scope_key,
        window,
        per_page,
        offset,
        now,
    )
    .await?;
    let caller_rank = db::xp_ledger::get_public_user_rank_window(
        pool,
        caller_uid,
        guild_id.get(),
        privacy_scope_key,
        window,
        now,
    )
    .await?
    .map(|(r, _)| r);

    let body = if entries.is_empty() {
        if current_page == 1 {
            match window {
                XpLeaderboardWindow::AllTime => {
                    "Nobody's on the board yet. Start chatting to grab the #1 spot!".to_string()
                }
                _ => format!(
                    "Nobody has earned XP in the **{}** window yet. Jump in to take #1!",
                    window.label()
                ),
            }
        } else {
            format!("Nothing on page {current_page} (there are {total_pages} pages total).")
        }
    } else {
        let joined = entries
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let rank_pos = offset.saturating_add(i as i64).saturating_add(1);
                let medal = match rank_pos {
                    1 => "🥇 ".to_string(),
                    2 => "🥈 ".to_string(),
                    3 => "🥉 ".to_string(),
                    _ => format!("**#{rank_pos}** "),
                };
                let label = member_names
                    .get(&row.user_id)
                    .map(|name| format!("**{name}**"))
                    .unwrap_or_else(|| format!("<@{}>", row.user_id));
                let you_tag = if shared_by.is_none() && row.user_id == caller_uid as i64 {
                    " *(you)*"
                } else {
                    ""
                };
                match window {
                    XpLeaderboardWindow::AllTime => format!(
                        "{medal}{label}{you_tag} · Level **{}** (`{} XP`)",
                        row.level,
                        format_with_commas(row.total_xp)
                    ),
                    _ => format!(
                        "{medal}{label}{you_tag} · **+{} XP** *(Lv {})*",
                        format_with_commas(row.period_xp),
                        row.level
                    ),
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        safe_v2_text(&joined, 3_300)
    };

    let member_word = if total_ranked == 1 {
        "member"
    } else {
        "members"
    };
    let subtitle = match caller_rank {
        Some(r) if shared_by.is_none() => format!(
            "Your Rank: **#{r}** of {}",
            format_with_commas(total_ranked)
        ),
        _ => format!("{} ranked {member_word}", format_with_commas(total_ranked)),
    };

    let heading = match window {
        XpLeaderboardWindow::AllTime => "## 🏆 Server XP Leaderboard".to_string(),
        _ => format!("## 🏆 Server XP Leaderboard · {}", window.label()),
    };

    let mut children = vec![
        text(format!("{heading}\n{subtitle}")),
        divider(),
        text(body),
    ];

    // Zero-XP Nudge: shown privately whenever the caller has no rank in this window
    // (regardless of whether the board has rows) so newcomers always see how to get started.
    if shared_by.is_none() && caller_rank.is_none() {
        let xp_cfg = db::xp_ledger::get_xp_settings(pool, guild_id.get())
            .await
            .unwrap_or_else(|_| db::xp_ledger::XpSettingsRow::defaults_for(guild_id.get()));
        let mut ways = Vec::new();
        if xp_cfg.message_xp_enabled {
            ways.push("chat in channels");
        }
        if xp_cfg.reaction_xp_enabled {
            ways.push("react to posts");
        }
        if xp_cfg.voice_xp_enabled {
            ways.push("join a voice channel with friends");
        }
        let hint = if ways.is_empty() {
            "Participate in server events or Community Q&A to start earning XP!".to_string()
        } else {
            format!(
                "💡 **Not on the board yet?** Start earning XP right away — {}!",
                ways.join(", ")
            )
        };
        children.push(divider());
        children.push(text(hint));
    }

    if let Some(ctrl) = controls {
        let mut btns = Vec::new();
        if total_pages > 1 {
            let caller_page = caller_rank.map(|r| ((r - 1) / per_page) + 1);
            btns.push(
                CreateButton::new(ctrl.prev_id.to_string())
                    .label("◀ Prev")
                    .style(ButtonStyle::Secondary)
                    .disabled(current_page <= 1),
            );
            btns.push(
                CreateButton::new(ctrl.ind_id.to_string())
                    .label(format!("Page {current_page} / {total_pages}"))
                    .style(ButtonStyle::Secondary)
                    .disabled(true),
            );
            btns.push(
                CreateButton::new(ctrl.next_id.to_string())
                    .label("Next ▶")
                    .style(ButtonStyle::Secondary)
                    .disabled(current_page >= total_pages),
            );
            if let Some(target_p) = caller_page {
                btns.push(
                    CreateButton::new(ctrl.my_rank_id.to_string())
                        .label("My Rank")
                        .emoji(unicode_emoji("🎯"))
                        .style(ButtonStyle::Primary)
                        .disabled(target_p == current_page),
                );
            }
        }
        btns.push(if ctrl.shared {
            make_shared_done_button(ctrl.share_id)
        } else {
            make_share_button(
                ctrl.share_id,
                if total_pages > 1 {
                    "Share Page"
                } else {
                    "Share in Chat"
                },
            )
        });
        children.push(divider());
        children.push(button_row(btns));
    } else {
        let mut footer = format!(
            "-# {} · Page {current_page} of {total_pages}",
            window.label()
        );
        if let Some(who) = shared_by {
            footer.push_str(&format!(" · Shared by {who}"));
        }
        children.push(text(footer));
    }

    Ok(XpBoardState {
        components: vec![container(Color::GOLD, children)],
        current_page,
        total_pages,
        caller_rank,
    })
}

/// See the server XP leaderboard (supports All Time, Last 7 Days, and Last 30 Days windows)
#[poise::command(slash_command, guild_only)]
pub async fn leaderboard(
    ctx: BotContext<'_>,
    #[description = "Time window (defaults to All Time)"] window: Option<LeaderboardWindowChoice>,
    #[description = "Page to start on (10 members per page)"]
    #[min = 1]
    #[max = 10000]
    page: Option<i64>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let active_window = window
        .map(LeaderboardWindowChoice::to_db_window)
        .unwrap_or(XpLeaderboardWindow::AllTime);

    let member_names: HashMap<i64, String> = ctx
        .cache()
        .guild(guild_id)
        .map(|g| {
            g.members
                .iter()
                .map(|m| (m.user.id.get() as i64, m.display_name().to_string()))
                .collect()
        })
        .unwrap_or_default();

    let inv_id = ctx.id();
    let prev_id = format!("xplb_prev_{inv_id}");
    let ind_id = format!("xplb_ind_{inv_id}");
    let next_id = format!("xplb_next_{inv_id}");
    let my_rank_id = format!("xplb_me_{inv_id}");
    let share_id = format!("xplb_share_{inv_id}");

    let state = ctx.data();
    let gcfg = state.guild_config(guild_id.get()).await;
    let privacy_scope_key = gcfg.privacy_scope_key.as_str();
    let caller_id = ctx.author().id;
    let mut shared = false;
    let initial = render_xp_leaderboard(
        &state.pool,
        guild_id,
        privacy_scope_key,
        caller_id.get(),
        &member_names,
        active_window,
        page.unwrap_or(1).clamp(1, 10_000),
        Some(XpBoardControls {
            prev_id: &prev_id,
            ind_id: &ind_id,
            next_id: &next_id,
            my_rank_id: &my_rank_id,
            share_id: &share_id,
            shared,
        }),
        None,
    )
    .await?;

    let mut current_page = initial.current_page;
    let mut total_pages = initial.total_pages;
    let mut caller_rank = initial.caller_rank;
    send_v2_deferred(ctx, initial.components, CreateAllowedMentions::new()).await?;

    let p_f = prev_id.clone();
    let n_f = next_id.clone();
    let m_f = my_rank_id.clone();
    let s_f = share_id.clone();
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let cid = i.data.custom_id.as_str();
            cid == p_f || cid == n_f || cid == m_f || cid == s_f
        })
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
                "Run `/leaderboard` to browse your own copy!",
            );
            continue;
        }
        let cid = comp.data.custom_id.as_str();
        if cid == share_id {
            let _ = comp
                .create_response(ctx.http(), CreateInteractionResponse::Acknowledge)
                .await;
            let sharer = invoker_display_name(ctx).await;
            match (
                render_xp_leaderboard(
                    &state.pool,
                    guild_id,
                    privacy_scope_key,
                    caller_id.get(),
                    &member_names,
                    active_window,
                    current_page,
                    None,
                    Some(&sharer),
                )
                .await,
                render_xp_leaderboard(
                    &state.pool,
                    guild_id,
                    privacy_scope_key,
                    caller_id.get(),
                    &member_names,
                    active_window,
                    current_page,
                    Some(XpBoardControls {
                        prev_id: &prev_id,
                        ind_id: &ind_id,
                        next_id: &next_id,
                        my_rank_id: &my_rank_id,
                        share_id: &share_id,
                        shared: true,
                    }),
                    None,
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
                                    "Couldn't load that page to share right now. Try again in a moment!",
                                )
                                .ephemeral(true),
                        )
                        .await;
                }
            }
            continue;
        }
        if cid == prev_id {
            current_page = (current_page - 1).max(1);
            shared = false;
        } else if cid == next_id {
            current_page = (current_page + 1).min(total_pages);
            shared = false;
        } else if cid == my_rank_id
            && let Some(r) = caller_rank
        {
            current_page = (((r - 1) / 10) + 1).clamp(1, total_pages);
            shared = false;
        }
        let _ = comp.defer(ctx.http()).await;
        match render_xp_leaderboard(
            &state.pool,
            guild_id,
            privacy_scope_key,
            caller_id.get(),
            &member_names,
            active_window,
            current_page,
            Some(XpBoardControls {
                prev_id: &prev_id,
                ind_id: &ind_id,
                next_id: &next_id,
                my_rank_id: &my_rank_id,
                share_id: &share_id,
                shared,
            }),
            None,
        )
        .await
        {
            Ok(board) => {
                current_page = board.current_page;
                total_pages = board.total_pages;
                caller_rank = board.caller_rank;
                if let Err(err) = comp
                    .edit_response(
                        ctx.http(),
                        EditInteractionResponse::new()
                            .flags(MessageFlags::IS_COMPONENTS_V2)
                            .components(board.components)
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await
                {
                    warn!(error = %err, "Failed to edit deferred XP leaderboard page");
                }
            }
            Err(err) => {
                warn!(error = %err, "Failed to render XP leaderboard page");
                let _ = comp
                    .create_followup(
                        ctx.http(),
                        CreateInteractionResponseFollowup::new()
                            .content("Couldn't load that page right now. Try again in a moment!")
                            .ephemeral(true),
                    )
                    .await;
            }
        }
    }

    if let Ok(final_board) = render_xp_leaderboard(
        &state.pool,
        guild_id,
        privacy_scope_key,
        caller_id.get(),
        &member_names,
        active_window,
        current_page,
        None,
        None,
    )
    .await
    {
        edit_v2_deferred(ctx, final_board.components, CreateAllowedMentions::new()).await;
    }
    Ok(())
}

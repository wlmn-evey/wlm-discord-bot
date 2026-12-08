use poise::serenity_prelude as serenity;
use serenity::{
    Color, ComponentInteraction, ComponentInteractionDataKind, CreateAllowedMentions,
    CreateComponent, CreateInteractionResponse, CreateInteractionResponseMessage,
    EditInteractionResponse, GuildId, Interaction, MessageFlags, ModalInteraction,
};
use tracing::warn;

use crate::bot::audit_entry_for_user;
use crate::bot::moderation::member_is_staff_moderator;
use crate::bot::ui::ModalValues;
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::suggestions::{self, SuggestionFilter, SuggestionSort, VoteAction};
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::cards::{
    ATTR_TOGGLE_PREFIX, BOARD_VOTE_PREFIX, BROWSE_BACK_BTN, BROWSE_OPEN_SELECT, BROWSE_PAGE_PREFIX,
    BROWSE_SORT_PREFIX, BROWSE_STATUS_SELECT, DETAIL_VOTE_PREFIX, HUB_BTN_BROWSE, HUB_BTN_MINE,
    HUB_BTN_SUBMIT, LIST_PAGE_SIZE, MINE_ATTR_SELECT, MINE_PAGE_PREFIX, MOD_ACTION_PREFIX,
    build_browse_card, build_detail_card, build_info_card, build_mine_card, build_submitted_card,
};
use super::modals::{
    FIELD_BODY, FIELD_CATEGORY, FIELD_REJECT_REASON, FIELD_SHOW_NAME, FIELD_TITLE,
    MODAL_REJECT_PREFIX, MODAL_SUBMIT, MODAL_SUBMIT_ANON, MODAL_SUBMIT_NAMED, build_reject_modal,
    build_submit_modal, parse_submit_modal_anonymity,
};
use super::{
    SUG_CUSTOM_ID_PREFIX, notify_author_suggestion_updated, post_suggestion_mod_alert,
    refresh_suggestion_board_card_debounced, refresh_suggestion_board_card_with_status,
    resolve_public_author_label, suggestion_board_url, sync_suggestion_board_post,
    sync_suggestion_board_post_with_status, sync_suggestion_mod_alert,
};

/// Global persistent dispatcher for all `sug:*` component and modal interactions.
pub async fn handle_suggestion_interaction(
    ctx: &serenity::Context,
    interaction: &Interaction,
    state: &AppState,
) -> bool {
    match interaction {
        Interaction::Component(comp) if comp.data.custom_id.starts_with(SUG_CUSTOM_ID_PREFIX) => {
            handle_component(ctx, comp, state).await;
            true
        }
        Interaction::Modal(modal) if modal.data.custom_id.starts_with(SUG_CUSTOM_ID_PREFIX) => {
            handle_modal(ctx, modal, state).await;
            true
        }
        _ => false,
    }
}

async fn reply_comp_ephemeral<'a>(
    http: &serenity::Http,
    comp: &ComponentInteraction,
    components: Vec<CreateComponent<'a>>,
) {
    let _ = comp
        .create_response(
            http,
            CreateInteractionResponse::Message(
                CreateInteractionResponseMessage::new()
                    .flags(MessageFlags::IS_COMPONENTS_V2 | MessageFlags::EPHEMERAL)
                    .components(components)
                    .allowed_mentions(CreateAllowedMentions::new()),
            ),
        )
        .await;
}

async fn edit_comp_deferred<'a>(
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
        warn!(custom_id = %comp.data.custom_id, error = %err, "Failed to edit Suggestion Box component response");
    }
}

async fn edit_modal_deferred<'a>(
    http: &serenity::Http,
    modal: &ModalInteraction,
    components: Vec<CreateComponent<'a>>,
) {
    if let Err(err) = modal
        .edit_response(
            http,
            EditInteractionResponse::new()
                .flags(MessageFlags::IS_COMPONENTS_V2)
                .components(components)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await
    {
        warn!(custom_id = %modal.data.custom_id, error = %err, "Failed to edit Suggestion Box modal response");
    }
}

fn selected_string_value(comp: &ComponentInteraction) -> Option<&str> {
    match &comp.data.kind {
        ComponentInteractionDataKind::StringSelect { values } => values.first().map(|s| s.as_str()),
        _ => None,
    }
}

async fn caller_is_staff_mod(
    ctx: &serenity::Context,
    guild_id: GuildId,
    comp_member: Option<&serenity::Member>,
    user_id: serenity::UserId,
    state: &AppState,
) -> bool {
    if state.config.bot_owner_ids.contains(&user_id.get()) {
        return true;
    }
    let gcfg = state.guild_config(guild_id.get()).await;
    if let Some(m) = comp_member {
        return member_is_staff_moderator(&ctx.cache, guild_id, m, state, &gcfg);
    }
    ctx.cache
        .guild(guild_id)
        .and_then(|g| g.members.get(&user_id).cloned())
        .is_some_and(|m| member_is_staff_moderator(&ctx.cache, guild_id, &m, state, &gcfg))
}

async fn render_detail_card(
    ctx: &serenity::Context,
    state: &AppState,
    guild_id: u64,
    suggestion_id: i64,
    viewer_id: u64,
    flash_notice: Option<&str>,
) -> Vec<CreateComponent<'static>> {
    let Ok(Some(suggestion)) =
        suggestions::get_suggestion(&state.pool, guild_id, suggestion_id).await
    else {
        return build_info_card(
            Color::GOLD,
            "Suggestion Not Found",
            "That suggestion could not be found.",
        );
    };
    let is_author = suggestion.author_id == viewer_id as i64;
    if !suggestions::is_public_status(&suggestion.status) && !is_author {
        return build_info_card(
            Color::GOLD,
            "Suggestion Not Available",
            "This suggestion isn't publicly visible right now.",
        );
    }
    let cfg = suggestions::get_settings(&state.pool, guild_id)
        .await
        .unwrap_or_else(|_| suggestions::SuggestionSettingsRow::defaults_for(guild_id));
    let author_label = resolve_public_author_label(
        Some(&ctx.cache),
        guild_id,
        suggestion.author_id,
        suggestion.show_author_name,
    );
    let viewer_vote = suggestions::get_user_vote(&state.pool, suggestion_id, viewer_id)
        .await
        .ok()
        .flatten();
    let board_url = suggestion_board_url(guild_id, &suggestion);
    build_detail_card(
        &suggestion,
        &author_label,
        viewer_id,
        viewer_vote,
        cfg.allow_anonymous,
        board_url.as_deref(),
        flash_notice,
    )
}

async fn handle_component(ctx: &serenity::Context, comp: &ComponentInteraction, state: &AppState) {
    let Some(guild_id) = comp.guild_id else {
        return;
    };
    let gid = guild_id.get();
    let uid = comp.user.id.get();
    let cid = comp.data.custom_id.as_str();

    // ── Hub: Submit button -> open V2 modal immediately ─────────────────────
    if cid == HUB_BTN_SUBMIT {
        let (gcfg, cfg_res) = tokio::join!(
            state.guild_config(gid),
            suggestions::get_settings(&state.pool, gid),
        );
        let approval_err = if let Some(member) = comp.member.as_deref() {
            crate::bot::approval::is_member_approved_for_community(
                &ctx.cache,
                guild_id,
                member,
                &state.config,
                &gcfg,
            )
            .err()
        } else if let Some(member) = ctx
            .cache
            .guild(guild_id)
            .and_then(|g| g.members.get(&comp.user.id).cloned())
        {
            crate::bot::approval::is_member_approved_for_community(
                &ctx.cache,
                guild_id,
                &member,
                &state.config,
                &gcfg,
            )
            .err()
        } else if gcfg.approval_enabled {
            Some("Could not verify your server membership right now. Please try again in a moment.")
        } else {
            None
        };
        if let Some(msg) = approval_err {
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                build_info_card(Color::GOLD, "Not Yet Available", msg),
            )
            .await;
            return;
        }
        let cfg = match cfg_res {
            Ok(cfg) => cfg,
            Err(err) => {
                warn!(guild_id = gid, error = %err, "Failed to load Suggestion Box settings");
                reply_comp_ephemeral(
                    &ctx.http,
                    comp,
                    build_info_card(Color::RED, "Suggestion Box Unavailable", err.user_message()),
                )
                .await;
                return;
            }
        };
        if !cfg.enabled {
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                build_info_card(
                    Color::DARK_GREY,
                    "Suggestion Box Paused",
                    "The Suggestion Box is currently paused by server staff.",
                ),
            )
            .await;
            return;
        }
        let modal = build_submit_modal(cfg.allow_anonymous, cfg.require_approval);
        let _ = comp
            .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
            .await;
        return;
    }

    // ── Hub: Browse button ──────────────────────────────────────────────────
    if cid == HUB_BTN_BROWSE {
        let _ = comp.defer_ephemeral(&ctx.http).await;
        let cfg = match suggestions::get_settings(&state.pool, gid).await {
            Ok(cfg) => cfg,
            Err(err) => {
                warn!(guild_id = gid, error = %err, "Failed to load Suggestion Box settings");
                edit_comp_deferred(
                    &ctx.http,
                    comp,
                    build_info_card(Color::RED, "Suggestion Box Unavailable", err.user_message()),
                )
                .await;
                return;
            }
        };
        if !cfg.enabled {
            edit_comp_deferred(
                &ctx.http,
                comp,
                build_info_card(
                    Color::DARK_GREY,
                    "Suggestion Box Paused",
                    "The Suggestion Box is currently paused by server staff.",
                ),
            )
            .await;
            return;
        }
        let (items, total) = suggestions::list_suggestions(
            &state.pool,
            gid,
            &SuggestionFilter {
                public_only: true,
                sort: Some(SuggestionSort::TopVoted),
                limit: LIST_PAGE_SIZE,
                offset: 0,
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default();
        let card = build_browse_card("all", SuggestionSort::TopVoted, &items, 1, total);
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    // ── Detail: Back to Browse (updates in place) ───────────────────────────
    if cid == BROWSE_BACK_BTN {
        let _ = comp.defer(&ctx.http).await;
        let cfg = match suggestions::get_settings(&state.pool, gid).await {
            Ok(cfg) => cfg,
            Err(err) => {
                warn!(guild_id = gid, error = %err, "Failed to load Suggestion Box settings");
                edit_comp_deferred(
                    &ctx.http,
                    comp,
                    build_info_card(Color::RED, "Suggestion Box Unavailable", err.user_message()),
                )
                .await;
                return;
            }
        };
        if !cfg.enabled {
            edit_comp_deferred(
                &ctx.http,
                comp,
                build_info_card(
                    Color::DARK_GREY,
                    "Suggestion Box Paused",
                    "The Suggestion Box is currently paused by server staff.",
                ),
            )
            .await;
            return;
        }
        let (items, total) = suggestions::list_suggestions(
            &state.pool,
            gid,
            &SuggestionFilter {
                public_only: true,
                sort: Some(SuggestionSort::TopVoted),
                limit: LIST_PAGE_SIZE,
                offset: 0,
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default();
        let card = build_browse_card("all", SuggestionSort::TopVoted, &items, 1, total);
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    // ── Hub: My Suggestions button ──────────────────────────────────────────
    if cid == HUB_BTN_MINE {
        let _ = comp.defer_ephemeral(&ctx.http).await;
        let cfg = suggestions::get_settings(&state.pool, gid)
            .await
            .unwrap_or_else(|_| suggestions::SuggestionSettingsRow::defaults_for(gid));
        let (items, total) = suggestions::list_suggestions(
            &state.pool,
            gid,
            &SuggestionFilter {
                author_id: Some(uid),
                sort: Some(SuggestionSort::Newest),
                limit: LIST_PAGE_SIZE,
                offset: 0,
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default();
        let card = build_mine_card(&items, 1, total, cfg.allow_anonymous, None);
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    // ── Public Board inline vote buttons (`sug:bvote:<id>:up|down`) ─────────
    if let Some(rest) = cid.strip_prefix(BOARD_VOTE_PREFIX) {
        let parts: Vec<&str> = rest.split(':').collect();
        if parts.len() != 2 {
            return;
        }
        let Ok(sid) = parts[0].parse::<i64>() else {
            return;
        };
        let value = match parts[1] {
            "up" => 1i16,
            "down" => -1i16,
            _ => return,
        };
        let _ = comp.defer_ephemeral(&ctx.http).await;
        match suggestions::cast_vote(&state.pool, gid, sid, uid, value).await {
            Ok(outcome) => {
                refresh_suggestion_board_card_debounced(
                    &ctx.http,
                    Some(&ctx.cache),
                    state,
                    gid,
                    sid,
                )
                .await;
                let msg = match (outcome.action, outcome.viewer_vote) {
                    (VoteAction::Added, Some(1)) => {
                        format!(
                            "👍 Upvoted Suggestion **#{sid}**! (👍 {} / 👎 {})",
                            outcome.suggestion.upvotes, outcome.suggestion.downvotes
                        )
                    }
                    (VoteAction::Added, Some(-1)) => {
                        format!(
                            "👎 Downvoted Suggestion **#{sid}**. (👍 {} / 👎 {})",
                            outcome.suggestion.upvotes, outcome.suggestion.downvotes
                        )
                    }
                    (VoteAction::Switched, Some(1)) => {
                        format!(
                            "Switched your vote on **#{sid}** to 👍 Upvote! (👍 {} / 👎 {})",
                            outcome.suggestion.upvotes, outcome.suggestion.downvotes
                        )
                    }
                    (VoteAction::Switched, Some(-1)) => {
                        format!(
                            "Switched your vote on **#{sid}** to 👎 Downvote. (👍 {} / 👎 {})",
                            outcome.suggestion.upvotes, outcome.suggestion.downvotes
                        )
                    }
                    _ => format!(
                        "Removed your vote on Suggestion **#{sid}**. (👍 {} / 👎 {})",
                        outcome.suggestion.upvotes, outcome.suggestion.downvotes
                    ),
                };
                edit_comp_deferred(
                    &ctx.http,
                    comp,
                    build_info_card(Color::DARK_GREEN, "Vote Recorded", msg),
                )
                .await;
            }
            Err(err) => {
                edit_comp_deferred(
                    &ctx.http,
                    comp,
                    build_info_card(Color::GOLD, "Couldn't Vote", err.user_message()),
                )
                .await;
            }
        }
        return;
    }

    // ── Ephemeral Detail card vote buttons (`sug:dvote:<id>:up|down`) ───────
    if let Some(rest) = cid.strip_prefix(DETAIL_VOTE_PREFIX) {
        let parts: Vec<&str> = rest.split(':').collect();
        if parts.len() != 2 {
            return;
        }
        let Ok(sid) = parts[0].parse::<i64>() else {
            return;
        };
        let value = match parts[1] {
            "up" => 1i16,
            "down" => -1i16,
            _ => return,
        };
        let _ = comp.defer(&ctx.http).await;
        let notice = match suggestions::cast_vote(&state.pool, gid, sid, uid, value).await {
            Ok(outcome) => {
                refresh_suggestion_board_card_debounced(
                    &ctx.http,
                    Some(&ctx.cache),
                    state,
                    gid,
                    sid,
                )
                .await;
                match (outcome.action, outcome.viewer_vote) {
                    (VoteAction::Removed, _) => "Removed your vote.".to_string(),
                    (_, Some(1)) => "Recorded your 👍 upvote!".to_string(),
                    _ => "Recorded your 👎 downvote.".to_string(),
                }
            }
            Err(err) => err.user_message(),
        };
        let card = render_detail_card(ctx, state, gid, sid, uid, Some(&notice)).await;
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    // ── Detail attribution toggle (`sug:attr:<id>`) ─────────────────────────
    if let Some(raw_id) = cid.strip_prefix(ATTR_TOGGLE_PREFIX) {
        let Ok(sid) = raw_id.parse::<i64>() else {
            return;
        };
        let _ = comp.defer(&ctx.http).await;
        let notice = match suggestions::get_suggestion(&state.pool, gid, sid).await {
            Ok(Some(row)) => {
                let next = !row.show_author_name;
                match suggestions::set_author_visibility(&state.pool, gid, sid, uid, next).await {
                    Ok(updated) => {
                        let has_board_post = updated.board_channel_id.is_some()
                            && updated.board_message_id.is_some();
                        let (_, board_synced) = refresh_suggestion_board_card_with_status(
                            &ctx.http,
                            Some(&ctx.cache),
                            state,
                            gid,
                            sid,
                        )
                        .await;
                        if has_board_post && !board_synced {
                            if next {
                                "Saved your preference to show your name, but I couldn't update the public board post right now. Please try again in a moment or let staff know."
                                    .to_string()
                            } else {
                                "Saved your preference to hide your name, but I couldn't update the public board post right now — your name may still appear on the board until it refreshes. Try again or let staff know."
                                    .to_string()
                            }
                        } else if next {
                            "Your server name is now shown on this suggestion.".to_string()
                        } else {
                            "This suggestion is now anonymous publicly.".to_string()
                        }
                    }
                    Err(err) => err.user_message(),
                }
            }
            _ => "Suggestion not found.".to_string(),
        };
        let card = render_detail_card(ctx, state, gid, sid, uid, Some(&notice)).await;
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    // ── Browse: Open suggestion detail select (updates in place) ────────────
    if cid == BROWSE_OPEN_SELECT {
        let Some(val) = selected_string_value(comp) else {
            return;
        };
        let Ok(sid) = val.parse::<i64>() else {
            return;
        };
        let _ = comp.defer(&ctx.http).await;
        let card = render_detail_card(ctx, state, gid, sid, uid, None).await;
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    // ── Browse: Status filter select (`sug:browse:status:<sort>`) ───────────
    if let Some(sort_str) = cid.strip_prefix(BROWSE_STATUS_SELECT) {
        let raw_status = selected_string_value(comp).unwrap_or("all");
        let status_sel = if suggestions::is_public_status(raw_status) {
            raw_status
        } else {
            "all"
        };
        let sort = SuggestionSort::from_str_opt(Some(sort_str));
        let _ = comp.defer(&ctx.http).await;
        let (items, total) = suggestions::list_suggestions(
            &state.pool,
            gid,
            &SuggestionFilter {
                status: if status_sel == "all" {
                    None
                } else {
                    Some(status_sel)
                },
                public_only: true,
                sort: Some(sort),
                limit: LIST_PAGE_SIZE,
                offset: 0,
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default();
        let card = build_browse_card(status_sel, sort, &items, 1, total);
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    // ── Browse: Sort toggle (`sug:browse:sort:<status>:<sort>`) ─────────────
    if let Some(rest) = cid.strip_prefix(BROWSE_SORT_PREFIX) {
        let parts: Vec<&str> = rest.split(':').collect();
        if parts.len() != 2 {
            return;
        }
        let status_sel = if suggestions::is_public_status(parts[0]) {
            parts[0]
        } else {
            "all"
        };
        let sort = SuggestionSort::from_str_opt(Some(parts[1]));
        let _ = comp.defer(&ctx.http).await;
        let (items, total) = suggestions::list_suggestions(
            &state.pool,
            gid,
            &SuggestionFilter {
                status: if status_sel == "all" {
                    None
                } else {
                    Some(status_sel)
                },
                public_only: true,
                sort: Some(sort),
                limit: LIST_PAGE_SIZE,
                offset: 0,
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default();
        let card = build_browse_card(status_sel, sort, &items, 1, total);
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    // ── Browse: Pagination (`sug:browse:page:<status>:<sort>:<prev|next>:<page>` or legacy `...:<page>`)
    if let Some(rest) = cid.strip_prefix(BROWSE_PAGE_PREFIX) {
        let parts: Vec<&str> = rest.split(':').collect();
        let (status_raw, sort_raw, page_raw) = match parts.as_slice() {
            [st, srt, pg] => (*st, *srt, *pg),
            [st, srt, "prev" | "next", pg] | [st, srt, pg, "prev" | "next"] => (*st, *srt, *pg),
            _ => return,
        };
        let status_sel = if suggestions::is_public_status(status_raw) {
            status_raw
        } else {
            "all"
        };
        let sort = SuggestionSort::from_str_opt(Some(sort_raw));
        let page = page_raw.parse::<i64>().unwrap_or(1).clamp(1, 10_000);
        let offset = page.saturating_sub(1).saturating_mul(LIST_PAGE_SIZE);
        let _ = comp.defer(&ctx.http).await;
        let (items, total) = suggestions::list_suggestions(
            &state.pool,
            gid,
            &SuggestionFilter {
                status: if status_sel == "all" {
                    None
                } else {
                    Some(status_sel)
                },
                public_only: true,
                sort: Some(sort),
                limit: LIST_PAGE_SIZE,
                offset,
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default();
        let card = build_browse_card(status_sel, sort, &items, page, total);
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    // ── Mine: Pagination (`sug:mine:page:<prev|next>:<page>` or legacy `sug:mine:page:<page>`)
    if let Some(raw_page) = cid.strip_prefix(MINE_PAGE_PREFIX) {
        let page_str = raw_page
            .strip_prefix("prev:")
            .or_else(|| raw_page.strip_prefix("next:"))
            .or_else(|| raw_page.strip_suffix(":prev"))
            .or_else(|| raw_page.strip_suffix(":next"))
            .unwrap_or(raw_page);
        let page = page_str.parse::<i64>().unwrap_or(1).clamp(1, 10_000);
        let offset = page.saturating_sub(1).saturating_mul(LIST_PAGE_SIZE);
        let _ = comp.defer(&ctx.http).await;
        let cfg = suggestions::get_settings(&state.pool, gid)
            .await
            .unwrap_or_else(|_| suggestions::SuggestionSettingsRow::defaults_for(gid));
        let (items, total) = suggestions::list_suggestions(
            &state.pool,
            gid,
            &SuggestionFilter {
                author_id: Some(uid),
                sort: Some(SuggestionSort::Newest),
                limit: LIST_PAGE_SIZE,
                offset,
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default();
        let card = build_mine_card(&items, page, total, cfg.allow_anonymous, None);
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    // ── Mine: Visibility toggle select (`sug:mine:attr`) ────────────────────
    if cid == MINE_ATTR_SELECT {
        let Some(val) = selected_string_value(comp) else {
            return;
        };
        let parts: Vec<&str> = val.split(':').collect();
        let Ok(sid) = parts[0].parse::<i64>() else {
            return;
        };
        let page = parts
            .get(1)
            .and_then(|p| p.parse::<i64>().ok())
            .unwrap_or(1)
            .clamp(1, 10_000);
        let _ = comp.defer(&ctx.http).await;

        let notice = match suggestions::get_suggestion(&state.pool, gid, sid).await {
            Ok(Some(row)) => {
                let next = !row.show_author_name;
                match suggestions::set_author_visibility(&state.pool, gid, sid, uid, next).await {
                    Ok(updated) => {
                        let has_board_post = updated.board_channel_id.is_some()
                            && updated.board_message_id.is_some();
                        let (_, board_synced) = refresh_suggestion_board_card_with_status(
                            &ctx.http,
                            Some(&ctx.cache),
                            state,
                            gid,
                            sid,
                        )
                        .await;
                        if has_board_post && !board_synced {
                            if next {
                                format!(
                                    "Saved preference to show your name on Suggestion #{sid}, but I couldn't update the public board post right now."
                                )
                            } else {
                                format!(
                                    "Saved preference to hide your name on Suggestion #{sid}, but I couldn't update the public board post right now — your name may still appear on the board until it refreshes."
                                )
                            }
                        } else if next {
                            format!("Suggestion #{sid} now shows your server name.")
                        } else {
                            format!("Suggestion #{sid} is now anonymous publicly.")
                        }
                    }
                    Err(err) => err.user_message(),
                }
            }
            _ => "Suggestion not found.".to_string(),
        };

        let cfg = suggestions::get_settings(&state.pool, gid)
            .await
            .unwrap_or_else(|_| suggestions::SuggestionSettingsRow::defaults_for(gid));
        let (items, total) = suggestions::list_suggestions(
            &state.pool,
            gid,
            &SuggestionFilter {
                author_id: Some(uid),
                sort: Some(SuggestionSort::Newest),
                limit: LIST_PAGE_SIZE,
                offset: page.saturating_sub(1).saturating_mul(LIST_PAGE_SIZE),
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default();
        let card = build_mine_card(&items, page, total, cfg.allow_anonymous, Some(&notice));
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    // ── Staff mod-alert Approve / Reject buttons (`sug:mod:approve:<id>`) ───
    if let Some(rest) = cid.strip_prefix(MOD_ACTION_PREFIX) {
        if !caller_is_staff_mod(ctx, guild_id, comp.member.as_deref(), comp.user.id, state).await {
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                build_info_card(
                    Color::RED,
                    "Moderator Permission Required",
                    "Only server moderators and admins can review pending suggestions.",
                ),
            )
            .await;
            return;
        }
        let parts: Vec<&str> = rest.split(':').collect();
        if parts.len() != 2 {
            return;
        }
        let action = parts[0];
        let Ok(sid) = parts[1].parse::<i64>() else {
            return;
        };

        if action == "reject" {
            let Ok(Some(row)) = suggestions::get_suggestion(&state.pool, gid, sid).await else {
                reply_comp_ephemeral(
                    &ctx.http,
                    comp,
                    build_info_card(Color::GOLD, "Not Found", "Suggestion not found."),
                )
                .await;
                return;
            };
            if row.status != "pending" {
                let _ = comp.defer_ephemeral(&ctx.http).await;
                sync_suggestion_mod_alert(
                    &ctx.http,
                    Some(&ctx.cache),
                    gid,
                    &row,
                    "Another staff member",
                )
                .await;
                edit_comp_deferred(
                    &ctx.http,
                    comp,
                    build_info_card(
                        Color::GOLD,
                        "Already Reviewed",
                        format!("Suggestion #{sid} has already been reviewed."),
                    ),
                )
                .await;
                return;
            }
            if row.author_id == uid as i64 {
                reply_comp_ephemeral(
                    &ctx.http,
                    comp,
                    build_info_card(
                        Color::GOLD,
                        "Self-Review Blocked",
                        "You cannot approve or reject your own suggestion.",
                    ),
                )
                .await;
                return;
            }
            let modal = build_reject_modal(sid, &row.title);
            let _ = comp
                .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
                .await;
            return;
        }

        if action == "approve" {
            let _ = comp.defer_ephemeral(&ctx.http).await;
            match suggestions::moderate_suggestion(&state.pool, gid, sid, uid, true, None).await {
                Ok(approved) => {
                    let (published_opt, board_synced) = sync_suggestion_board_post_with_status(
                        &ctx.http,
                        Some(&ctx.cache),
                        state,
                        gid,
                        sid,
                    )
                    .await;
                    let published = published_opt.unwrap_or(approved);
                    let mod_label = comp
                        .member
                        .as_ref()
                        .map(|m| m.display_name().to_string())
                        .unwrap_or_else(|| comp.user.name.to_string());
                    sync_suggestion_mod_alert(
                        &ctx.http,
                        Some(&ctx.cache),
                        gid,
                        &published,
                        &mod_label,
                    )
                    .await;
                    let dm_sent =
                        notify_author_suggestion_updated(&ctx.http, gid, &published, "approved")
                            .await;
                    let _ = db::moderation::record_action(
                        &state.pool,
                        gid,
                        "suggestion_approved",
                        Some(published.author_id as u64),
                        published.board_channel_id.map(|v| v as u64),
                        uid,
                        &format!("Approved Suggestion #{}", published.id),
                    )
                    .await;
                    let mut audit = audit_entry_for_user(
                        &comp.user,
                        gid,
                        AuditCategory::Community,
                        "community.suggestion_approved",
                        format!("Approved suggestion #{}", published.id),
                    )
                    .target(
                        AuditTargetType::Suggestion,
                        published.id.to_string(),
                        format!("Suggestion #{}", published.id),
                    )
                    .details(serde_json::json!({
                        "suggestion_id": published.id,
                        "approved": true,
                        "board_synced": board_synced,
                    }));
                    if let Some(author_uid) = from_db_id(published.author_id) {
                        audit = audit.target_user_ref(author_uid.get());
                    }
                    let _ = db::admin_audit::record(&state.pool, audit).await;
                    let publish_note = if board_synced {
                        "and published it to the Suggestion Board."
                    } else {
                        "(status is now Open, though no board post was published — check board channel settings/permissions)."
                    };
                    let dm_note = if dm_sent {
                        " The author was notified via DM."
                    } else {
                        " (Could not DM the author — their DMs may be closed.)"
                    };
                    edit_comp_deferred(
                        &ctx.http,
                        comp,
                        build_info_card(
                            Color::DARK_GREEN,
                            "Suggestion Approved",
                            format!(
                                "Approved Suggestion **#{}** {publish_note}{dm_note}",
                                published.id
                            ),
                        ),
                    )
                    .await;
                }
                Err(err) => {
                    if matches!(err, suggestions::SuggestionError::Conflict(_))
                        && let Ok(Some(current)) =
                            suggestions::get_suggestion(&state.pool, gid, sid).await
                    {
                        sync_suggestion_mod_alert(
                            &ctx.http,
                            Some(&ctx.cache),
                            gid,
                            &current,
                            "Another staff member",
                        )
                        .await;
                    }
                    edit_comp_deferred(
                        &ctx.http,
                        comp,
                        build_info_card(Color::GOLD, "Couldn't Approve", err.user_message()),
                    )
                    .await;
                }
            }
        }
    }
}

async fn handle_modal(ctx: &serenity::Context, modal: &ModalInteraction, state: &AppState) {
    let Some(guild_id) = modal.guild_id else {
        return;
    };
    let gid = guild_id.get();
    let uid = modal.user.id.get();
    let cid = modal.data.custom_id.as_str();

    // ── Submit Suggestion modal (`sug:modal:submit[:anon|:named]`) ─────────
    if cid == MODAL_SUBMIT || cid == MODAL_SUBMIT_ANON || cid == MODAL_SUBMIT_NAMED {
        let _ = modal.defer_ephemeral(&ctx.http).await;
        let vals = ModalValues::extract(&modal.data.components);
        let category = vals
            .select_values(FIELD_CATEGORY)
            .first()
            .map(String::as_str)
            .unwrap_or("general");
        let title = vals.text(FIELD_TITLE).unwrap_or("");
        let body = vals.text(FIELD_BODY).unwrap_or("");
        let (expect_anonymous_allowed, show_name) =
            parse_submit_modal_anonymity(cid, vals.checkbox(FIELD_SHOW_NAME));

        match suggestions::submit_suggestion_checked(
            &state.pool,
            gid,
            uid,
            category,
            title,
            body,
            show_name,
            expect_anonymous_allowed,
        )
        .await
        {
            Ok(row) => {
                let final_row = if row.status == "pending" {
                    post_suggestion_mod_alert(&ctx.http, Some(&ctx.cache), state, gid, &row).await;
                    row
                } else {
                    sync_suggestion_board_post(&ctx.http, Some(&ctx.cache), state, gid, row.id)
                        .await
                        .unwrap_or(row)
                };
                let url = suggestion_board_url(gid, &final_row);
                edit_modal_deferred(
                    &ctx.http,
                    modal,
                    build_submitted_card(&final_row, url.as_deref()),
                )
                .await;
            }
            Err(err) => {
                edit_modal_deferred(
                    &ctx.http,
                    modal,
                    build_info_card(
                        Color::GOLD,
                        "Couldn't Submit Suggestion",
                        err.user_message(),
                    ),
                )
                .await;
            }
        }
        return;
    }

    // ── Staff Reject modal (`sug:modal:reject:<id>`) ────────────────────────
    if let Some(raw_id) = cid.strip_prefix(MODAL_REJECT_PREFIX) {
        let Ok(sid) = raw_id.parse::<i64>() else {
            return;
        };
        let _ = modal.defer_ephemeral(&ctx.http).await;
        if !caller_is_staff_mod(ctx, guild_id, modal.member.as_deref(), modal.user.id, state).await
        {
            edit_modal_deferred(
                &ctx.http,
                modal,
                build_info_card(
                    Color::RED,
                    "Moderator Permission Required",
                    "Only server moderators and admins can reject suggestions.",
                ),
            )
            .await;
            return;
        }
        let vals = ModalValues::extract(&modal.data.components);
        let reason = vals.text(FIELD_REJECT_REASON);

        match suggestions::moderate_suggestion(&state.pool, gid, sid, uid, false, reason).await {
            Ok(rejected) => {
                let mod_label = modal
                    .member
                    .as_ref()
                    .map(|m| m.display_name().to_string())
                    .unwrap_or_else(|| modal.user.name.to_string());
                sync_suggestion_mod_alert(&ctx.http, Some(&ctx.cache), gid, &rejected, &mod_label)
                    .await;
                let dm_sent =
                    notify_author_suggestion_updated(&ctx.http, gid, &rejected, "rejected").await;
                let _ = db::moderation::record_action(
                    &state.pool,
                    gid,
                    "suggestion_rejected",
                    Some(rejected.author_id as u64),
                    rejected.mod_alert_channel_id.map(|v| v as u64),
                    uid,
                    rejected
                        .staff_response
                        .as_deref()
                        .unwrap_or("Rejected pending suggestion"),
                )
                .await;
                let mut audit = audit_entry_for_user(
                    &modal.user,
                    gid,
                    AuditCategory::Community,
                    "community.suggestion_rejected",
                    format!("Rejected suggestion #{}", rejected.id),
                )
                .target(
                    AuditTargetType::Suggestion,
                    rejected.id.to_string(),
                    format!("Suggestion #{}", rejected.id),
                )
                .details(serde_json::json!({
                    "suggestion_id": rejected.id,
                    "approved": false,
                    "has_reason": rejected.staff_response.as_deref().is_some_and(|s| !s.trim().is_empty()),
                }));
                if let Some(author_uid) = from_db_id(rejected.author_id) {
                    audit = audit.target_user_ref(author_uid.get());
                }
                let _ = db::admin_audit::record(&state.pool, audit).await;
                let dm_note = if dm_sent {
                    "and sent a polite DM notification to the author."
                } else {
                    "(could not DM the author — their DMs may be closed)."
                };
                edit_modal_deferred(
                    &ctx.http,
                    modal,
                    build_info_card(
                        Color::ORANGE,
                        "Suggestion Rejected",
                        format!("Rejected Suggestion **#{}** {dm_note}", rejected.id),
                    ),
                )
                .await;
            }
            Err(err) => {
                if matches!(err, suggestions::SuggestionError::Conflict(_))
                    && let Ok(Some(current)) =
                        suggestions::get_suggestion(&state.pool, gid, sid).await
                {
                    sync_suggestion_mod_alert(
                        &ctx.http,
                        Some(&ctx.cache),
                        gid,
                        &current,
                        "Another staff member",
                    )
                    .await;
                }
                edit_modal_deferred(
                    &ctx.http,
                    modal,
                    build_info_card(Color::GOLD, "Couldn't Reject", err.user_message()),
                )
                .await;
            }
        }
    }
}

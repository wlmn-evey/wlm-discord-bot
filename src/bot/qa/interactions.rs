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
use crate::db::qa::{self, DISCORD_MODAL_BODY_MAX_LEN, QuestionFilter, VoteTarget};
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::cards::{
    ACCEPT_PICK_PREFIX, ANSWER_BTN_PREFIX, ASK_CAT_PAGE_PREFIX, ASK_CAT_PICK, ATTR_A_PREFIX,
    ATTR_Q_PREFIX, AnswerRenderItem, BROWSE_CAT_SELECT, BROWSE_PAGE_PREFIX, EDIT_BTN_PREFIX,
    FORUM_ACCEPT_PREFIX, FORUM_VOTE_A_PREFIX, FORUM_VOTE_Q_PREFIX, HUB_BTN_ASK, HUB_BTN_BROWSE,
    HUB_BTN_MINE, HUB_BTN_MINE_ANSWERS, LIST_PAGE_SIZE, MINE_ANS_ATTR_SELECT,
    MINE_ANSWERS_PAGE_PREFIX, MINE_PAGE_PREFIX, MOD_A_PREFIX, MOD_Q_PREFIX, OPEN_QUESTION_SELECT,
    SEARCH_PAGE_PREFIX, VOTE_ANS_PICK_PREFIX, VOTE_Q_PREFIX, build_answer_submitted_card,
    build_ask_category_picker_card, build_browse_card, build_info_card, build_mine_answers_card,
    build_mine_card, build_question_detail_card, build_question_submitted_card, build_search_card,
    resolve_search_query,
};
use super::modals::{
    FIELD_BODY, FIELD_CATEGORY, FIELD_REJECT_REASON, FIELD_SHOW_NAME, FIELD_TAGS, FIELD_TITLE,
    MAX_DISCORD_SELECT_OPTIONS, MODAL_ANSWER_PREFIX, MODAL_ASK, MODAL_ASK_CAT_PREFIX,
    MODAL_EDIT_PREFIX, MODAL_REJECT_A_PREFIX, MODAL_REJECT_Q_PREFIX, build_answer_modal,
    build_ask_modal, build_ask_step2_modal, build_edit_modal, build_reject_modal,
};
use super::{
    QA_CUSTOM_ID_PREFIX, notify_author_answer_accepted, notify_author_answer_moderated,
    notify_author_question_moderated, post_answer_mod_alert, post_question_mod_alert,
    refresh_pending_question_mod_alert, resolve_public_author_label, sync_answer_forum_message,
    sync_answer_forum_message_debounced, sync_answer_mod_alert, sync_question_and_answers_forum,
    sync_question_forum_post, sync_question_forum_post_debounced, sync_question_mod_alert,
};

fn qa_opt_out_card() -> Vec<CreateComponent<'static>> {
    build_info_card(
        Color::GOLD,
        "Q&A Opt-Out Active",
        "You currently have a privacy opt-out active for Q&A participation. Run `/privacy opt-in` if you'd like to ask, answer, or vote in Q&A again.",
    )
}

async fn is_qa_restricted(state: &AppState, guild_id: u64, user_id: u64) -> bool {
    state
        .is_privacy_restricted(guild_id, user_id, "qa_participation")
        .await
}

fn check_qa_comp_approved(
    ctx: &serenity::Context,
    guild_id: GuildId,
    comp: &ComponentInteraction,
    state: &AppState,
    gcfg: &crate::db::guilds::ResolvedGuildConfig,
) -> Result<(), &'static str> {
    if let Some(member) = comp.member.as_deref() {
        return crate::bot::approval::is_member_approved_for_community(
            &ctx.cache,
            guild_id,
            member,
            &state.config,
            gcfg,
        );
    }
    if let Some(member) = ctx
        .cache
        .guild(guild_id)
        .and_then(|g| g.members.get(&comp.user.id).cloned())
    {
        return crate::bot::approval::is_member_approved_for_community(
            &ctx.cache,
            guild_id,
            &member,
            &state.config,
            gcfg,
        );
    }
    if gcfg.approval_enabled {
        return Err(
            "Could not verify your server membership right now. Please try again in a moment.",
        );
    }
    Ok(())
}

fn log_qa_error(context: &str, err: &qa::QaError) {
    if matches!(err, qa::QaError::Database(_)) {
        warn!(context, error = %err, "Database error during Q&A interaction");
    }
}

async fn followup_comp_ephemeral<'a>(
    http: &serenity::Http,
    comp: &ComponentInteraction,
    components: Vec<CreateComponent<'a>>,
) {
    let _ = crate::bot::ui::send_v2_followup(
        http,
        &comp.token,
        components,
        CreateAllowedMentions::new(),
        true,
    )
    .await;
}

/// Global persistent dispatcher for all `qa:*` component and modal interactions.
/// Returns `true` if the interaction was claimed and handled.
pub async fn handle_qa_interaction(
    ctx: &serenity::Context,
    interaction: &Interaction,
    state: &AppState,
) -> bool {
    match interaction {
        Interaction::Component(comp) if comp.data.custom_id.starts_with(QA_CUSTOM_ID_PREFIX) => {
            handle_component(ctx, comp, state).await;
            true
        }
        Interaction::Modal(modal) if modal.data.custom_id.starts_with(QA_CUSTOM_ID_PREFIX) => {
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
        warn!(custom_id = %comp.data.custom_id, error = %err, "Failed to edit Q&A component response");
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
        warn!(custom_id = %modal.data.custom_id, error = %err, "Failed to edit Q&A modal response");
    }
}

fn selected_string_value(comp: &ComponentInteraction) -> Option<&str> {
    match &comp.data.kind {
        ComponentInteractionDataKind::StringSelect { values } => values.first().map(|s| s.as_str()),
        _ => None,
    }
}

async fn render_question_detail(
    ctx: &serenity::Context,
    state: &AppState,
    guild_id: u64,
    question_id: i64,
    viewer_id: u64,
    count_view: bool,
    flash_notice: Option<&str>,
) -> Vec<CreateComponent<'static>> {
    let Ok(Some(mut question)) = qa::get_question(&state.pool, guild_id, question_id).await else {
        return build_info_card(
            Color::GOLD,
            "Question Not Found",
            "That Q&A question could not be found.",
        );
    };

    let is_author = question.author_id == viewer_id as i64;
    if question.status != "approved" && question.status != "closed" && !is_author {
        return build_info_card(
            Color::GOLD,
            "Question Not Available",
            "This question is not publicly visible right now.",
        );
    }
    if !is_author {
        let cat_enabled = qa::get_category(&state.pool, guild_id, question.category_id)
            .await
            .ok()
            .flatten()
            .is_some_and(|c| c.enabled);
        if !cat_enabled {
            return build_info_card(
                Color::GOLD,
                "Question Not Available",
                "This question is not publicly visible right now.",
            );
        }
    }

    if count_view
        && question.status == "approved"
        && qa::increment_view_count_if_approved(&state.pool, guild_id, question_id)
            .await
            .unwrap_or(false)
    {
        question.view_count += 1;
    }

    let tags = qa::list_tags_for_question(&state.pool, guild_id, question_id)
        .await
        .unwrap_or_default();
    let viewer_q_vote =
        qa::get_user_vote(&state.pool, viewer_id, VoteTarget::Question, question_id)
            .await
            .ok()
            .flatten();

    let (raw_answers, total_answers) =
        qa::list_answers(&state.pool, guild_id, question_id, true, 10, 0)
            .await
            .unwrap_or_default();

    let mut rendered_answers = Vec::with_capacity(raw_answers.len());
    for ans in raw_answers {
        let label = resolve_public_author_label(
            Some(&ctx.cache),
            guild_id,
            ans.author_id,
            ans.show_author_name,
        );
        let v = qa::get_user_vote(&state.pool, viewer_id, VoteTarget::Answer, ans.id)
            .await
            .ok()
            .flatten();
        rendered_answers.push(AnswerRenderItem {
            answer: ans,
            author_label: label,
            viewer_vote: v,
        });
    }

    let q_author_label = resolve_public_author_label(
        Some(&ctx.cache),
        guild_id,
        question.author_id,
        question.show_author_name,
    );

    build_question_detail_card(
        &question,
        &tags,
        &q_author_label,
        viewer_id,
        viewer_q_vote,
        &rendered_answers,
        total_answers,
        flash_notice,
    )
}

async fn ensure_qa_enabled_comp(
    http: &serenity::Http,
    comp: &ComponentInteraction,
    cfg_res: qa::QaResult<qa::QaSettingsRow>,
) -> bool {
    match cfg_res {
        Ok(cfg) if cfg.enabled => true,
        Ok(_) => {
            reply_comp_ephemeral(
                http,
                comp,
                build_info_card(
                    Color::DARK_GREY,
                    "Q&A Unavailable",
                    "The Q&A system is currently paused by server staff.",
                ),
            )
            .await;
            false
        }
        Err(_) => {
            reply_comp_ephemeral(
                http,
                comp,
                build_info_card(Color::RED, "Temporary Error", "Couldn't load Q&A settings."),
            )
            .await;
            false
        }
    }
}

async fn handle_component(ctx: &serenity::Context, comp: &ComponentInteraction, state: &AppState) {
    let Some(guild_id) = comp.guild_id else {
        reply_comp_ephemeral(
            &ctx.http,
            comp,
            build_info_card(
                Color::GOLD,
                "Server Only",
                "Community Q&A can only be used inside the server.",
            ),
        )
        .await;
        return;
    };
    let gid = guild_id.get();
    if !state.is_guild_allowed(gid) {
        reply_comp_ephemeral(
            &ctx.http,
            comp,
            build_info_card(
                Color::DARK_GREY,
                "Q&A Unavailable",
                "Community Q&A isn't enabled in this server.",
            ),
        )
        .await;
        return;
    }
    let uid = comp.user.id.get();
    let cid = comp.data.custom_id.as_str();

    // Staff moderation buttons live in the staff channel and work even if public Q&A is paused.
    if cid.starts_with(MOD_Q_PREFIX) || cid.starts_with(MOD_A_PREFIX) {
        handle_staff_mod_button(ctx, comp, state, guild_id).await;
        return;
    }

    if cid.starts_with("qa:noop:") {
        let _ = comp.defer(&ctx.http).await;
        return;
    }

    // 1. Modal-opening interactions MUST NOT defer before create_response(Modal), so parallelize
    //    all pre-modal DB checks into a single round-trip (`QA-18`).
    if cid == HUB_BTN_ASK {
        let (gcfg, cfg_res, restricted, categories_res, tags_res) = tokio::join!(
            state.guild_config(gid),
            qa::get_settings(&state.pool, gid),
            is_qa_restricted(state, gid, uid),
            qa::list_categories(&state.pool, gid, true),
            qa::list_tags(&state.pool, gid),
        );
        if let Err(msg) = check_qa_comp_approved(ctx, guild_id, comp, state, &gcfg) {
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                build_info_card(Color::GOLD, "Not Yet Available", msg),
            )
            .await;
            return;
        }
        if !ensure_qa_enabled_comp(&ctx.http, comp, cfg_res).await {
            return;
        }
        if restricted {
            reply_comp_ephemeral(&ctx.http, comp, qa_opt_out_card()).await;
            return;
        }
        let categories = categories_res.unwrap_or_default();
        if categories.is_empty() {
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                build_info_card(
                    Color::GOLD,
                    "Q&A Isn't Set Up Yet",
                    "Server admins haven't added any active Q&A categories yet. Please check back soon!",
                ),
            )
            .await;
            return;
        }
        if categories.len() <= MAX_DISCORD_SELECT_OPTIONS {
            let tags = tags_res.unwrap_or_default();
            let modal = build_ask_modal(&categories, &tags);
            let _ = comp
                .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
                .await;
        } else {
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                build_ask_category_picker_card(&categories, 1),
            )
            .await;
        }
        return;
    }

    if cid == ASK_CAT_PICK {
        let Some(cat_id) = selected_string_value(comp).and_then(|v| v.parse::<i64>().ok()) else {
            return;
        };
        let (gcfg, cfg_res, restricted, cat_res, tags_res) = tokio::join!(
            state.guild_config(gid),
            qa::get_settings(&state.pool, gid),
            is_qa_restricted(state, gid, uid),
            qa::get_category(&state.pool, gid, cat_id),
            qa::list_tags(&state.pool, gid),
        );
        if let Err(msg) = check_qa_comp_approved(ctx, guild_id, comp, state, &gcfg) {
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                build_info_card(Color::GOLD, "Not Yet Available", msg),
            )
            .await;
            return;
        }
        if !ensure_qa_enabled_comp(&ctx.http, comp, cfg_res).await {
            return;
        }
        if restricted {
            reply_comp_ephemeral(&ctx.http, comp, qa_opt_out_card()).await;
            return;
        }
        if let Ok(Some(cat)) = cat_res
            && cat.enabled
        {
            let tags = tags_res.unwrap_or_default();
            let modal = build_ask_step2_modal(&cat, &tags);
            let _ = comp
                .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
                .await;
        } else {
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                build_info_card(
                    Color::GOLD,
                    "Category Unavailable",
                    "That category is no longer active. Please pick another.",
                ),
            )
            .await;
        }
        return;
    }

    if let Some(qid_str) = cid.strip_prefix(ANSWER_BTN_PREFIX) {
        let Ok(qid) = qid_str.parse::<i64>() else {
            return;
        };
        let (gcfg, cfg_res, restricted, q_res, enabled_cats_res) = tokio::join!(
            state.guild_config(gid),
            qa::get_settings(&state.pool, gid),
            is_qa_restricted(state, gid, uid),
            qa::get_question(&state.pool, gid, qid),
            qa::list_categories(&state.pool, gid, true),
        );
        if let Err(msg) = check_qa_comp_approved(ctx, guild_id, comp, state, &gcfg) {
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                build_info_card(Color::GOLD, "Not Yet Available", msg),
            )
            .await;
            return;
        }
        if !ensure_qa_enabled_comp(&ctx.http, comp, cfg_res).await {
            return;
        }
        if restricted {
            reply_comp_ephemeral(&ctx.http, comp, qa_opt_out_card()).await;
            return;
        }
        let enabled_cats = enabled_cats_res.unwrap_or_default();
        match q_res {
            Ok(Some(q)) if q.status == "approved" => {
                if !enabled_cats.iter().any(|c| c.id == q.category_id) {
                    reply_comp_ephemeral(
                        &ctx.http,
                        comp,
                        build_info_card(
                            Color::GOLD,
                            "Category Disabled",
                            "This question's category is currently disabled and cannot accept new answers.",
                        ),
                    )
                    .await;
                    return;
                }
                let modal = build_answer_modal(&q);
                let _ = comp
                    .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
                    .await;
            }
            Ok(Some(q)) if q.status == "closed" => {
                reply_comp_ephemeral(
                    &ctx.http,
                    comp,
                    build_info_card(
                        Color::DARK_GREY,
                        "Question Closed",
                        "This question is closed and no longer accepting new answers.",
                    ),
                )
                .await;
            }
            _ => {
                reply_comp_ephemeral(
                    &ctx.http,
                    comp,
                    build_info_card(
                        Color::GOLD,
                        "Cannot Answer",
                        "Only approved, open questions can be answered.",
                    ),
                )
                .await;
            }
        }
        return;
    }

    if let Some(qid_str) = cid.strip_prefix(EDIT_BTN_PREFIX) {
        let Ok(qid) = qid_str.parse::<i64>() else {
            return;
        };
        let (cfg_res, restricted, q_res, all_tags_res, current_tags_res) = tokio::join!(
            qa::get_settings(&state.pool, gid),
            is_qa_restricted(state, gid, uid),
            qa::get_question(&state.pool, gid, qid),
            qa::list_tags(&state.pool, gid),
            qa::list_tags_for_question(&state.pool, gid, qid),
        );
        if !ensure_qa_enabled_comp(&ctx.http, comp, cfg_res).await {
            return;
        }
        if restricted {
            reply_comp_ephemeral(&ctx.http, comp, qa_opt_out_card()).await;
            return;
        }
        match q_res {
            Ok(Some(q)) if q.author_id == uid as i64 => {
                if q.status == "closed" {
                    reply_comp_ephemeral(
                        &ctx.http,
                        comp,
                        build_info_card(
                            Color::DARK_GREY,
                            "Question Closed",
                            "Closed questions cannot be edited.",
                        ),
                    )
                    .await;
                    return;
                }
                if q.body.chars().count() > DISCORD_MODAL_BODY_MAX_LEN {
                    reply_comp_ephemeral(
                        &ctx.http,
                        comp,
                        build_info_card(
                            Color::GOLD,
                            "Too Long for Discord Form",
                            "This question's text exceeds Discord's 4,000-character form limit, so it cannot be edited inside Discord.",
                        ),
                    )
                    .await;
                    return;
                }
                let all_tags = all_tags_res.unwrap_or_default();
                let current_tags = current_tags_res.unwrap_or_default();
                let modal = build_edit_modal(&q, &all_tags, &current_tags);
                let _ = comp
                    .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
                    .await;
            }
            _ => {
                reply_comp_ephemeral(
                    &ctx.http,
                    comp,
                    build_info_card(
                        Color::RED,
                        "Not Allowed",
                        "Only the question author can edit this question.",
                    ),
                )
                .await;
            }
        }
        return;
    }

    // Check Q&A enabled flag for all remaining member interactions.
    if !ensure_qa_enabled_comp(&ctx.http, comp, qa::get_settings(&state.pool, gid).await).await {
        return;
    }

    if let Some(page_str) = cid.strip_prefix(ASK_CAT_PAGE_PREFIX) {
        let page = page_str.parse::<i64>().unwrap_or(1).max(1);
        let _ = comp.defer(&ctx.http).await;
        if is_qa_restricted(state, gid, uid).await {
            edit_comp_deferred(&ctx.http, comp, qa_opt_out_card()).await;
            return;
        }
        let categories = qa::list_categories(&state.pool, gid, true)
            .await
            .unwrap_or_default();
        if categories.is_empty() {
            edit_comp_deferred(
                &ctx.http,
                comp,
                build_info_card(
                    Color::GOLD,
                    "Q&A Isn't Set Up Yet",
                    "Server admins haven't added any active Q&A categories yet.",
                ),
            )
            .await;
        } else {
            edit_comp_deferred(
                &ctx.http,
                comp,
                build_ask_category_picker_card(&categories, page),
            )
            .await;
        }
        return;
    }

    // 2. Hub Browse / Mine buttons: if clicked on a public hub panel, send ephemeral reply;
    //    if clicked inside an already-ephemeral card, update in place!
    let is_ephemeral_msg = comp
        .message
        .flags
        .is_some_and(|f| f.contains(MessageFlags::EPHEMERAL));

    if cid == HUB_BTN_BROWSE {
        if is_ephemeral_msg {
            let _ = comp.defer(&ctx.http).await;
        } else {
            let _ = comp.defer_ephemeral(&ctx.http).await;
        }
        let categories = qa::list_public_categories(&state.pool, gid)
            .await
            .unwrap_or_default();
        let (questions, total) = qa::list_questions(
            &state.pool,
            gid,
            &QuestionFilter {
                status: Some("approved"),
                enabled_categories_only: true,
                limit: LIST_PAGE_SIZE,
                offset: 0,
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default();
        let qids: Vec<i64> = questions.iter().map(|q| q.id).collect();
        let tags_by_q = qa::list_tags_for_questions(&state.pool, gid, &qids)
            .await
            .unwrap_or_default();
        let card = build_browse_card(&categories, None, &questions, &tags_by_q, 1, total);
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    if cid == HUB_BTN_MINE {
        if is_ephemeral_msg {
            let _ = comp.defer(&ctx.http).await;
        } else {
            let _ = comp.defer_ephemeral(&ctx.http).await;
        }
        let (questions, total) = qa::list_questions(
            &state.pool,
            gid,
            &QuestionFilter {
                author_id: Some(uid),
                limit: LIST_PAGE_SIZE,
                offset: 0,
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default();
        let qids: Vec<i64> = questions.iter().map(|q| q.id).collect();
        let tags_by_q = qa::list_tags_for_questions(&state.pool, gid, &qids)
            .await
            .unwrap_or_default();
        let card = build_mine_card(&questions, &tags_by_q, 1, total);
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    if cid == HUB_BTN_MINE_ANSWERS {
        if is_ephemeral_msg {
            let _ = comp.defer(&ctx.http).await;
        } else {
            let _ = comp.defer_ephemeral(&ctx.http).await;
        }
        let (answers, total) = qa::list_user_answers(&state.pool, gid, uid, LIST_PAGE_SIZE, 0)
            .await
            .unwrap_or_default();
        let forum_ids = load_forum_answer_ids(&state.pool, gid, &answers).await;
        let card = build_mine_answers_card(&answers, &forum_ids, 1, total, None);
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    if let Some(page_str) = cid.strip_prefix(MINE_ANSWERS_PAGE_PREFIX) {
        let page = page_str.parse::<i64>().unwrap_or(1).clamp(1, 10_000);
        let _ = comp.defer(&ctx.http).await;
        let offset = page.saturating_sub(1).saturating_mul(LIST_PAGE_SIZE);
        let (answers, total) = qa::list_user_answers(&state.pool, gid, uid, LIST_PAGE_SIZE, offset)
            .await
            .unwrap_or_default();
        let forum_ids = load_forum_answer_ids(&state.pool, gid, &answers).await;
        let card = build_mine_answers_card(&answers, &forum_ids, page, total, None);
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    if cid == MINE_ANS_ATTR_SELECT {
        let Some(raw) = selected_string_value(comp) else {
            return;
        };
        let parts: Vec<&str> = raw.split(':').collect();
        if parts.len() != 3 {
            return;
        }
        let Ok(aid) = parts[0].parse::<i64>() else {
            return;
        };
        let show_name = parts[1] == "1";
        let page = parts[2].parse::<i64>().unwrap_or(1).clamp(1, 10_000);
        let _ = comp.defer(&ctx.http).await;
        if is_qa_restricted(state, gid, uid).await {
            edit_comp_deferred(&ctx.http, comp, qa_opt_out_card()).await;
            return;
        }
        let notice = match toggle_mine_answer_attribution(&state.pool, gid, aid, uid, show_name)
            .await
        {
            Ok(ToggleAnswerAttributionOutcome::Updated) => {
                let _ =
                    sync_answer_forum_message(&ctx.http, Some(&ctx.cache), &state.pool, gid, aid)
                        .await;
                if show_name {
                    format!("👤 Your display name is now shown on Answer #{aid}.")
                } else {
                    format!("🕶️ Answer #{aid} is now anonymous publicly.")
                }
            }
            Ok(ToggleAnswerAttributionOutcome::ForumMessageImmutable) => {
                format!(
                    "ℹ️ Answer #{aid} was posted directly in a Discord Forum thread. Direct Discord Forum messages remain attributed to your Discord account unless deleted directly in Discord."
                )
            }
            Err(err) => {
                log_qa_error("mine_ans_attr", &err);
                format!("⚠️ {}", err.user_message())
            }
        };
        let offset = page.saturating_sub(1).saturating_mul(LIST_PAGE_SIZE);
        let (answers, total) = qa::list_user_answers(&state.pool, gid, uid, LIST_PAGE_SIZE, offset)
            .await
            .unwrap_or_default();
        let forum_ids = load_forum_answer_ids(&state.pool, gid, &answers).await;
        let card = build_mine_answers_card(&answers, &forum_ids, page, total, Some(&notice));
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    // 3. In-place updating views (filter, paging, opening question, voting, accepting, attribution).
    if cid == BROWSE_CAT_SELECT {
        let Some(raw) = selected_string_value(comp) else {
            return;
        };
        let selected_cat = if raw == "all" {
            None
        } else {
            raw.parse::<i64>().ok()
        };
        let _ = comp.defer(&ctx.http).await;
        let categories = qa::list_public_categories(&state.pool, gid)
            .await
            .unwrap_or_default();
        let (questions, total) = qa::list_questions(
            &state.pool,
            gid,
            &QuestionFilter {
                status: Some("approved"),
                category_id: selected_cat,
                enabled_categories_only: true,
                limit: LIST_PAGE_SIZE,
                offset: 0,
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default();
        let qids: Vec<i64> = questions.iter().map(|q| q.id).collect();
        let tags_by_q = qa::list_tags_for_questions(&state.pool, gid, &qids)
            .await
            .unwrap_or_default();
        let card = build_browse_card(&categories, selected_cat, &questions, &tags_by_q, 1, total);
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    if let Some(rest) = cid.strip_prefix(BROWSE_PAGE_PREFIX) {
        let Some((cat_tok, page_str)) = rest.split_once(':') else {
            return;
        };
        let selected_cat = if cat_tok == "all" {
            None
        } else {
            cat_tok.parse::<i64>().ok()
        };
        let page = page_str.parse::<i64>().unwrap_or(1).clamp(1, 10_000);
        let _ = comp.defer(&ctx.http).await;
        let categories = qa::list_public_categories(&state.pool, gid)
            .await
            .unwrap_or_default();
        let offset = page.saturating_sub(1).saturating_mul(LIST_PAGE_SIZE);
        let (questions, total) = qa::list_questions(
            &state.pool,
            gid,
            &QuestionFilter {
                status: Some("approved"),
                category_id: selected_cat,
                enabled_categories_only: true,
                limit: LIST_PAGE_SIZE,
                offset,
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default();
        let qids: Vec<i64> = questions.iter().map(|q| q.id).collect();
        let tags_by_q = qa::list_tags_for_questions(&state.pool, gid, &qids)
            .await
            .unwrap_or_default();
        let card = build_browse_card(
            &categories,
            selected_cat,
            &questions,
            &tags_by_q,
            page,
            total,
        );
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    if let Some(rest) = cid.strip_prefix(SEARCH_PAGE_PREFIX) {
        let Some((page_str, query_tok)) = rest.split_once(':') else {
            return;
        };
        let page = page_str.parse::<i64>().unwrap_or(1).clamp(1, 10_000);
        let _ = comp.defer(&ctx.http).await;
        let Some(query) = resolve_search_query(query_tok) else {
            edit_comp_deferred(
                &ctx.http,
                comp,
                build_info_card(
                    Color::GOLD,
                    "Search Session Expired",
                    "This search expired. Please run `/qa search` again to browse more results.",
                ),
            )
            .await;
            return;
        };
        let offset = page.saturating_sub(1).saturating_mul(LIST_PAGE_SIZE);
        let (questions, total) = qa::search_public_questions(
            &state.pool,
            gid,
            &query,
            None,
            None,
            LIST_PAGE_SIZE,
            offset,
        )
        .await
        .unwrap_or_default();
        let qids: Vec<i64> = questions.iter().map(|q| q.id).collect();
        let tags_by_q = qa::list_tags_for_questions(&state.pool, gid, &qids)
            .await
            .unwrap_or_default();
        let card = build_search_card(&query, &questions, &tags_by_q, page, total);
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    if let Some(page_str) = cid.strip_prefix(MINE_PAGE_PREFIX) {
        let page = page_str.parse::<i64>().unwrap_or(1).clamp(1, 10_000);
        let _ = comp.defer(&ctx.http).await;
        let offset = page.saturating_sub(1).saturating_mul(LIST_PAGE_SIZE);
        let (questions, total) = qa::list_questions(
            &state.pool,
            gid,
            &QuestionFilter {
                author_id: Some(uid),
                limit: LIST_PAGE_SIZE,
                offset,
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default();
        let qids: Vec<i64> = questions.iter().map(|q| q.id).collect();
        let tags_by_q = qa::list_tags_for_questions(&state.pool, gid, &qids)
            .await
            .unwrap_or_default();
        let card = build_mine_card(&questions, &tags_by_q, page, total);
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    if cid == OPEN_QUESTION_SELECT {
        let Some(qid) = selected_string_value(comp).and_then(|v| v.parse::<i64>().ok()) else {
            return;
        };
        if is_ephemeral_msg {
            let _ = comp.defer(&ctx.http).await;
        } else {
            let _ = comp.defer_ephemeral(&ctx.http).await;
        }
        let card = render_question_detail(ctx, state, gid, qid, uid, true, None).await;
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    if let Some(rest) = cid.strip_prefix(VOTE_Q_PREFIX) {
        let Some((qid_str, dir)) = rest.split_once(':') else {
            return;
        };
        let Ok(qid) = qid_str.parse::<i64>() else {
            return;
        };
        let value = match dir {
            "up" => 1,
            "down" => -1,
            _ => return,
        };
        let _ = comp.defer(&ctx.http).await;
        if is_qa_restricted(state, gid, uid).await {
            followup_comp_ephemeral(&ctx.http, comp, qa_opt_out_card()).await;
            return;
        }
        let notice = match qa::cast_vote(
            &state.pool,
            gid,
            uid,
            VoteTarget::Question,
            qid,
            value,
            || state.check_qa_vote_flip_allowed(gid, uid, "question", qid),
        )
        .await
        {
            Ok(outcome) => {
                let _ = sync_question_forum_post_debounced(
                    &ctx.http,
                    Some(&ctx.cache),
                    &state.pool,
                    gid,
                    qid,
                )
                .await;
                match outcome.current_vote {
                    Some(1) => format!("👍 Upvoted! Score is now **{}**.", outcome.new_score),
                    Some(-1) => format!("👎 Downvoted. Score is now **{}**.", outcome.new_score),
                    _ => format!("Vote removed. Score is now **{}**.", outcome.new_score),
                }
            }
            Err(err) => {
                log_qa_error("vote_question", &err);
                format!("⚠️ {}", err.user_message())
            }
        };
        let card = render_question_detail(ctx, state, gid, qid, uid, false, Some(&notice)).await;
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    if let Some(qid_str) = cid.strip_prefix(VOTE_ANS_PICK_PREFIX) {
        let Ok(qid) = qid_str.parse::<i64>() else {
            return;
        };
        let Some(raw) = selected_string_value(comp) else {
            return;
        };
        let Some((aid_str, dir)) = raw.split_once(':') else {
            return;
        };
        let Ok(aid) = aid_str.parse::<i64>() else {
            return;
        };
        let value = match dir {
            "up" => 1,
            "down" => -1,
            _ => return,
        };
        let _ = comp.defer(&ctx.http).await;
        if is_qa_restricted(state, gid, uid).await {
            followup_comp_ephemeral(&ctx.http, comp, qa_opt_out_card()).await;
            return;
        }
        let notice = match qa::cast_vote(
            &state.pool,
            gid,
            uid,
            VoteTarget::Answer,
            aid,
            value,
            || state.check_qa_vote_flip_allowed(gid, uid, "answer", aid),
        )
        .await
        {
            Ok(outcome) => {
                let _ = sync_answer_forum_message_debounced(
                    &ctx.http,
                    Some(&ctx.cache),
                    &state.pool,
                    gid,
                    aid,
                )
                .await;
                match outcome.current_vote {
                    Some(1) => format!(
                        "👍 Upvoted Answer #{aid}! Score is now **{}**.",
                        outcome.new_score
                    ),
                    Some(-1) => format!(
                        "👎 Downvoted Answer #{aid}. Score is now **{}**.",
                        outcome.new_score
                    ),
                    _ => format!(
                        "Removed vote on Answer #{aid}. Score is now **{}**.",
                        outcome.new_score
                    ),
                }
            }
            Err(err) => {
                log_qa_error("vote_answer", &err);
                format!("⚠️ {}", err.user_message())
            }
        };
        let card = render_question_detail(ctx, state, gid, qid, uid, false, Some(&notice)).await;
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    if let Some(qid_str) = cid.strip_prefix(ACCEPT_PICK_PREFIX) {
        let Ok(qid) = qid_str.parse::<i64>() else {
            return;
        };
        let Some(aid) = selected_string_value(comp).and_then(|v| v.parse::<i64>().ok()) else {
            return;
        };
        let _ = comp.defer(&ctx.http).await;
        if is_qa_restricted(state, gid, uid).await {
            followup_comp_ephemeral(&ctx.http, comp, qa_opt_out_card()).await;
            return;
        }
        let notice = match qa::accept_answer(&state.pool, gid, qid, aid, uid).await {
            Ok(answer) => {
                let _ = sync_question_and_answers_forum(
                    &ctx.http,
                    Some(&ctx.cache),
                    &state.pool,
                    gid,
                    qid,
                )
                .await;
                if let Ok(Some(q)) = qa::get_question(&state.pool, gid, qid).await {
                    notify_author_answer_accepted(&ctx.http, &q, &answer).await;
                }
                if answer.author_id == uid as i64 {
                    format!(
                        "✅ Marked Answer #{aid} as the accepted solution! (Self-accepted answers do not earn XP.)"
                    )
                } else {
                    format!("✅ Marked Answer #{aid} as the accepted solution!")
                }
            }
            Err(err) => {
                log_qa_error("accept_answer", &err);
                format!("⚠️ {}", err.user_message())
            }
        };
        let card = render_question_detail(ctx, state, gid, qid, uid, false, Some(&notice)).await;
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    if let Some(rest) = cid.strip_prefix(ATTR_Q_PREFIX) {
        let Some((qid_str, flag_str)) = rest.split_once(':') else {
            return;
        };
        let Ok(qid) = qid_str.parse::<i64>() else {
            return;
        };
        let show_name = flag_str == "1";
        let _ = comp.defer(&ctx.http).await;
        if is_qa_restricted(state, gid, uid).await {
            followup_comp_ephemeral(&ctx.http, comp, qa_opt_out_card()).await;
            return;
        }
        let notice = match qa::set_question_attribution(&state.pool, gid, qid, uid, show_name).await
        {
            Ok(_) => {
                let _ =
                    sync_question_forum_post(&ctx.http, Some(&ctx.cache), &state.pool, gid, qid)
                        .await;
                if show_name {
                    "👤 Your display name is now shown on this question.".to_string()
                } else {
                    "🕶️ Your question is now anonymous publicly.".to_string()
                }
            }
            Err(err) => {
                log_qa_error("attr_question", &err);
                format!("⚠️ {}", err.user_message())
            }
        };
        let card = render_question_detail(ctx, state, gid, qid, uid, false, Some(&notice)).await;
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    if let Some(rest) = cid.strip_prefix(ATTR_A_PREFIX) {
        let Some((aid_str, flag_str)) = rest.split_once(':') else {
            return;
        };
        let Ok(aid) = aid_str.parse::<i64>() else {
            return;
        };
        let show_name = flag_str == "1";
        let _ = comp.defer(&ctx.http).await;
        if is_qa_restricted(state, gid, uid).await {
            followup_comp_ephemeral(&ctx.http, comp, qa_opt_out_card()).await;
            return;
        }
        match qa::set_answer_attribution(&state.pool, gid, aid, uid, show_name).await {
            Ok(ans) => {
                let _ =
                    sync_answer_forum_message(&ctx.http, Some(&ctx.cache), &state.pool, gid, aid)
                        .await;
                if let Ok(Some(q)) = qa::get_question(&state.pool, gid, ans.question_id).await {
                    let card = build_answer_submitted_card(&q, &ans);
                    edit_comp_deferred(&ctx.http, comp, card).await;
                } else {
                    edit_comp_deferred(
                        &ctx.http,
                        comp,
                        build_info_card(
                            Color::DARK_GREEN,
                            "Visibility Updated",
                            if show_name {
                                "Your display name is now shown on this answer."
                            } else {
                                "Your answer is now anonymous publicly."
                            },
                        ),
                    )
                    .await;
                }
            }
            Err(err) => {
                log_qa_error("attr_answer", &err);
                edit_comp_deferred(
                    &ctx.http,
                    comp,
                    build_info_card(
                        Color::GOLD,
                        "Couldn't Update Visibility",
                        err.user_message(),
                    ),
                )
                .await;
            }
        }
        return;
    }

    // Public Discord Forum card buttons (vote on question/answer, accept answer)
    if let Some(rest) = cid.strip_prefix(FORUM_VOTE_Q_PREFIX) {
        let Some((qid_str, val_str)) = rest.split_once(':') else {
            return;
        };
        let (Ok(qid), Ok(value)) = (qid_str.parse::<i64>(), val_str.parse::<i64>()) else {
            return;
        };
        let _ = comp.defer_ephemeral(&ctx.http).await;
        if is_qa_restricted(state, gid, uid).await {
            edit_comp_deferred(&ctx.http, comp, qa_opt_out_card()).await;
            return;
        }
        let (accent, title, msg) = match qa::cast_vote(
            &state.pool,
            gid,
            uid,
            VoteTarget::Question,
            qid,
            value,
            || state.check_qa_vote_flip_allowed(gid, uid, "question", qid),
        )
        .await
        {
            Ok(outcome) => {
                let _ = sync_question_forum_post_debounced(
                    &ctx.http,
                    Some(&ctx.cache),
                    &state.pool,
                    gid,
                    qid,
                )
                .await;
                let text = match outcome.current_vote {
                    Some(1) => format!(
                        "👍 Upvoted Question #{qid}! Score is now **{}**.",
                        outcome.new_score
                    ),
                    Some(-1) => format!(
                        "👎 Downvoted Question #{qid}. Score is now **{}**.",
                        outcome.new_score
                    ),
                    _ => format!(
                        "Removed your vote on Question #{qid}. Score is now **{}**.",
                        outcome.new_score
                    ),
                };
                (Color::DARK_GREEN, "Vote Recorded", text)
            }
            Err(err) => {
                log_qa_error("forum_vote_question", &err);
                (Color::GOLD, "Couldn't Record Vote", err.user_message())
            }
        };
        edit_comp_deferred(&ctx.http, comp, build_info_card(accent, title, msg)).await;
        return;
    }

    if let Some(rest) = cid.strip_prefix(FORUM_VOTE_A_PREFIX) {
        let parts: Vec<&str> = rest.split(':').collect();
        if parts.len() != 3 {
            return;
        }
        let (Ok(_qid), Ok(aid), Ok(value)) = (
            parts[0].parse::<i64>(),
            parts[1].parse::<i64>(),
            parts[2].parse::<i64>(),
        ) else {
            return;
        };
        let _ = comp.defer_ephemeral(&ctx.http).await;
        if is_qa_restricted(state, gid, uid).await {
            edit_comp_deferred(&ctx.http, comp, qa_opt_out_card()).await;
            return;
        }
        let (accent, title, msg) = match qa::cast_vote(
            &state.pool,
            gid,
            uid,
            VoteTarget::Answer,
            aid,
            value,
            || state.check_qa_vote_flip_allowed(gid, uid, "answer", aid),
        )
        .await
        {
            Ok(outcome) => {
                let _ = sync_answer_forum_message_debounced(
                    &ctx.http,
                    Some(&ctx.cache),
                    &state.pool,
                    gid,
                    aid,
                )
                .await;
                let text = match outcome.current_vote {
                    Some(1) => format!(
                        "👍 Upvoted Answer #{aid}! Score is now **{}**.",
                        outcome.new_score
                    ),
                    Some(-1) => format!(
                        "👎 Downvoted Answer #{aid}. Score is now **{}**.",
                        outcome.new_score
                    ),
                    _ => format!(
                        "Removed your vote on Answer #{aid}. Score is now **{}**.",
                        outcome.new_score
                    ),
                };
                (Color::DARK_GREEN, "Vote Recorded", text)
            }
            Err(err) => {
                log_qa_error("forum_vote_answer", &err);
                (Color::GOLD, "Couldn't Record Vote", err.user_message())
            }
        };
        edit_comp_deferred(&ctx.http, comp, build_info_card(accent, title, msg)).await;
        return;
    }

    if let Some(rest) = cid.strip_prefix(FORUM_ACCEPT_PREFIX) {
        let Some((qid_str, aid_str)) = rest.split_once(':') else {
            return;
        };
        let (Ok(qid), Ok(aid)) = (qid_str.parse::<i64>(), aid_str.parse::<i64>()) else {
            return;
        };
        let _ = comp.defer_ephemeral(&ctx.http).await;
        if is_qa_restricted(state, gid, uid).await {
            edit_comp_deferred(&ctx.http, comp, qa_opt_out_card()).await;
            return;
        }
        let (accent, title, msg) = match qa::accept_answer(&state.pool, gid, qid, aid, uid).await {
            Ok(answer) => {
                let _ = sync_question_and_answers_forum(
                    &ctx.http,
                    Some(&ctx.cache),
                    &state.pool,
                    gid,
                    qid,
                )
                .await;
                if let Ok(Some(q)) = qa::get_question(&state.pool, gid, qid).await {
                    notify_author_answer_accepted(&ctx.http, &q, &answer).await;
                }
                let note = if answer.author_id == uid as i64 {
                    format!(
                        "✅ Marked Answer #{aid} as the accepted solution and updated this Forum post! (Self-accepted answers do not earn XP.)"
                    )
                } else {
                    format!(
                        "✅ Marked Answer #{aid} as the accepted solution and updated this Forum post!"
                    )
                };
                (Color::DARK_GREEN, "Answer Accepted", note)
            }
            Err(err) => {
                log_qa_error("forum_accept_answer", &err);
                (Color::GOLD, "Couldn't Accept Answer", err.user_message())
            }
        };
        edit_comp_deferred(&ctx.http, comp, build_info_card(accent, title, msg)).await;
    }
}

async fn handle_staff_mod_button(
    ctx: &serenity::Context,
    comp: &ComponentInteraction,
    state: &AppState,
    guild_id: GuildId,
) {
    let gid = guild_id.get();
    let actor_id = comp.user.id;
    let cid = comp.data.custom_id.as_str();

    let (is_question, target_id, action, expected_rev) =
        if let Some(rest) = cid.strip_prefix(MOD_Q_PREFIX) {
            let Some((id_str, tail)) = rest.split_once(':') else {
                return;
            };
            let Ok(id) = id_str.parse::<i64>() else {
                return;
            };
            let (act, rev) = match tail.split_once(':') {
                Some((a, r)) if !r.trim().is_empty() => (a, Some(r)),
                _ => (tail, None),
            };
            (true, id, act, rev)
        } else if let Some(rest) = cid.strip_prefix(MOD_A_PREFIX) {
            let Some((id_str, act)) = rest.split_once(':') else {
                return;
            };
            let Ok(id) = id_str.parse::<i64>() else {
                return;
            };
            (false, id, act, None)
        } else {
            return;
        };

    // For reject buttons, we must open a Modal without calling defer() first, so resolve staff
    // membership from the interaction payload / live cache (zero blocking Discord REST calls).
    if action == "reject" {
        let fast_member = comp.member.as_deref().cloned().or_else(|| {
            ctx.cache
                .guild(guild_id)
                .and_then(|g| g.members.get(&actor_id).cloned())
        });
        let gcfg = state.guild_config(gid).await;
        let is_mod = state.config.bot_owner_ids.contains(&actor_id.get())
            || fast_member
                .as_ref()
                .is_some_and(|m| member_is_staff_moderator(&ctx.cache, guild_id, m, state, &gcfg));
        if !is_mod {
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                build_info_card(
                    Color::RED,
                    "Staff Permission Required",
                    "Only server moderators or administrators can moderate Q&A submissions.",
                ),
            )
            .await;
            return;
        }

        if is_question {
            let Ok(Some(existing)) = qa::get_question(&state.pool, gid, target_id).await else {
                reply_comp_ephemeral(
                    &ctx.http,
                    comp,
                    build_info_card(Color::GOLD, "Not Found", "That question no longer exists."),
                )
                .await;
                return;
            };
            if existing.author_id == actor_id.get() as i64 {
                reply_comp_ephemeral(
                    &ctx.http,
                    comp,
                    build_info_card(
                        Color::RED,
                        "Self-Review Blocked",
                        "You cannot moderate your own question. Another staff member must review it.",
                    ),
                )
                .await;
                return;
            }
            if existing.status != "pending" {
                let _ = comp.defer(&ctx.http).await;
                let tags = qa::list_tags_for_question(&state.pool, gid, target_id)
                    .await
                    .unwrap_or_default();
                let author_lbl =
                    super::resolve_staff_author_label(Some(&ctx.cache), gid, existing.author_id);
                let resolved_card = super::cards::build_mod_alert_question_resolved(
                    &existing,
                    &tags,
                    &author_lbl,
                    "Already reviewed",
                );
                edit_comp_deferred(&ctx.http, comp, resolved_card).await;
                return;
            }
            let modal = build_reject_modal(true, target_id, &existing.title);
            let _ = comp
                .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
                .await;
            return;
        } else {
            let Ok(Some(existing)) = qa::get_answer(&state.pool, gid, target_id).await else {
                reply_comp_ephemeral(
                    &ctx.http,
                    comp,
                    build_info_card(Color::GOLD, "Not Found", "That answer no longer exists."),
                )
                .await;
                return;
            };
            if existing.author_id == actor_id.get() as i64 {
                reply_comp_ephemeral(
                    &ctx.http,
                    comp,
                    build_info_card(
                        Color::RED,
                        "Self-Review Blocked",
                        "You cannot moderate your own answer. Another staff member must review it.",
                    ),
                )
                .await;
                return;
            }
            let Ok(Some(parent_q)) = qa::get_question(&state.pool, gid, existing.question_id).await
            else {
                reply_comp_ephemeral(
                    &ctx.http,
                    comp,
                    build_info_card(
                        Color::GOLD,
                        "Not Found",
                        "The parent question for this answer no longer exists.",
                    ),
                )
                .await;
                return;
            };
            if existing.status != "pending" {
                let _ = comp.defer(&ctx.http).await;
                let author_lbl =
                    super::resolve_staff_author_label(Some(&ctx.cache), gid, existing.author_id);
                let resolved = super::cards::build_mod_alert_answer_resolved(
                    &parent_q,
                    &existing,
                    &author_lbl,
                    "Already reviewed",
                );
                edit_comp_deferred(&ctx.http, comp, resolved).await;
                return;
            }
            let modal = build_reject_modal(false, target_id, &existing.body);
            let _ = comp
                .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
                .await;
            return;
        }
    }

    // For approve and non-modal staff actions, defer immediately BEFORE REST/DB work to avoid
    // 3-second Discord interaction timeouts.
    let _ = comp.defer(&ctx.http).await;

    let member = match guild_id.member(&ctx.http, actor_id).await {
        Ok(m) => Some(m),
        Err(_) => comp.member.as_deref().cloned(),
    };
    let gcfg = state.guild_config(gid).await;
    let is_mod = member
        .as_ref()
        .is_some_and(|m| member_is_staff_moderator(&ctx.cache, guild_id, m, state, &gcfg));

    if !is_mod {
        followup_comp_ephemeral(
            &ctx.http,
            comp,
            build_info_card(
                Color::RED,
                "Staff Permission Required",
                "Only server moderators or administrators can moderate Q&A submissions.",
            ),
        )
        .await;
        return;
    }

    let actor_label = member
        .as_ref()
        .map(|m| format!("{} (<@{}>)", m.display_name(), actor_id.get()))
        .unwrap_or_else(|| format!("<@{}>", actor_id.get()));

    if is_question {
        let qid = target_id;
        let Ok(Some(existing)) = qa::get_question(&state.pool, gid, qid).await else {
            followup_comp_ephemeral(
                &ctx.http,
                comp,
                build_info_card(Color::GOLD, "Not Found", "That question no longer exists."),
            )
            .await;
            return;
        };
        if existing.author_id == actor_id.get() as i64 {
            followup_comp_ephemeral(
                &ctx.http,
                comp,
                build_info_card(
                    Color::RED,
                    "Self-Review Blocked",
                    "You cannot moderate your own question. Another staff member must review it.",
                ),
            )
            .await;
            return;
        }
        if existing.status != "pending" {
            let tags = qa::list_tags_for_question(&state.pool, gid, qid)
                .await
                .unwrap_or_default();
            let author_lbl =
                super::resolve_staff_author_label(Some(&ctx.cache), gid, existing.author_id);
            let resolved_card = super::cards::build_mod_alert_question_resolved(
                &existing,
                &tags,
                &author_lbl,
                "Already reviewed",
            );
            edit_comp_deferred(&ctx.http, comp, resolved_card).await;
            return;
        }

        if action == "approve" {
            match qa::moderate_question_checked(
                &state.pool,
                gid,
                qid,
                actor_id.get(),
                "approved",
                None,
                None,
                expected_rev,
            )
            .await
            {
                Ok(updated) => {
                    let _ = db::moderation::record_action(
                        &state.pool,
                        gid,
                        "qa_approve_question",
                        Some(updated.author_id as u64),
                        Some(comp.channel_id.get()),
                        actor_id.get(),
                        &format!("Approved Q&A question #{qid}: {}", updated.title),
                    )
                    .await;
                    let mut audit = audit_entry_for_user(
                        &comp.user,
                        gid,
                        AuditCategory::Community,
                        "community.qa_question_approved",
                        format!("Marked Q&A question #{qid} as approved"),
                    )
                    .target(
                        AuditTargetType::Question,
                        qid.to_string(),
                        format!("Question #{qid}"),
                    )
                    .details(serde_json::json!({
                        "question_id": qid,
                        "status": updated.status,
                        "source": "discord",
                    }));
                    if let Some(author_uid) = from_db_id(updated.author_id) {
                        audit = audit.target_user_ref(author_uid.get());
                    }
                    let _ = db::admin_audit::record(&state.pool, audit).await;
                    let tags = qa::list_tags_for_question(&state.pool, gid, qid)
                        .await
                        .unwrap_or_default();
                    let author_lbl =
                        super::resolve_staff_author_label(Some(&ctx.cache), gid, updated.author_id);
                    let resolved = super::cards::build_mod_alert_question_resolved(
                        &updated,
                        &tags,
                        &author_lbl,
                        &actor_label,
                    );
                    edit_comp_deferred(&ctx.http, comp, resolved).await;
                    let _ = sync_question_forum_post(
                        &ctx.http,
                        Some(&ctx.cache),
                        &state.pool,
                        gid,
                        updated.id,
                    )
                    .await;
                    let refreshed = qa::get_question(&state.pool, gid, updated.id)
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or(updated);
                    notify_author_question_moderated(&ctx.http, &refreshed, "approved", None).await;
                }
                Err(qa::QaError::Conflict(msg)) => {
                    if let Ok(Some(latest)) = qa::get_question(&state.pool, gid, qid).await {
                        let tags = qa::list_tags_for_question(&state.pool, gid, qid)
                            .await
                            .unwrap_or_default();
                        let author_lbl = super::resolve_staff_author_label(
                            Some(&ctx.cache),
                            gid,
                            latest.author_id,
                        );
                        if latest.status == "pending" {
                            let refreshed_card = super::cards::build_mod_alert_question(
                                &latest,
                                &tags,
                                &author_lbl,
                                true,
                            );
                            edit_comp_deferred(&ctx.http, comp, refreshed_card).await;
                            followup_comp_ephemeral(
                                &ctx.http,
                                comp,
                                build_info_card(
                                    Color::GOLD,
                                    "Question Edited Since Review Card",
                                    "The author edited this question after this review card was rendered. The card has been updated with the latest content — please review it and click Approve again if it still meets guidelines.",
                                ),
                            )
                            .await;
                        } else {
                            let resolved = super::cards::build_mod_alert_question_resolved(
                                &latest,
                                &tags,
                                &author_lbl,
                                "Already reviewed",
                            );
                            edit_comp_deferred(&ctx.http, comp, resolved).await;
                        }
                    } else {
                        followup_comp_ephemeral(
                            &ctx.http,
                            comp,
                            build_info_card(Color::GOLD, "Review Conflict", msg),
                        )
                        .await;
                    }
                }
                Err(err) => {
                    log_qa_error("mod_approve_question", &err);
                    followup_comp_ephemeral(
                        &ctx.http,
                        comp,
                        build_info_card(Color::RED, "Moderation Error", err.user_message()),
                    )
                    .await;
                }
            }
        }
        return;
    }

    let aid = target_id;
    let Ok(Some(existing)) = qa::get_answer(&state.pool, gid, aid).await else {
        followup_comp_ephemeral(
            &ctx.http,
            comp,
            build_info_card(Color::GOLD, "Not Found", "That answer no longer exists."),
        )
        .await;
        return;
    };
    if existing.author_id == actor_id.get() as i64 {
        followup_comp_ephemeral(
            &ctx.http,
            comp,
            build_info_card(
                Color::RED,
                "Self-Review Blocked",
                "You cannot moderate your own answer. Another staff member must review it.",
            ),
        )
        .await;
        return;
    }
    let Ok(Some(parent_q)) = qa::get_question(&state.pool, gid, existing.question_id).await else {
        followup_comp_ephemeral(
            &ctx.http,
            comp,
            build_info_card(
                Color::GOLD,
                "Not Found",
                "The parent question for this answer no longer exists.",
            ),
        )
        .await;
        return;
    };
    if existing.status != "pending" {
        let author_lbl =
            super::resolve_staff_author_label(Some(&ctx.cache), gid, existing.author_id);
        let resolved = super::cards::build_mod_alert_answer_resolved(
            &parent_q,
            &existing,
            &author_lbl,
            "Already reviewed",
        );
        edit_comp_deferred(&ctx.http, comp, resolved).await;
        return;
    }

    if action == "approve" {
        match qa::moderate_answer(&state.pool, gid, aid, actor_id.get(), "approved", None).await {
            Ok(updated) => {
                let _ = db::moderation::record_action(
                    &state.pool,
                    gid,
                    "qa_approve_answer",
                    Some(updated.author_id as u64),
                    Some(comp.channel_id.get()),
                    actor_id.get(),
                    &format!(
                        "Approved Q&A answer #{aid} on question #{}",
                        updated.question_id
                    ),
                )
                .await;
                let mut audit = audit_entry_for_user(
                    &comp.user,
                    gid,
                    AuditCategory::Community,
                    "community.qa_answer_approved",
                    format!(
                        "Marked Q&A answer #{aid} on question #{} as approved",
                        updated.question_id
                    ),
                )
                .target(
                    AuditTargetType::Answer,
                    aid.to_string(),
                    format!("Answer #{aid}"),
                )
                .details(serde_json::json!({
                    "answer_id": aid,
                    "question_id": updated.question_id,
                    "status": updated.status,
                    "source": "discord",
                }));
                if let Some(author_uid) = from_db_id(updated.author_id) {
                    audit = audit.target_user_ref(author_uid.get());
                }
                let _ = db::admin_audit::record(&state.pool, audit).await;
                let author_lbl =
                    super::resolve_staff_author_label(Some(&ctx.cache), gid, updated.author_id);
                let resolved = super::cards::build_mod_alert_answer_resolved(
                    &parent_q,
                    &updated,
                    &author_lbl,
                    &actor_label,
                );
                edit_comp_deferred(&ctx.http, comp, resolved).await;
                let _ = sync_answer_forum_message(
                    &ctx.http,
                    Some(&ctx.cache),
                    &state.pool,
                    gid,
                    updated.id,
                )
                .await;
                let _ = sync_question_forum_post(
                    &ctx.http,
                    Some(&ctx.cache),
                    &state.pool,
                    gid,
                    parent_q.id,
                )
                .await;
                let refreshed_q = qa::get_question(&state.pool, gid, parent_q.id)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or(parent_q);
                notify_author_answer_moderated(&ctx.http, &refreshed_q, &updated, "approved", None)
                    .await;
            }
            Err(err) => {
                log_qa_error("mod_approve_answer", &err);
                followup_comp_ephemeral(
                    &ctx.http,
                    comp,
                    build_info_card(Color::RED, "Moderation Error", err.user_message()),
                )
                .await;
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
    let values = ModalValues::extract(&modal.data.components);

    let _ = modal.defer_ephemeral(&ctx.http).await;

    if !state.is_guild_allowed(gid) {
        edit_modal_deferred(
            &ctx.http,
            modal,
            build_info_card(
                Color::DARK_GREY,
                "Q&A Unavailable",
                "Community Q&A isn't enabled in this server.",
            ),
        )
        .await;
        return;
    }

    let is_staff_reject_modal =
        cid.starts_with(MODAL_REJECT_Q_PREFIX) || cid.starts_with(MODAL_REJECT_A_PREFIX);
    if !is_staff_reject_modal {
        let Ok(cfg) = qa::get_settings(&state.pool, gid).await else {
            edit_modal_deferred(
                &ctx.http,
                modal,
                build_info_card(Color::RED, "Temporary Error", "Couldn't load Q&A settings."),
            )
            .await;
            return;
        };
        if !cfg.enabled {
            edit_modal_deferred(
                &ctx.http,
                modal,
                build_info_card(
                    Color::DARK_GREY,
                    "Q&A Unavailable",
                    "The Q&A system is currently paused by server staff.",
                ),
            )
            .await;
            return;
        }
    }

    // 1. Ask Question submit (one-form or step-2).
    if cid == MODAL_ASK || cid.starts_with(MODAL_ASK_CAT_PREFIX) {
        if is_qa_restricted(state, gid, uid).await {
            edit_modal_deferred(&ctx.http, modal, qa_opt_out_card()).await;
            return;
        }
        let cat_id_opt = if let Some(raw_cat) = cid.strip_prefix(MODAL_ASK_CAT_PREFIX) {
            raw_cat.parse::<i64>().ok()
        } else {
            values
                .select_values(FIELD_CATEGORY)
                .first()
                .and_then(|s| s.parse::<i64>().ok())
        };
        let Some(cat_id) = cat_id_opt else {
            edit_modal_deferred(
                &ctx.http,
                modal,
                build_info_card(Color::GOLD, "Missing Category", "Please select a category."),
            )
            .await;
            return;
        };
        let title = values.text(FIELD_TITLE).unwrap_or("");
        let body = values.text(FIELD_BODY).unwrap_or("");
        let tag_ids: Vec<i64> = values
            .select_values(FIELD_TAGS)
            .iter()
            .filter_map(|s| s.parse::<i64>().ok())
            .collect();
        let show_name = values.checkbox(FIELD_SHOW_NAME).unwrap_or(false);

        match qa::ask_question(
            &state.pool,
            gid,
            uid,
            cat_id,
            title,
            body,
            &tag_ids,
            show_name,
        )
        .await
        {
            Ok(question) => {
                let tags = qa::list_tags_for_question(&state.pool, gid, question.id)
                    .await
                    .unwrap_or_default();
                post_question_mod_alert(
                    &ctx.http,
                    Some(&ctx.cache),
                    state,
                    gid,
                    &question,
                    &tags,
                    false,
                )
                .await;
                let card = build_question_submitted_card(&question, &tags, false);
                edit_modal_deferred(&ctx.http, modal, card).await;
            }
            Err(err) => {
                log_qa_error("modal_ask", &err);
                let card = build_info_card(
                    Color::GOLD,
                    "Couldn't Submit Question",
                    format!(
                        "{}\n\n-# Your text wasn't saved — please fix the issue and try again.",
                        err.user_message()
                    ),
                );
                edit_modal_deferred(&ctx.http, modal, card).await;
            }
        }
        return;
    }

    // 2. Answer submit.
    if let Some(qid_str) = cid.strip_prefix(MODAL_ANSWER_PREFIX) {
        if is_qa_restricted(state, gid, uid).await {
            edit_modal_deferred(&ctx.http, modal, qa_opt_out_card()).await;
            return;
        }
        let Ok(qid) = qid_str.parse::<i64>() else {
            edit_modal_deferred(
                &ctx.http,
                modal,
                build_info_card(
                    Color::GOLD,
                    "Invalid Question",
                    "That question ID is invalid.",
                ),
            )
            .await;
            return;
        };
        let body = values.text(FIELD_BODY).unwrap_or("");
        let show_name = values.checkbox(FIELD_SHOW_NAME).unwrap_or(false);

        match qa::submit_answer(&state.pool, gid, qid, uid, body, show_name).await {
            Ok(answer) => {
                if let Ok(Some(question)) = qa::get_question(&state.pool, gid, qid).await {
                    post_answer_mod_alert(
                        &ctx.http,
                        Some(&ctx.cache),
                        state,
                        gid,
                        &question,
                        &answer,
                    )
                    .await;
                    let card = build_answer_submitted_card(&question, &answer);
                    edit_modal_deferred(&ctx.http, modal, card).await;
                } else {
                    edit_modal_deferred(
                        &ctx.http,
                        modal,
                        build_info_card(
                            Color::DARK_GREEN,
                            "Answer Submitted",
                            format!(
                                "Your answer **#{}** was submitted and is pending moderation.",
                                answer.id
                            ),
                        ),
                    )
                    .await;
                }
            }
            Err(err) => {
                log_qa_error("modal_answer", &err);
                edit_modal_deferred(
                    &ctx.http,
                    modal,
                    build_info_card(Color::GOLD, "Couldn't Submit Answer", err.user_message()),
                )
                .await;
            }
        }
        return;
    }

    // 3. Edit question submit.
    if let Some(qid_str) = cid.strip_prefix(MODAL_EDIT_PREFIX) {
        if is_qa_restricted(state, gid, uid).await {
            edit_modal_deferred(&ctx.http, modal, qa_opt_out_card()).await;
            return;
        }
        let Ok(qid) = qid_str.parse::<i64>() else {
            edit_modal_deferred(
                &ctx.http,
                modal,
                build_info_card(
                    Color::GOLD,
                    "Invalid Question",
                    "That question ID is invalid.",
                ),
            )
            .await;
            return;
        };
        let title = values.text(FIELD_TITLE).unwrap_or("");
        let body = values.text(FIELD_BODY).unwrap_or("");
        let has_tag_field = modal.data.components.iter().any(|c| {
            matches!(
                c,
                serenity::ModalComponent::Label(l)
                    if matches!(&l.component, serenity::LabelComponent::SelectMenu(sm) if sm.custom_id.as_str() == FIELD_TAGS)
            )
        });
        let parsed_tags: Vec<i64> = values
            .select_values(FIELD_TAGS)
            .iter()
            .filter_map(|s| s.parse::<i64>().ok())
            .collect();
        let merged_tags: Option<Vec<i64>> = if has_tag_field {
            let all_tags = qa::list_tags(&state.pool, gid).await.unwrap_or_default();
            let existing_tags = qa::list_tags_for_question(&state.pool, gid, qid)
                .await
                .unwrap_or_default();
            Some(super::modals::merge_modal_edited_tag_ids(
                &all_tags,
                &existing_tags,
                &parsed_tags,
            ))
        } else {
            None
        };
        let tag_opt = merged_tags.as_deref();

        match qa::edit_question(&state.pool, gid, qid, uid, title, body, tag_opt).await {
            Ok((updated, returned_to_pending)) => {
                let tags = qa::list_tags_for_question(&state.pool, gid, updated.id)
                    .await
                    .unwrap_or_default();
                if updated.forum_thread_id.is_some() {
                    let _ = sync_question_forum_post(
                        &ctx.http,
                        Some(&ctx.cache),
                        &state.pool,
                        gid,
                        updated.id,
                    )
                    .await;
                }
                if returned_to_pending {
                    post_question_mod_alert(
                        &ctx.http,
                        Some(&ctx.cache),
                        state,
                        gid,
                        &updated,
                        &tags,
                        true,
                    )
                    .await;
                } else {
                    refresh_pending_question_mod_alert(
                        &ctx.http,
                        Some(&ctx.cache),
                        state,
                        gid,
                        &updated,
                        &tags,
                    )
                    .await;
                }
                let card = build_question_submitted_card(&updated, &tags, true);
                edit_modal_deferred(&ctx.http, modal, card).await;
            }
            Err(err) => {
                log_qa_error("modal_edit", &err);
                edit_modal_deferred(
                    &ctx.http,
                    modal,
                    build_info_card(Color::GOLD, "Couldn't Update Question", err.user_message()),
                )
                .await;
            }
        }
        return;
    }

    // 4. Staff reject question / answer modals.
    if cid.starts_with(MODAL_REJECT_Q_PREFIX) || cid.starts_with(MODAL_REJECT_A_PREFIX) {
        let member = match guild_id.member(&ctx.http, modal.user.id).await {
            Ok(m) => Some(m),
            Err(_) => modal.member.as_deref().cloned(),
        };
        let gcfg = state.guild_config(gid).await;
        let is_mod = member
            .as_ref()
            .is_some_and(|m| member_is_staff_moderator(&ctx.cache, guild_id, m, state, &gcfg));
        if !is_mod {
            edit_modal_deferred(
                &ctx.http,
                modal,
                build_info_card(
                    Color::RED,
                    "Staff Permission Required",
                    "Only moderators or administrators can reject Q&A submissions.",
                ),
            )
            .await;
            return;
        }
        let reason = values.text(FIELD_REJECT_REASON);
        let actor_label = member
            .as_ref()
            .map(|m| format!("{} (<@{}>)", m.display_name(), uid))
            .unwrap_or_else(|| format!("<@{uid}>"));

        if let Some(qid_str) = cid.strip_prefix(MODAL_REJECT_Q_PREFIX) {
            let Ok(qid) = qid_str.parse::<i64>() else {
                edit_modal_deferred(
                    &ctx.http,
                    modal,
                    build_info_card(
                        Color::GOLD,
                        "Invalid Question",
                        "That question ID is invalid.",
                    ),
                )
                .await;
                return;
            };
            match qa::moderate_question(&state.pool, gid, qid, uid, "rejected", reason).await {
                Ok(updated) => {
                    let _ = db::moderation::record_action(
                        &state.pool,
                        gid,
                        "qa_reject_question",
                        Some(updated.author_id as u64),
                        Some(modal.channel_id.get()),
                        uid,
                        &format!(
                            "Rejected Q&A question #{qid}{}",
                            reason.map(|r| format!(": {r}")).unwrap_or_default()
                        ),
                    )
                    .await;
                    let mut audit = audit_entry_for_user(
                        &modal.user,
                        gid,
                        AuditCategory::Community,
                        "community.qa_question_rejected",
                        format!("Marked Q&A question #{qid} as rejected"),
                    )
                    .target(
                        AuditTargetType::Question,
                        qid.to_string(),
                        format!("Question #{qid}"),
                    )
                    .details(serde_json::json!({
                        "question_id": qid,
                        "status": updated.status,
                        "reason": reason.map(str::trim).filter(|s| !s.is_empty()),
                        "source": "discord",
                    }));
                    if let Some(author_uid) = from_db_id(updated.author_id) {
                        audit = audit.target_user_ref(author_uid.get());
                    }
                    let _ = db::admin_audit::record(&state.pool, audit).await;
                    let tags = qa::list_tags_for_question(&state.pool, gid, qid)
                        .await
                        .unwrap_or_default();
                    if updated.forum_thread_id.is_some() {
                        let _ = sync_question_forum_post(
                            &ctx.http,
                            Some(&ctx.cache),
                            &state.pool,
                            gid,
                            updated.id,
                        )
                        .await;
                    }
                    sync_question_mod_alert(
                        &ctx.http,
                        Some(&ctx.cache),
                        gid,
                        &updated,
                        &tags,
                        &actor_label,
                    )
                    .await;
                    notify_author_question_moderated(&ctx.http, &updated, "rejected", reason).await;
                    edit_modal_deferred(
                        &ctx.http,
                        modal,
                        build_info_card(
                            Color::DARK_GREEN,
                            "Question Rejected",
                            format!(
                                "Question **#{qid}** has been rejected and the author has been notified via DM (if their DMs are open)."
                            ),
                        ),
                    )
                    .await;
                }
                Err(err) => {
                    log_qa_error("modal_reject_question", &err);
                    edit_modal_deferred(
                        &ctx.http,
                        modal,
                        build_info_card(Color::RED, "Rejection Failed", err.user_message()),
                    )
                    .await;
                }
            }
        } else if let Some(aid_str) = cid.strip_prefix(MODAL_REJECT_A_PREFIX) {
            let Ok(aid) = aid_str.parse::<i64>() else {
                edit_modal_deferred(
                    &ctx.http,
                    modal,
                    build_info_card(Color::GOLD, "Invalid Answer", "That answer ID is invalid."),
                )
                .await;
                return;
            };
            match qa::moderate_answer(&state.pool, gid, aid, uid, "rejected", reason).await {
                Ok(updated) => {
                    let _ = db::moderation::record_action(
                        &state.pool,
                        gid,
                        "qa_reject_answer",
                        Some(updated.author_id as u64),
                        Some(modal.channel_id.get()),
                        uid,
                        &format!(
                            "Rejected Q&A answer #{aid} on question #{}{}",
                            updated.question_id,
                            reason.map(|r| format!(": {r}")).unwrap_or_default()
                        ),
                    )
                    .await;
                    let mut audit = audit_entry_for_user(
                        &modal.user,
                        gid,
                        AuditCategory::Community,
                        "community.qa_answer_rejected",
                        format!(
                            "Marked Q&A answer #{aid} on question #{} as rejected",
                            updated.question_id
                        ),
                    )
                    .target(
                        AuditTargetType::Answer,
                        aid.to_string(),
                        format!("Answer #{aid}"),
                    )
                    .details(serde_json::json!({
                        "answer_id": aid,
                        "question_id": updated.question_id,
                        "status": updated.status,
                        "reason": reason.map(str::trim).filter(|s| !s.is_empty()),
                        "source": "discord",
                    }));
                    if let Some(author_uid) = from_db_id(updated.author_id) {
                        audit = audit.target_user_ref(author_uid.get());
                    }
                    let _ = db::admin_audit::record(&state.pool, audit).await;
                    if let Ok(Some(parent_q)) =
                        qa::get_question(&state.pool, gid, updated.question_id).await
                    {
                        sync_answer_mod_alert(
                            &ctx.http,
                            Some(&ctx.cache),
                            gid,
                            &parent_q,
                            &updated,
                            &actor_label,
                        )
                        .await;
                        notify_author_answer_moderated(
                            &ctx.http, &parent_q, &updated, "rejected", reason,
                        )
                        .await;
                    }
                    edit_modal_deferred(
                        &ctx.http,
                        modal,
                        build_info_card(
                            Color::DARK_GREEN,
                            "Answer Rejected",
                            format!(
                                "Answer **#{aid}** has been rejected and the author has been notified via DM (if their DMs are open)."
                            ),
                        ),
                    )
                    .await;
                }
                Err(err) => {
                    log_qa_error("modal_reject_answer", &err);
                    edit_modal_deferred(
                        &ctx.http,
                        modal,
                        build_info_card(Color::RED, "Rejection Failed", err.user_message()),
                    )
                    .await;
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToggleAnswerAttributionOutcome {
    Updated,
    ForumMessageImmutable,
}

/// Return the subset of answer IDs in `answers` whose `source` is `"forum"` (direct Discord Forum
/// messages that remain attributed to the author's Discord account in Discord).
pub async fn load_forum_answer_ids(
    pool: &sqlx::PgPool,
    guild_id: u64,
    answers: &[qa::QaPendingAnswerRow],
) -> std::collections::HashSet<i64> {
    if answers.is_empty() {
        return std::collections::HashSet::new();
    }
    let ids: Vec<i64> = answers.iter().map(|a| a.id).collect();
    sqlx::query_scalar::<_, i64>(
        "SELECT id FROM qa_answers WHERE guild_id = $1 AND id = ANY($2) AND source = 'forum'",
    )
    .bind(guild_id as i64)
    .bind(&ids)
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .collect()
}

/// Toggle public attribution for an author's own answer, rejecting direct Discord Forum messages
/// (`source == "forum"`) so the UI never promises false anonymity for messages posted directly by
/// the user's Discord account in a Forum thread.
pub async fn toggle_mine_answer_attribution(
    pool: &sqlx::PgPool,
    guild_id: u64,
    answer_id: i64,
    actor_id: u64,
    show_author_name: bool,
) -> qa::QaResult<ToggleAnswerAttributionOutcome> {
    let existing = qa::get_answer(pool, guild_id, answer_id)
        .await?
        .ok_or_else(|| qa::QaError::NotFound("Answer not found.".to_string()))?;
    if existing.author_id != actor_id as i64 {
        return Err(qa::QaError::Forbidden(
            "Only the answer author can change name visibility.".to_string(),
        ));
    }
    if existing.source == "forum" {
        return Ok(ToggleAnswerAttributionOutcome::ForumMessageImmutable);
    }
    qa::set_answer_attribution(pool, guild_id, answer_id, actor_id, show_author_name).await?;
    Ok(ToggleAnswerAttributionOutcome::Updated)
}

use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, ComponentInteraction, CreateAllowedMentions, CreateComponent,
    CreateInteractionResponse, CreateInteractionResponseMessage, EditInteractionResponse, GuildId,
    Interaction, MessageFlags, ModalInteraction,
};
use tracing::warn;

use crate::bot::audit_entry_for_user;
use crate::bot::moderation::member_is_staff_moderator;
use crate::bot::ui::{ModalValues, container, text, v2_channel_message};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::ask_mod::{self, AskModFilter};
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::cards::{
    HUB_BTN_MINE, HUB_BTN_OPEN, LIST_PAGE_SIZE, MINE_PAGE_PREFIX, THREAD_BTN_CLAIM_PREFIX,
    THREAD_BTN_CLOSE_CANCEL, THREAD_BTN_CLOSE_CONFIRM_PREFIX, THREAD_BTN_CLOSE_PREFIX,
    THREAD_BTN_REOPEN_PREFIX, THREAD_BTN_TAKEOVER_PREFIX, THREAD_BTN_UNCLAIM_PREFIX,
    build_author_close_confirm_card, build_info_card, build_mine_card,
    build_opened_confirmation_card,
};
use super::modals::{
    FIELD_CLOSE_OUTCOME, FIELD_CLOSE_SUMMARY, FIELD_MESSAGE, FIELD_SUBJECT, FIELD_TOPIC,
    MODAL_CLOSE_PREFIX, MODAL_OPEN, build_ask_mod_modal, build_close_modal,
};
use super::{
    ASK_MOD_CUSTOM_ID_PREFIX, apply_close_to_discord, apply_reopen_to_discord,
    open_ask_mod_inquiry, sync_inquiry_cards, thread_url,
};

/// Global persistent dispatcher for all `modq:*` component and modal interactions.
pub async fn handle_ask_mod_interaction(
    ctx: &serenity::Context,
    interaction: &Interaction,
    state: &AppState,
) -> bool {
    match interaction {
        Interaction::Component(comp)
            if comp.data.custom_id.starts_with(ASK_MOD_CUSTOM_ID_PREFIX) =>
        {
            handle_component(ctx, comp, state).await;
            true
        }
        Interaction::Modal(modal) if modal.data.custom_id.starts_with(ASK_MOD_CUSTOM_ID_PREFIX) => {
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
        warn!(custom_id = %comp.data.custom_id, error = %err, "Failed to edit Ask a Mod component response");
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
        warn!(custom_id = %modal.data.custom_id, error = %err, "Failed to edit Ask a Mod modal response");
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

fn actor_display_name(member: Option<&serenity::Member>, user: &serenity::User) -> String {
    member
        .map(|m| m.display_name().to_string())
        .or_else(|| user.global_name.as_deref().map(str::to_string))
        .unwrap_or_else(|| user.name.to_string())
}

async fn handle_component(ctx: &serenity::Context, comp: &ComponentInteraction, state: &AppState) {
    let Some(guild_id) = comp.guild_id else {
        return;
    };
    let gid = guild_id.get();
    if !state.is_guild_allowed(gid) {
        return;
    }
    let uid = comp.user.id.get();
    let cid = comp.data.custom_id.as_str();

    // ── Hub: Ask a Mod button -> pre-flight check then open V2 modal ────────
    if cid == HUB_BTN_OPEN {
        if let Err(err) = ask_mod::check_can_open_inquiry(&state.pool, gid, uid).await {
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                build_info_card(
                    Color::GOLD,
                    "Can't Open Thread Right Now",
                    err.user_message(),
                ),
            )
            .await;
            return;
        }
        let modal = build_ask_mod_modal();
        let _ = comp
            .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
            .await;
        return;
    }

    // ── Hub: My Questions button ────────────────────────────────────────────
    if cid == HUB_BTN_MINE {
        let _ = comp.defer_ephemeral(&ctx.http).await;
        let (items, total) = ask_mod::list_inquiries(
            &state.pool,
            gid,
            &AskModFilter {
                author_id: Some(uid),
                limit: LIST_PAGE_SIZE,
                offset: 0,
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default();
        let card = build_mine_card(&items, gid, 1, total);
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    // ── Mine: Pagination (`modq:mine:page:<prev|next>:<page>` or legacy `modq:mine:page:<page>`) ──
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
        let (items, total) = ask_mod::list_inquiries(
            &state.pool,
            gid,
            &AskModFilter {
                author_id: Some(uid),
                limit: LIST_PAGE_SIZE,
                offset,
                ..Default::default()
            },
        )
        .await
        .unwrap_or_default();
        let card = build_mine_card(&items, gid, page, total);
        edit_comp_deferred(&ctx.http, comp, card).await;
        return;
    }

    // ── Claim / Take Over / Unclaim buttons ─────────────────────────────────
    enum ClaimIntent {
        ClaimOrLegacyToggle,
        TakeOver,
        Unclaim,
    }
    let claim_op = if let Some(raw_id) = cid.strip_prefix(THREAD_BTN_TAKEOVER_PREFIX) {
        Some((ClaimIntent::TakeOver, raw_id))
    } else if let Some(raw_id) = cid.strip_prefix(THREAD_BTN_UNCLAIM_PREFIX) {
        Some((ClaimIntent::Unclaim, raw_id))
    } else {
        cid.strip_prefix(THREAD_BTN_CLAIM_PREFIX)
            .map(|raw_id| (ClaimIntent::ClaimOrLegacyToggle, raw_id))
    };

    if let Some((intent, raw_id)) = claim_op {
        let Ok(inquiry_id) = raw_id.parse::<i64>() else {
            return;
        };
        if !caller_is_staff_mod(ctx, guild_id, comp.member.as_deref(), comp.user.id, state).await {
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                build_info_card(
                    Color::RED,
                    "Moderator Permission Required",
                    "Only server moderators can claim or unclaim Ask a Mod threads.",
                ),
            )
            .await;
            return;
        }
        let _ = comp.defer_ephemeral(&ctx.http).await;
        let Ok(Some(existing)) = ask_mod::get_inquiry(&state.pool, gid, inquiry_id).await else {
            edit_comp_deferred(
                &ctx.http,
                comp,
                build_info_card(Color::GOLD, "Not Found", "Ask a Mod inquiry not found."),
            )
            .await;
            return;
        };

        let next_claim = match intent {
            ClaimIntent::TakeOver => {
                if existing.claimed_by == Some(uid as i64) {
                    edit_comp_deferred(
                        &ctx.http,
                        comp,
                        build_info_card(
                            Color::BLURPLE,
                            "Already Claimed",
                            format!("You already have Ask a Mod **#{inquiry_id}** claimed."),
                        ),
                    )
                    .await;
                    return;
                }
                Some(uid)
            }
            ClaimIntent::Unclaim => {
                if existing.claimed_by.is_none() {
                    edit_comp_deferred(
                        &ctx.http,
                        comp,
                        build_info_card(
                            Color::BLURPLE,
                            "Already Unclaimed",
                            format!("Ask a Mod **#{inquiry_id}** is already unclaimed."),
                        ),
                    )
                    .await;
                    return;
                }
                None
            }
            ClaimIntent::ClaimOrLegacyToggle => {
                if existing.claimed_by == Some(uid as i64) {
                    None
                } else {
                    Some(uid)
                }
            }
        };

        let was_claimed_by_other =
            existing.claimed_by.is_some() && existing.claimed_by != Some(uid as i64);

        match ask_mod::claim_inquiry(&state.pool, gid, inquiry_id, next_claim).await {
            Ok(updated) => {
                let mut audit = audit_entry_for_user(
                    &comp.user,
                    gid,
                    AuditCategory::Moderation,
                    if next_claim.is_some() {
                        "moderation.ask_mod_claimed"
                    } else {
                        "moderation.ask_mod_unclaimed"
                    },
                    if next_claim.is_some() {
                        format!("Claimed Ask a Mod inquiry #{inquiry_id}")
                    } else {
                        format!("Unclaimed Ask a Mod inquiry #{inquiry_id}")
                    },
                )
                .target(
                    AuditTargetType::Inquiry,
                    inquiry_id.to_string(),
                    format!("Inquiry #{inquiry_id}"),
                )
                .details(serde_json::json!({
                    "inquiry_id": inquiry_id,
                    "claimed": next_claim.is_some(),
                    "takeover": was_claimed_by_other && next_claim.is_some(),
                }));
                if let Some(author_uid) = from_db_id(updated.author_id) {
                    audit = audit.target_user_ref(author_uid.get());
                }
                let _ = db::admin_audit::record(&state.pool, audit).await;
                sync_inquiry_cards(&ctx.http, Some(&ctx.cache), state, gid, &updated).await;
                let actor = actor_display_name(comp.member.as_deref(), &comp.user);
                if let Some(tid_nz) = from_db_id(updated.thread_id) {
                    let note = if next_claim.is_some() {
                        if was_claimed_by_other {
                            format!("🙋 **{actor}** took over this Ask a Mod thread.")
                        } else {
                            format!("🙋 **{actor}** claimed this Ask a Mod thread.")
                        }
                    } else {
                        format!("↩️ **{actor}** unclaimed this Ask a Mod thread.")
                    };
                    let _ = ChannelId::new(tid_nz.get())
                        .widen()
                        .send_message(
                            &ctx.http,
                            v2_channel_message(
                                vec![container(Color::from_rgb(99, 102, 241), vec![text(note)])],
                                CreateAllowedMentions::new(),
                            ),
                        )
                        .await;
                }
                let msg = if next_claim.is_some() {
                    if was_claimed_by_other {
                        format!("You took over Ask a Mod **#{inquiry_id}**.")
                    } else {
                        format!("You claimed Ask a Mod **#{inquiry_id}**.")
                    }
                } else {
                    format!("Unclaimed Ask a Mod **#{inquiry_id}**.")
                };
                edit_comp_deferred(
                    &ctx.http,
                    comp,
                    build_info_card(Color::DARK_GREEN, "Claim Updated", msg),
                )
                .await;
            }
            Err(err) => {
                edit_comp_deferred(
                    &ctx.http,
                    comp,
                    build_info_card(Color::GOLD, "Couldn't Update Claim", err.user_message()),
                )
                .await;
            }
        }
        return;
    }

    // ── Author self-close confirmation cancel (`modq:close_cancel`) ─────────
    if cid == THREAD_BTN_CLOSE_CANCEL {
        let _ = comp.defer(&ctx.http).await;
        edit_comp_deferred(
            &ctx.http,
            comp,
            build_info_card(
                Color::DARK_GREY,
                "Cancelled",
                "Your Ask a Mod thread remains open.",
            ),
        )
        .await;
        return;
    }

    // ── Author self-close confirmation (`modq:close_confirm:<id>`) ──────────
    if let Some(raw_id) = cid.strip_prefix(THREAD_BTN_CLOSE_CONFIRM_PREFIX) {
        let Ok(inquiry_id) = raw_id.parse::<i64>() else {
            return;
        };
        let _ = comp.defer(&ctx.http).await;
        let Ok(Some(existing)) = ask_mod::get_inquiry(&state.pool, gid, inquiry_id).await else {
            edit_comp_deferred(
                &ctx.http,
                comp,
                build_info_card(Color::GOLD, "Not Found", "Ask a Mod inquiry not found."),
            )
            .await;
            return;
        };
        let is_staff =
            caller_is_staff_mod(ctx, guild_id, comp.member.as_deref(), comp.user.id, state).await;
        let is_author = existing.author_id == uid as i64;
        if !is_staff && !is_author {
            edit_comp_deferred(
                &ctx.http,
                comp,
                build_info_card(
                    Color::RED,
                    "Permission Required",
                    "Only moderators or the member who opened this thread can close it.",
                ),
            )
            .await;
            return;
        }
        match ask_mod::close_inquiry(
            &state.pool,
            gid,
            inquiry_id,
            uid,
            true,
            Some("Marked resolved by the member."),
        )
        .await
        {
            Ok(closed) => {
                let actor = actor_display_name(comp.member.as_deref(), &comp.user);
                apply_close_to_discord(&ctx.http, Some(&ctx.cache), state, gid, &closed, &actor)
                    .await;
                edit_comp_deferred(
                    &ctx.http,
                    comp,
                    build_info_card(
                        Color::DARK_GREEN,
                        "Thread Marked Resolved",
                        "Your Ask a Mod thread has been marked resolved and archived. Feel free to open a new one anytime!",
                    ),
                )
                .await;
            }
            Err(err) => {
                edit_comp_deferred(
                    &ctx.http,
                    comp,
                    build_info_card(Color::GOLD, "Couldn't Close Thread", err.user_message()),
                )
                .await;
            }
        }
        return;
    }

    // ── Resolve / Close button (`modq:close:<id>`) ──────────────────────────
    if let Some(raw_id) = cid.strip_prefix(THREAD_BTN_CLOSE_PREFIX) {
        let Ok(inquiry_id) = raw_id.parse::<i64>() else {
            return;
        };
        let Ok(Some(existing)) = ask_mod::get_inquiry(&state.pool, gid, inquiry_id).await else {
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                build_info_card(Color::GOLD, "Not Found", "Ask a Mod inquiry not found."),
            )
            .await;
            return;
        };
        let is_staff =
            caller_is_staff_mod(ctx, guild_id, comp.member.as_deref(), comp.user.id, state).await;
        let is_author = existing.author_id == uid as i64;
        if !is_staff && !is_author {
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                build_info_card(
                    Color::RED,
                    "Permission Required",
                    "Only moderators or the member who opened this thread can close it.",
                ),
            )
            .await;
            return;
        }
        if !ask_mod::is_active_status(&existing.status) {
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                build_info_card(
                    Color::GOLD,
                    "Already Closed",
                    "This Ask a Mod thread is already closed.",
                ),
            )
            .await;
            return;
        }

        if is_staff {
            let modal = build_close_modal(inquiry_id, &existing.subject);
            let _ = comp
                .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
                .await;
            return;
        }

        // Thread author: require explicit confirmation before irreversibly locking & archiving.
        reply_comp_ephemeral(
            &ctx.http,
            comp,
            build_author_close_confirm_card(inquiry_id, &existing.subject),
        )
        .await;
        return;
    }

    // ── Reopen button (`modq:reopen:<id>`) ──────────────────────────────────
    if let Some(raw_id) = cid.strip_prefix(THREAD_BTN_REOPEN_PREFIX) {
        let Ok(inquiry_id) = raw_id.parse::<i64>() else {
            return;
        };
        if !caller_is_staff_mod(ctx, guild_id, comp.member.as_deref(), comp.user.id, state).await {
            reply_comp_ephemeral(
                &ctx.http,
                comp,
                build_info_card(
                    Color::RED,
                    "Moderator Permission Required",
                    "Only server moderators can reopen a closed Ask a Mod thread.",
                ),
            )
            .await;
            return;
        }
        let _ = comp.defer_ephemeral(&ctx.http).await;
        match ask_mod::reopen_inquiry(&state.pool, gid, inquiry_id).await {
            Ok(reopened) => {
                let actor = actor_display_name(comp.member.as_deref(), &comp.user);
                apply_reopen_to_discord(&ctx.http, Some(&ctx.cache), state, gid, &reopened, &actor)
                    .await;
                let _ = db::moderation::record_action(
                    &state.pool,
                    gid,
                    "ask_mod_reopened",
                    Some(reopened.author_id as u64),
                    Some(reopened.thread_id as u64),
                    uid,
                    &format!("Reopened Ask a Mod #{}", reopened.id),
                )
                .await;
                let mut audit = audit_entry_for_user(
                    &comp.user,
                    gid,
                    AuditCategory::Moderation,
                    "moderation.ask_mod_reopened",
                    format!("Reopened Ask a Mod inquiry #{}", reopened.id),
                )
                .target(
                    AuditTargetType::Inquiry,
                    reopened.id.to_string(),
                    format!("Inquiry #{}", reopened.id),
                )
                .details(serde_json::json!({ "inquiry_id": reopened.id }));
                if let Some(author_uid) = from_db_id(reopened.author_id) {
                    audit = audit.target_user_ref(author_uid.get());
                }
                let _ = db::admin_audit::record(&state.pool, audit).await;
                edit_comp_deferred(
                    &ctx.http,
                    comp,
                    build_info_card(
                        Color::DARK_GREEN,
                        "Thread Reopened",
                        format!("Reopened Ask a Mod **#{}**.", reopened.id),
                    ),
                )
                .await;
            }
            Err(err) => {
                edit_comp_deferred(
                    &ctx.http,
                    comp,
                    build_info_card(Color::GOLD, "Couldn't Reopen Thread", err.user_message()),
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
    if !state.is_guild_allowed(gid) {
        return;
    }
    let uid = modal.user.id.get();
    let cid = modal.data.custom_id.as_str();

    // ── Open Ask a Mod thread modal (`modq:modal:open`) ─────────────────────
    if cid == MODAL_OPEN {
        let _ = modal.defer_ephemeral(&ctx.http).await;
        let vals = ModalValues::extract(&modal.data.components);
        let topic = vals
            .select_values(FIELD_TOPIC)
            .first()
            .map(String::as_str)
            .unwrap_or("question");
        let subject = vals.text(FIELD_SUBJECT).unwrap_or("");
        let message = vals.text(FIELD_MESSAGE).unwrap_or("");
        let author_name = actor_display_name(modal.member.as_deref(), &modal.user);

        match open_ask_mod_inquiry(
            &ctx.http,
            Some(&ctx.cache),
            state,
            gid,
            uid,
            &author_name,
            topic,
            subject,
            message,
        )
        .await
        {
            Ok(inquiry) => {
                let url = thread_url(gid, inquiry.thread_id as u64);
                edit_modal_deferred(
                    &ctx.http,
                    modal,
                    build_opened_confirmation_card(&inquiry, &url),
                )
                .await;
            }
            Err(err) => {
                edit_modal_deferred(
                    &ctx.http,
                    modal,
                    build_info_card(Color::GOLD, "Couldn't Open Thread", err.user_message()),
                )
                .await;
            }
        }
        return;
    }

    // ── Staff Close modal (`modq:modal:close:<id>`) ─────────────────────────
    if let Some(raw_id) = cid.strip_prefix(MODAL_CLOSE_PREFIX) {
        let Ok(inquiry_id) = raw_id.parse::<i64>() else {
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
                    "Only server moderators can close this thread via staff modal.",
                ),
            )
            .await;
            return;
        }
        let vals = ModalValues::extract(&modal.data.components);
        let resolved = vals.radio(FIELD_CLOSE_OUTCOME) != Some("closed");
        let summary = vals.text(FIELD_CLOSE_SUMMARY);

        match ask_mod::close_inquiry(&state.pool, gid, inquiry_id, uid, resolved, summary).await {
            Ok(closed) => {
                let actor = actor_display_name(modal.member.as_deref(), &modal.user);
                apply_close_to_discord(&ctx.http, Some(&ctx.cache), state, gid, &closed, &actor)
                    .await;
                let _ = db::moderation::record_action(
                    &state.pool,
                    gid,
                    if resolved {
                        "ask_mod_resolved"
                    } else {
                        "ask_mod_closed"
                    },
                    Some(closed.author_id as u64),
                    Some(closed.thread_id as u64),
                    uid,
                    closed
                        .close_summary
                        .as_deref()
                        .unwrap_or("Closed Ask a Mod thread"),
                )
                .await;
                let mut audit = audit_entry_for_user(
                    &modal.user,
                    gid,
                    AuditCategory::Moderation,
                    "moderation.ask_mod_closed",
                    format!(
                        "{} Ask a Mod inquiry #{}",
                        if resolved { "Resolved" } else { "Closed" },
                        closed.id
                    ),
                )
                .target(
                    AuditTargetType::Inquiry,
                    closed.id.to_string(),
                    format!("Inquiry #{}", closed.id),
                )
                .details(serde_json::json!({
                    "inquiry_id": closed.id,
                    "resolved": resolved,
                }));
                if let Some(author_uid) = from_db_id(closed.author_id) {
                    audit = audit.target_user_ref(author_uid.get());
                }
                let _ = db::admin_audit::record(&state.pool, audit).await;
                edit_modal_deferred(
                    &ctx.http,
                    modal,
                    build_info_card(
                        Color::DARK_GREEN,
                        "Ask a Mod Thread Closed",
                        format!(
                            "Marked Ask a Mod **#{}** as **{}** and archived the private thread.",
                            closed.id,
                            ask_mod::status_label(&closed.status)
                        ),
                    ),
                )
                .await;
            }
            Err(err) => {
                edit_modal_deferred(
                    &ctx.http,
                    modal,
                    build_info_card(Color::GOLD, "Couldn't Close Thread", err.user_message()),
                )
                .await;
            }
        }
    }
}

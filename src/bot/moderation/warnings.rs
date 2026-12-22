use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, CreateButton, CreateComponent, CreateSelectMenu, CreateSelectMenuKind,
    CreateSelectMenuOption, GuildId, Member, User,
};

use crate::bot::action::ActionCtx;
use crate::bot::ui::{
    button_row, container, defer_modal_ephemeral, divider, open_command_modal, pagination_row,
    reply_modal_ephemeral, safe_v2_text, section_thumb, select_row, text, unicode_emoji,
};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::warnings::{FlagType, WarningFilter, WarningRow};
use crate::serde_snowflake::{
    format_discord_timestamp, from_db_id, normalize_reason, truncate_chars,
};

use super::auth::{
    check_hierarchy, is_staff_moderator, member_is_staff_moderator, resolve_live_member,
};
use super::dossier_warn::{build_warn_modal_with_defaults, execute_warn_modal};
use super::flag_manage::autocomplete_all_flags;
use super::mod_log::{ModLogCard, resolve_item_button, send_mod_log_v2, send_warning_dm_v2};

const WARN_MODAL_WAIT_SECS: u64 = 120;

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum WarningSeverity {
    #[name = "Yellow (Gentle Warning)"]
    Yellow,
    #[name = "Red (Serious Warning)"]
    Red,
}

impl From<WarningSeverity> for FlagType {
    fn from(val: WarningSeverity) -> Self {
        match val {
            WarningSeverity::Yellow => FlagType::Yellow,
            WarningSeverity::Red => FlagType::Red,
        }
    }
}

/// Give a member a yellow or red warning, log it, and optionally DM them.
#[poise::command(slash_command, guild_only)]
pub async fn warn(
    ctx: BotContext<'_>,
    #[description = "Member to warn"] member: Member,
    #[description = "How serious (leave blank to open the full warning form)"] severity: Option<
        WarningSeverity,
    >,
    #[description = "Why you're warning them (leave blank to open the form)"]
    #[max_length = 450]
    reason: Option<String>,
    #[description = "Send them a DM notice (default: true)"] notify: Option<bool>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can give warnings.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if member.user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("You can't warn a bot.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if let Err(msg) = check_hierarchy(ctx, guild_id, &member).await {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    let cleaned_reason = reason.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if let (Some(sev), Some(raw_reason)) = (severity, cleaned_reason) {
        ctx.defer_ephemeral().await?;

        let safe_reason = normalize_reason(raw_reason, 450);
        let flag_type: FlagType = sev.into();
        let warn_id = db::warnings::add_user_warning(
            &ctx.data().pool,
            guild_id.get(),
            member.user.id.get(),
            Some(ctx.channel_id().get()),
            ctx.author().id.get(),
            &safe_reason,
            flag_type,
        )
        .await?;

        let (total_warns, active_warns) = db::warnings::count_user_warnings(
            &ctx.data().pool,
            guild_id.get(),
            member.user.id.get(),
        )
        .await
        .unwrap_or((1, 1));

        let case_id = db::moderation::record_action(
            &ctx.data().pool,
            guild_id.get(),
            &format!("warn_{}", flag_type.as_str()),
            Some(member.user.id.get()),
            Some(ctx.channel_id().get()),
            ctx.author().id.get(),
            &safe_reason,
        )
        .await?;
        let _ = db::admin_audit::record(
            &ctx.data().pool,
            audit_entry(
                ctx,
                guild_id.get(),
                AuditCategory::Moderation,
                "moderation.warning_created",
                format!(
                    "Issued {} warning #{warn_id} to {}",
                    flag_type.as_str(),
                    member.display_name()
                ),
            )
            .target_member(member.user.id.get(), member.display_name())
            .details(serde_json::json!({
                "warning_id": warn_id,
                "case_id": case_id,
                "severity": flag_type.as_str(),
                "reason": safe_reason,
            })),
        )
        .await;

        let guild_name = ctx
            .cache()
            .guild(guild_id)
            .map(|g| g.name.to_string())
            .unwrap_or_else(|| "the server".to_string());
        let dm_color = match flag_type {
            FlagType::Yellow => Color::from_rgb(250, 204, 21),
            FlagType::Red => Color::RED,
        };
        let dm_status = if !notify.unwrap_or(true) {
            "Skipped"
        } else if send_warning_dm_v2(
            ctx.http(),
            member.user.id,
            &guild_name,
            flag_type,
            &safe_reason,
            Some(case_id),
        )
        .await
        {
            "DM sent"
        } else {
            "Couldn't DM (DMs off)"
        };

        let log_card = ModLogCard::new(format!("⚠️ Member Warned (#{warn_id})"), dm_color)
            .field("Case ID", format!("#{case_id}"))
            .field("Member", format!("<@{}>", member.user.id.get()))
            .field("Severity", flag_type.as_str().to_uppercase())
            .field("Moderator", format!("<@{}>", ctx.author().id.get()))
            .field(
                "Warning History",
                format!("{active_warns} active · {total_warns} total"),
            )
            .field("DM Notice", dm_status)
            .block("Reason", &safe_reason)
            .button(resolve_item_button(warn_id, true));
        if let Some((ch_id, msg_id)) =
            send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await
        {
            let _ = db::warnings::set_warning_log_message(
                &ctx.data().pool,
                guild_id.get(),
                warn_id,
                ch_id.get(),
                msg_id.get(),
            )
            .await;
        }

        let reply = if active_warns >= 3 {
            format!(
                "Logged **{}** warning **#{warn_id}** for **{}** · {dm_status}. ⚠️ Heads up: they now have **{active_warns} active** ({total_warns} total) warnings.",
                flag_type.as_str(),
                member.display_name()
            )
        } else {
            format!(
                "Logged **{}** warning **#{warn_id}** for **{}** · {dm_status} · {active_warns} active / {total_warns} total.",
                flag_type.as_str(),
                member.display_name()
            )
        };
        ctx.say(reply).await?;
        return Ok(());
    }

    // Open Modals V2 dialog directly when severity or reason is omitted, preserving any pre-filled options.
    let modal_id = format!("warn_cmd_modal_{}", ctx.id());
    let default_sev = severity.map(FlagType::from).unwrap_or(FlagType::Yellow);
    let default_notify = notify.unwrap_or(true);
    let modal = build_warn_modal_with_defaults(
        &modal_id,
        &member.user,
        default_sev,
        cleaned_reason,
        default_notify,
    );
    let Some(modal_sub) = open_command_modal(ctx, &modal_id, modal, WARN_MODAL_WAIT_SECS).await?
    else {
        return Ok(());
    };

    if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
        return Ok(());
    }

    let state = ctx.data();
    let gcfg = state.guild_config(guild_id.get()).await;
    let live_actor =
        resolve_live_member(ctx, guild_id, ctx.author().id, modal_sub.member.as_deref()).await;
    let Some(actor) = live_actor
        .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state, &gcfg))
        .filter(|_| modal_sub.guild_id == Some(guild_id))
    else {
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            "Your moderator permissions changed, so nothing was applied.",
        )
        .await;
        return Ok(());
    };

    let reply = match execute_warn_modal(
        ActionCtx::from_command(ctx, &state),
        guild_id,
        &member.user,
        &actor,
        &modal_sub,
    )
    .await
    {
        Ok(msg) | Err(msg) => msg,
    };
    reply_modal_ephemeral(ctx.http(), &modal_sub, reply).await;
    Ok(())
}

/// Delete a mistaken warning or flag by its ID.
#[poise::command(slash_command, guild_only)]
pub async fn delwarn(
    ctx: BotContext<'_>,
    #[description = "ID of the warning or flag to delete"]
    #[min = 1]
    #[autocomplete = "autocomplete_all_flags"]
    id: i64,
    #[description = "Why you're deleting it (optional)"]
    #[max_length = 300]
    reason: Option<String>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can delete warnings or flags.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let Some(existing) =
        db::warnings::get_warning_by_id(&ctx.data().pool, guild_id.get(), id).await?
    else {
        ctx.say(format!("Couldn't find a warning or flag with ID `#{id}`."))
            .await?;
        return Ok(());
    };
    let Some(actor) = resolve_live_member(ctx, guild_id, ctx.author().id, None).await else {
        ctx.say("Couldn't verify your server roles right now.")
            .await?;
        return Ok(());
    };
    if let Err(msg) = super::flag_resolve_modal::verify_actor_warning_action(
        ctx.http(),
        ctx.cache(),
        &ctx.data(),
        guild_id,
        &actor,
        &existing,
        super::flag_resolve_modal::WarningAction::Delete,
    )
    .await
    {
        ctx.say(msg).await?;
        return Ok(());
    }

    let Some(deleted) =
        db::warnings::soft_delete_warning(&ctx.data().pool, guild_id.get(), id).await?
    else {
        ctx.say(format!("Couldn't find a warning or flag with ID `#{id}`."))
            .await?;
        return Ok(());
    };

    let (kind, kind_lower) = if deleted.user_id.is_some() {
        ("Warning", "warning")
    } else {
        ("Flag", "flag")
    };
    let target_uid = deleted.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = deleted.channel_id.and_then(from_db_id).map(|n| n.get());
    let why = reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("Deleted {kind_lower} #{id}: {}", truncate_chars(s, 300)))
        .unwrap_or_else(|| {
            format!(
                "Deleted {kind_lower} #{id} ({})",
                truncate_chars(&deleted.reason, 200)
            )
        });

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "warn_deleted",
        target_uid,
        target_cid,
        ctx.author().id.get(),
        &why,
    )
    .await?;
    let mut audit = audit_entry(
        ctx,
        guild_id.get(),
        AuditCategory::Moderation,
        if deleted.user_id.is_some() {
            "moderation.warning_deleted"
        } else {
            "moderation.flag_deleted"
        },
        format!("Deleted {kind_lower} #{id} via /delwarn"),
    )
    .target(
        AuditTargetType::Flag,
        id.to_string(),
        format!("{kind} #{id}"),
    )
    .details(serde_json::json!({
        "flag_id": id,
        "kind": kind_lower,
        "reason": reason.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    }));
    if let Some(uid) = target_uid {
        audit = audit.target_user_ref(uid);
    }
    let _ = db::admin_audit::record(&ctx.data().pool, audit).await;

    let mut log_card = ModLogCard::new(format!("🗑️ {kind} #{id} Deleted"), Color::DARK_GREY)
        .field("Deleted By", format!("<@{}>", ctx.author().id.get()));
    if let Some(uid) = target_uid {
        log_card = log_card.field("Member", format!("<@{uid}>"));
    }
    if let Some(cid) = target_cid {
        log_card = log_card.field("Channel", format!("<#{cid}>"));
    }
    log_card = log_card.field("Original Reason", normalize_reason(&deleted.reason, 400));
    if let Some(rm_reason) = reason.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        log_card = log_card.block("Removal Reason", truncate_chars(rm_reason, 300));
    }
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;
    let actor_name = super::auth::invoker_display_name(ctx).await;
    super::flag_resolve_modal::sync_resolved_mod_log_button(
        ctx.http(),
        &deleted,
        format!("Deleted by {actor_name}"),
    )
    .await;

    ctx.say(format!("🗑️ Deleted {kind_lower} **#{id}**."))
        .await?;
    Ok(())
}

const WARNINGS_PER_PAGE: i64 = 10;

pub(super) struct WarningsTarget<'a> {
    pub user: &'a User,
    pub display_name: &'a str,
    pub avatar_url: &'a str,
}

#[derive(Clone, Copy)]
pub(super) struct WarningsView {
    pub is_mod: bool,
    pub active_only: Option<bool>,
    pub page: i64,
}

#[derive(Clone, Copy)]
pub(super) struct WarningsControls<'a> {
    pub filter_id: &'a str,
    pub resolve_id: &'a str,
    pub warn_id: &'a str,
    pub prev_id: &'a str,
    pub ind_id: &'a str,
    pub next_id: &'a str,
    pub can_warn: bool,
    pub can_resolve: bool,
}

pub(super) async fn render_warnings_card<'a>(
    pool: &sqlx::PgPool,
    guild_id: GuildId,
    target: &WarningsTarget<'_>,
    view: WarningsView,
    controls: Option<WarningsControls<'_>>,
) -> Result<(Vec<CreateComponent<'a>>, i64, i64, Vec<WarningRow>), BotError> {
    let WarningsView {
        is_mod,
        active_only,
        page,
    } = view;
    let uid = target.user.id.get();
    let mut current_page = page.max(1);
    let mut filter = WarningFilter {
        user_id: Some(uid),
        active_only,
        limit: WARNINGS_PER_PAGE,
        offset: (current_page - 1) * WARNINGS_PER_PAGE,
        ..Default::default()
    };
    let (mut rows, total) =
        db::warnings::list_warnings_filtered(pool, guild_id.get(), &filter).await?;
    let total_pages = ((total + WARNINGS_PER_PAGE - 1) / WARNINGS_PER_PAGE).max(1);
    if current_page > total_pages {
        current_page = total_pages;
        filter.offset = (current_page - 1) * WARNINGS_PER_PAGE;
        rows = db::warnings::list_warnings_filtered(pool, guild_id.get(), &filter)
            .await?
            .0;
    }
    let (all_total, all_active) = db::warnings::count_user_warnings(pool, guild_id.get(), uid)
        .await
        .unwrap_or((total, 0));

    let body = if rows.is_empty() {
        let qualifier = match active_only {
            Some(true) => "active ",
            Some(false) => "resolved ",
            None => "",
        };
        let icon = if active_only == Some(false) {
            ""
        } else {
            "✅ "
        };
        format!(
            "{icon}**{}** doesn't have any {qualifier}warnings.",
            target.display_name
        )
    } else {
        let joined = rows
            .iter()
            .map(|w| {
                let status = if w.is_active { "ACTIVE" } else { "RESOLVED" };
                let badge = if w.warning_type.eq_ignore_ascii_case("red") {
                    "🚨"
                } else {
                    "🟨"
                };
                let ts = format_discord_timestamp(&w.created_at);
                let mod_info = if is_mod {
                    format!(" · by <@{}>", w.moderator_id)
                } else {
                    String::new()
                };
                let res_info = match (&w.resolved_by, &w.resolution_note) {
                    (Some(rb), Some(note)) if is_mod => {
                        format!("\n  ↳ Resolved by <@{rb}>: _{}_", truncate_chars(note, 110))
                    }
                    (Some(rb), None) if is_mod => format!("\n  ↳ Resolved by <@{rb}>"),
                    _ => String::new(),
                };
                format!(
                    "{badge} **#{}** `[{} · {}]` {ts}{mod_info}: {}{res_info}",
                    w.id,
                    w.warning_type.to_uppercase(),
                    status,
                    truncate_chars(&w.reason, 180)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        safe_v2_text(&joined, 3_100)
    };

    let (accent, heading_glyph) = if all_active > 0 {
        (Color::ORANGE, "⚠️")
    } else {
        (Color::DARK_GREEN, "✅")
    };
    let mut children = vec![
        section_thumb(
            vec![
                format!("## {heading_glyph} Warnings: {}", target.display_name),
                format!(
                    "`{}` · **{all_active}** active / **{all_total}** total",
                    target.user.name
                ),
            ],
            target.avatar_url.to_string(),
            Some("Member avatar".into()),
        ),
        divider(),
        text(body),
    ];

    if let Some(ctrl) = controls {
        let filter_opts: Vec<_> = [
            ("📋 All Warnings", "all", active_only.is_none()),
            ("⚠️ Active Only", "active", active_only == Some(true)),
            ("✅ Resolved Only", "resolved", active_only == Some(false)),
        ]
        .into_iter()
        .map(|(lbl, val, sel)| CreateSelectMenuOption::new(lbl, val).default_selection(sel))
        .collect();
        children.push(divider());
        children.push(select_row(
            CreateSelectMenu::new(
                ctrl.filter_id.to_string(),
                CreateSelectMenuKind::String {
                    options: filter_opts.into(),
                },
            )
            .placeholder("Filter warnings..."),
        ));

        if is_mod {
            if ctrl.can_resolve {
                let active_on_page: Vec<CreateSelectMenuOption<'a>> = rows
                    .iter()
                    .filter(|w| w.is_active)
                    .take(10)
                    .map(|w| {
                        let sev = w.warning_type.to_uppercase();
                        CreateSelectMenuOption::new(
                            truncate_chars(&format!("#{} [{sev}] {}", w.id, w.reason), 95),
                            w.id.to_string(),
                        )
                        .description("Open resolution form")
                    })
                    .collect();
                if !active_on_page.is_empty() {
                    children.push(select_row(
                        CreateSelectMenu::new(
                            ctrl.resolve_id.to_string(),
                            CreateSelectMenuKind::String {
                                options: active_on_page.into(),
                            },
                        )
                        .placeholder("Resolve an active warning..."),
                    ));
                }
            }
            if ctrl.can_warn {
                children.push(button_row(vec![
                    CreateButton::new(ctrl.warn_id.to_string())
                        .label("Warn Member")
                        .emoji(unicode_emoji("⚠️"))
                        .style(ButtonStyle::Danger),
                ]));
            }
        }

        if total_pages > 1 {
            children.push(pagination_row(
                ctrl.prev_id,
                ctrl.ind_id,
                ctrl.next_id,
                current_page,
                total_pages,
            ));
        }
        children.push(text(format!(
            "-# Page {current_page} of {total_pages} · Controls expire after 2m."
        )));
    } else {
        children.push(text(format!(
            "-# Page {current_page} of {total_pages} · Run `/warnings` again for controls."
        )));
    }

    Ok((
        vec![container(accent, children)],
        current_page,
        total_pages,
        rows,
    ))
}

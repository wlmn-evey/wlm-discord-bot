use poise::serenity_prelude as serenity;
use serenity::{
    Color, CreateContainerComponent, CreateModal, GuildId, InputTextStyle, Member, RoleId, User,
    UserId,
};
use tracing::error;

use crate::bot::action::ActionCtx;
use crate::bot::approval::{ApprovalOutcome, approve_member_with_handle};
use crate::bot::forms::{Form, FormResult, OpenList, Submission};
use crate::bot::moderation::{ModLogCard, send_mod_log_v2};
use crate::bot::ui::{divider, modal_note, modal_text_input, safe_v2_text, text};
use crate::bot::welcome_wagon::{
    GraduationInFlightGuard, verify_discord_welcome_wagon_target_authority,
};
use crate::bot::{BotContext, BotError, audit_entry_for_user};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::db::moderation::ModerationLogFilter;
use crate::db::warnings::{WarningFilter, WarningRow};
use crate::serde_snowflake::{format_discord_timestamp, tail_chars, truncate_chars};

use super::notes::resolve_target_identity;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DossierTab {
    Overview,
    Warnings,
    Notes,
    ModLogs,
}

impl DossierTab {
    pub fn key(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Warnings => "warnings",
            Self::Notes => "notes",
            Self::ModLogs => "modlogs",
        }
    }

    pub fn from_key(raw: &str) -> Self {
        match raw {
            "warnings" => Self::Warnings,
            "notes" => Self::Notes,
            "modlogs" => Self::ModLogs,
            _ => Self::Overview,
        }
    }
}

fn format_dossier_mod_log_reason(
    action: &str,
    reason: &str,
    can_view_notes: bool,
    max_chars: usize,
) -> String {
    if !can_view_notes && matches!(action, "note" | "note_deleted") {
        "[Private staff note hidden for your role level]".to_string()
    } else {
        truncate_chars(reason, max_chars)
    }
}

pub(super) async fn build_dossier_tab_body<'a>(
    pool: &sqlx::PgPool,
    guild_id: GuildId,
    user: &User,
    tab: DossierTab,
    roles_text: &str,
    legacy_notes: Option<&str>,
    can_view_notes: bool,
) -> Result<(Vec<CreateContainerComponent<'a>>, Vec<WarningRow>, Color), BotError> {
    let uid = user.id.get();
    let gid = guild_id.get();
    let active_warns_list = db::warnings::list_warnings_filtered(
        pool,
        gid,
        &WarningFilter {
            user_id: Some(uid),
            active_only: Some(true),
            limit: 10,
            offset: 0,
            ..Default::default()
        },
    )
    .await?
    .0;

    let accent = if !active_warns_list.is_empty() {
        Color::ORANGE
    } else {
        Color::from_rgb(59, 130, 246)
    };

    match tab {
        DossierTab::Overview => {
            let recent_warns = db::warnings::list_user_warnings(pool, gid, uid, 3).await?;
            let (note_count, recent_notes) = if can_view_notes {
                let count = db::notes::count_notes(pool, gid, uid).await?;
                let recent = db::notes::list_notes(pool, gid, uid, 3, 0).await?;
                (count, recent)
            } else {
                (0, Vec::new())
            };
            let (recent_logs, total_logs) = db::moderation::list_actions_filtered(
                pool,
                gid,
                &ModerationLogFilter {
                    target_user_id: Some(uid),
                    limit: 4,
                    offset: 0,
                    ..Default::default()
                },
            )
            .await?;

            let warn_text = if recent_warns.is_empty() {
                "None".to_string()
            } else {
                recent_warns
                    .iter()
                    .map(|w| {
                        let st = if w.is_active { "ACTIVE" } else { "RESOLVED" };
                        format!(
                            "• **#{}** `[{} · {st}]` {}",
                            w.id,
                            w.warning_type.to_uppercase(),
                            truncate_chars(&w.reason, 95)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };

            let (notes_heading, note_text) = if !can_view_notes {
                (
                    "**Staff Notes**".to_string(),
                    "*Hidden for your role level (Administrators only).*".to_string(),
                )
            } else if recent_notes.is_empty() {
                (
                    format!("**Staff Notes ({note_count} total)**"),
                    match legacy_notes {
                        Some(leg) => format!("*(Legacy note)* {}", truncate_chars(leg, 200)),
                        None => "None".to_string(),
                    },
                )
            } else {
                let mut formatted = recent_notes
                    .iter()
                    .map(|n| {
                        format!(
                            "• **#{}** ({}): {}",
                            n.id,
                            format_discord_timestamp(&n.created_at),
                            truncate_chars(&n.content, 95)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                if legacy_notes.is_some() {
                    formatted.push_str("\n*(+ legacy notes visible under Notes tab)*");
                }
                (format!("**Staff Notes ({note_count} total)**"), formatted)
            };

            let logs_text = if recent_logs.is_empty() {
                "No mod actions recorded.".to_string()
            } else {
                recent_logs
                    .iter()
                    .map(|r| {
                        let void_badge = if r.voided_at.is_some() {
                            " `[VOIDED]`"
                        } else {
                            ""
                        };
                        format!(
                            "• **#{}** `{}`{void_badge} ({}): {}",
                            r.id,
                            r.action,
                            format_discord_timestamp(&r.created_at),
                            format_dossier_mod_log_reason(&r.action, &r.reason, can_view_notes, 85)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };

            Ok((
                vec![
                    text(format!(
                        "**Roles (top 10):** {}",
                        safe_v2_text(roles_text, 450)
                    )),
                    text(format!(
                        "**Recent Warnings**\n{}",
                        safe_v2_text(&warn_text, 600)
                    )),
                    text(format!(
                        "{notes_heading}\n{}",
                        safe_v2_text(&note_text, 600)
                    )),
                    text(format!(
                        "**Recent Mod Logs ({total_logs} total)**\n{}",
                        safe_v2_text(&logs_text, 600)
                    )),
                ],
                active_warns_list,
                accent,
            ))
        }
        DossierTab::Warnings => {
            let (rows, total) = db::warnings::list_warnings_filtered(
                pool,
                gid,
                &WarningFilter {
                    user_id: Some(uid),
                    limit: 12,
                    offset: 0,
                    ..Default::default()
                },
            )
            .await?;
            let body = if rows.is_empty() {
                "✅ No warnings on record for this member.".to_string()
            } else {
                rows.iter()
                    .map(|w| {
                        let badge = if w.warning_type.eq_ignore_ascii_case("red") {
                            "🚨"
                        } else {
                            "🟨"
                        };
                        let st = if w.is_active { "ACTIVE" } else { "RESOLVED" };
                        let ts = format_discord_timestamp(&w.created_at);
                        let res = match (w.is_active, w.resolved_by, w.resolution_note.as_deref()) {
                            (false, Some(rb), Some(note)) => {
                                format!("\n  ↳ Resolved by <@{rb}>: _{}_", truncate_chars(note, 90))
                            }
                            (false, Some(rb), None) => format!("\n  ↳ Resolved by <@{rb}>"),
                            _ => String::new(),
                        };
                        format!(
                            "{badge} **#{}** `[{st}]` by <@{}> ({ts}): {}{res}",
                            w.id,
                            w.moderator_id,
                            truncate_chars(&w.reason, 130)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            Ok((
                vec![text(format!(
                    "**Warnings ({total} total, showing latest 12)**\n{}",
                    safe_v2_text(&body, 2_700)
                ))],
                active_warns_list,
                accent,
            ))
        }
        DossierTab::Notes => {
            if !can_view_notes {
                return Ok((
                    vec![text(
                        "**Staff Notes**\n*Staff notes on yourself or equal/higher-ranked staff are only visible to Administrators.*",
                    )],
                    active_warns_list,
                    accent,
                ));
            }
            let total = db::notes::count_notes(pool, gid, uid).await?;
            let rows = db::notes::list_notes(pool, gid, uid, 12, 0).await?;
            let mut blocks = Vec::new();
            if !rows.is_empty() {
                blocks.push(
                    rows.iter()
                        .map(|n| {
                            format!(
                                "• **#{}** ({} by <@{}>): {}",
                                n.id,
                                format_discord_timestamp(&n.created_at),
                                n.author_id,
                                truncate_chars(&n.content, 200)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
            }
            if let Some(leg) = legacy_notes {
                blocks.push(format!("**Older Notes**\n{}", tail_chars(leg, 800)));
            }
            let body = if blocks.is_empty() {
                "No staff notes recorded yet.".to_string()
            } else {
                blocks.join("\n\n")
            };
            Ok((
                vec![text(format!(
                    "**Staff Notes ({total} total, showing latest 12)**\n{}",
                    safe_v2_text(&body, 2_700)
                ))],
                active_warns_list,
                accent,
            ))
        }
        DossierTab::ModLogs => {
            let (rows, total) = db::moderation::list_actions_filtered(
                pool,
                gid,
                &ModerationLogFilter {
                    target_user_id: Some(uid),
                    limit: 12,
                    offset: 0,
                    ..Default::default()
                },
            )
            .await?;
            let body = if rows.is_empty() {
                "No moderation log entries recorded for this member.".to_string()
            } else {
                rows.iter()
                    .map(|r| {
                        let actor = super::auth::format_moderator_mention(r.moderator_id);
                        let void_badge = if r.voided_at.is_some() {
                            " `[VOIDED]`"
                        } else {
                            ""
                        };
                        format!(
                            "• **#{}** **`{}`**{void_badge} · by {actor} ({}): {}",
                            r.id,
                            r.action,
                            format_discord_timestamp(&r.created_at),
                            format_dossier_mod_log_reason(
                                &r.action,
                                &r.reason,
                                can_view_notes,
                                105
                            )
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            Ok((
                vec![
                    text(format!(
                        "**Mod Logs ({total} total, showing latest 12)**\n{}",
                        safe_v2_text(&body, 2_700)
                    )),
                    divider(),
                    text("-# Use `/modlogs user:@member` for full paginated history."),
                ],
                active_warns_list,
                accent,
            ))
        }
    }
}

const FIELD_NOTE_BODY: &str = "dossier_note_body";

pub(super) async fn handle_dossier_approve(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    user: &User,
    actor: &Member,
) -> String {
    if user.bot() {
        return "Bots don't need approval.".into();
    }
    if user.id == actor.user.id {
        return "You can't approve yourself from a dossier. Use `/pronouns` if you want to update your pronouns.".into();
    }
    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    if !gcfg.approval_ready() {
        return "The server's approval roles aren't configured yet.".into();
    }
    let state = ctx.data();
    let action_ctx = ActionCtx::from_command(ctx, &state);
    let member = match action_ctx.live_member(guild_id, user.id).await {
        Ok(member) => member,
        Err(why) => return why.into(),
    };
    match approve_member_with_handle(
        ctx.http(),
        ctx.cache(),
        guild_id,
        member.user.id,
        &member.roles,
        Some(actor.user.id.get()),
        None,
        &ctx.data(),
    )
    .await
    {
        Ok(ApprovalOutcome::AlreadyApproved) => {
            format!("ℹ️ **{}** is already approved.", member.display_name())
        }
        Ok(ApprovalOutcome::Approved {
            granted_new_in_town,
        }) => {
            let _ = db::admin_audit::record(
                &ctx.data().pool,
                audit_entry_for_user(
                    &actor.user,
                    guild_id.get(),
                    AuditCategory::Onboarding,
                    "onboarding.member_approved",
                    format!("Approved member {} from /dossier", member.display_name()),
                )
                .target_member(member.user.id.get(), member.display_name())
                .details(serde_json::json!({
                    "granted_new_in_town": granted_new_in_town,
                })),
            )
            .await;
            let nit = if granted_new_in_town {
                " and added to **New In Town**"
            } else {
                ""
            };
            format!(
                "✅ Approved **{}**{nit}. Dossier refreshed.",
                member.display_name()
            )
        }
        Err(msg) => format!("❌ {msg}"),
    }
}

pub(super) async fn handle_dossier_graduate(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    user: &User,
    actor: &Member,
) -> String {
    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    let Some(nit_id) = gcfg
        .welcome_new_in_town_role_id
        .filter(|_| gcfg.welcome_wagon_ready())
    else {
        return "Welcome Wagon isn't enabled or fully configured yet.".into();
    };
    let state = ctx.data();
    let action_ctx = ActionCtx::from_command(ctx, &state);
    let member = match action_ctx.live_member(guild_id, user.id).await {
        Ok(member) => member,
        Err(why) => return why.into(),
    };
    let role_id = RoleId::new(nit_id);
    if let Err(msg) = verify_discord_welcome_wagon_target_authority(
        ctx.cache(),
        &ctx.data(),
        &gcfg,
        guild_id,
        role_id,
        actor,
        &member,
        true,
    ) {
        return format!("❌ {msg}");
    }
    if !member.roles.contains(&role_id) {
        return format!(
            "ℹ️ **{}** doesn't have the New In Town role anymore.",
            member.display_name()
        );
    }
    let Some(_in_flight_guard) =
        GraduationInFlightGuard::try_acquire(guild_id.get(), member.user.id.get())
    else {
        return "⏳ That member is already being graduated right now.".into();
    };
    if let Err(err) = ctx
        .http()
        .remove_member_role(
            guild_id,
            member.user.id,
            role_id,
            Some("Graduated via /dossier."),
        )
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to graduate member from dossier");
        return "Couldn't remove the New In Town role. Check my Manage Roles permission and role order.".into();
    }
    let _ = db::graduations::remove_from_queue(
        &ctx.data().pool,
        guild_id.get(),
        member.user.id.get() as i64,
    )
    .await;
    let _ = db::onboarding::welcome_queue::mark_welcome_graduated(
        &ctx.data().pool,
        guild_id.get(),
        member.user.id.get(),
    )
    .await;
    let _ = db::onboarding::checkins::cancel_pending_checkins_for_user(
        &ctx.data().pool,
        guild_id.get(),
        member.user.id.get(),
        "cancelled",
    )
    .await;
    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "graduate",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        actor.user.id.get(),
        "Graduated from /dossier",
    )
    .await;
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry_for_user(
            &actor.user,
            guild_id.get(),
            AuditCategory::Onboarding,
            "onboarding.member_graduated",
            "Graduated member from /dossier",
        )
        .target_member(member.user.id.get(), member.display_name()),
    )
    .await;
    let log_card = ModLogCard::new("🎓 Member Graduated (/dossier)", Color::GOLD)
        .field(
            "Member",
            format!("{} (<@{}>)", member.display_name(), member.user.id.get()),
        )
        .field(
            "Staff",
            format!("{} (<@{}>)", actor.display_name(), actor.user.id.get()),
        );
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;
    format!(
        "🎓 Graduated **{}** from **New In Town**! Dossier refreshed.",
        member.display_name()
    )
}

pub(crate) fn build_note_modal(list: Option<&OpenList>, user: &User) -> CreateModal<'static> {
    let id = Form::Note { user: user.id }.id(list);
    CreateModal::new(id, "Add Staff Note").components(vec![
        modal_note(format!(
            "Private note for **{}** (`{}`).",
            user.display_name(),
            user.id.get()
        )),
        modal_text_input(
            "Staff Note",
            "Only staff can see this (in /dossier, /notes, and the dashboard).",
            FIELD_NOTE_BODY,
            InputTextStyle::Paragraph,
            Some("Add context for other mods...".into()),
            None,
            true,
            450,
        ),
    ])
}

/// Saves the note typed in the Add Staff Note form.
pub(crate) async fn submit_note(form: Submission<'_>, user_id: UserId) -> FormResult {
    let Submission {
        ctx,
        guild_id,
        actor,
        ..
    } = form;
    super::auth::can_actor_manage_staff_notes_for(
        ctx.cache(),
        guild_id,
        actor,
        user_id,
        ctx.data(),
    )?;
    let values = form.values();
    let Some(raw) = values.text(FIELD_NOTE_BODY) else {
        return Err("Please enter a note first.".into());
    };
    let Some(user) = ctx.find_user(guild_id, user_id).await else {
        return Err("Couldn't look that person up right now. Please try again.".into());
    };
    let (target_name, _) = resolve_target_identity(ctx.cache(), guild_id, &user);
    let safe_text = truncate_chars(raw, 450);

    let inserted = db::notes::add_note(
        &ctx.data().pool,
        guild_id.get(),
        user_id.get(),
        actor.user.id.get(),
        actor.display_name(),
        &safe_text,
    )
    .await
    .map_err(|err| {
        error!(user_id = user_id.get(), error = %err, "Failed to save staff note");
        "Couldn't save that note right now. Please try again.".to_string()
    })?;

    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "note",
        Some(user_id.get()),
        None,
        actor.user.id.get(),
        &format!("Staff note #{} added", inserted.id),
    )
    .await;
    // Metadata only — never persist private staff note content in admin_audit_logs.
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry_for_user(
            &actor.user,
            guild_id.get(),
            AuditCategory::Moderation,
            "moderation.note_added",
            format!("Added staff note #{} to {target_name}", inserted.id),
        )
        .target_member(user_id.get(), &target_name)
        .details(serde_json::json!({ "note_id": inserted.id })),
    )
    .await;

    Ok(format!(
        "📝 Added staff note **#{}** to **{target_name}**.",
        inserted.id
    ))
}

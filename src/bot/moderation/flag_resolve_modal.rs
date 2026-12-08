use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, ComponentInteraction, CreateAllowedMentions, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateModal, CreateRadioGroupOption, EditInteractionResponse,
    EditMessage, GuildId, InputTextStyle, Message, MessageFlags, MessageId, ModalInteraction,
    UserId,
};
use tracing::{error, warn};

use crate::bot::ui::{
    ModalValues, disable_button_in_v2_components, modal_note, modal_radio, modal_text_input,
};
use crate::db;
use crate::db::warnings::WarningRow;
use crate::serde_snowflake::{from_db_id, normalize_reason, truncate_chars};
use crate::state::AppState;

use super::auth::{BTN_RESOLVE_FLAG_PREFIX, member_is_staff_moderator};
use super::mod_log::{ModLogCard, send_mod_log_v2};
use super::role_guard::{RoleRank, top_role_rank};

pub const MODAL_RESOLVE_FLAG_PREFIX: &str = "resolve_flag_modal_";
const FIELD_OUTCOME: &str = "resolve_outcome";
const FIELD_NOTE: &str = "resolve_note";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WarningAction {
    Resolve,
    Reopen,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WarningActionAuthError {
    SelfWarning(&'static str),
    Forbidden(&'static str),
    Unavailable(&'static str),
}

impl WarningActionAuthError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::SelfWarning(msg) | Self::Forbidden(msg) | Self::Unavailable(msg) => msg,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetRankLookup {
    NotApplicable,
    Present(Option<RoleRank>),
    NotInGuild,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IssuingModRankLookup {
    NotApplicable,
    Present {
        is_admin: bool,
        top_rank: Option<RoleRank>,
    },
    NotInGuild,
    Unavailable,
}

#[derive(Debug, Clone, Copy)]
struct WarningActionAuthorityInput {
    guild_owner_id: u64,
    actor_id: u64,
    actor_is_bot_owner: bool,
    actor_is_live_admin: bool,
    actor_top_rank: Option<RoleRank>,
    target_uid: Option<u64>,
    target_is_bot_owner: bool,
    target_lookup: TargetRankLookup,
    issuing_mod_uid: Option<u64>,
    issuing_mod_is_bot_owner: bool,
    issuing_mod_lookup: IssuingModRankLookup,
    require_issuing_mod_rank: bool,
    action: WarningAction,
}

/// Pure, unit-testable hierarchy and issuing-moderator rank validator for warning/flag mutations.
/// Enforces:
/// - Guild Owner & Bot Owners are always permitted.
/// - Non-owners cannot resolve/reopen/delete their own personal warning.
/// - For personal warnings, actor must strictly outrank the warned target (blocks Guild Owner,
///   Bot Owners, and equal/higher-ranked members; fails closed if uncached).
/// - For `/delwarn` / `DELETE /api/flags/{id}` and personal-warning resolve/reopen when issued by
///   another moderator, blocks overriding the server owner or a bot owner, and requires live Discord
///   `ADMINISTRATOR` or a strictly higher role than `existing.moderator_id` (fails closed if
///   uncached / departed).
fn evaluate_warning_action_authority(
    input: &WarningActionAuthorityInput,
) -> Result<(), WarningActionAuthError> {
    if input.actor_is_bot_owner || input.actor_id == input.guild_owner_id {
        return Ok(());
    }

    if input.target_uid == Some(input.actor_id) {
        return Err(WarningActionAuthError::SelfWarning(match input.action {
            WarningAction::Resolve => {
                "You can't resolve your own warning. Ask another moderator to review it."
            }
            WarningAction::Reopen => {
                "You can't reopen your own warning. Ask another moderator to review it."
            }
            WarningAction::Delete => {
                "You can't delete your own warning. Ask another moderator or admin to review it."
            }
        }));
    }

    if let Some(tid) = input.target_uid {
        if tid == input.guild_owner_id {
            return Err(WarningActionAuthError::Forbidden(
                "You can't modify a warning targeting the server owner.",
            ));
        }
        if input.target_is_bot_owner {
            return Err(WarningActionAuthError::Forbidden(
                "You can't modify a warning targeting a bot owner.",
            ));
        }
        match input.target_lookup {
            TargetRankLookup::Present(target_rank) => {
                if input.actor_top_rank <= target_rank {
                    return Err(WarningActionAuthError::Forbidden(
                        "You can't modify a warning for someone with an equal or higher role.",
                    ));
                }
            }
            TargetRankLookup::NotInGuild => {}
            TargetRankLookup::Unavailable | TargetRankLookup::NotApplicable => {
                return Err(WarningActionAuthError::Unavailable(
                    "Couldn't verify the warned member's server roles right now. Try again in a moment.",
                ));
            }
        }
    }

    if input.require_issuing_mod_rank
        && let Some(orig_uid) = input.issuing_mod_uid
        && orig_uid != input.actor_id
    {
        if orig_uid == input.guild_owner_id {
            return Err(WarningActionAuthError::Forbidden(
                "Only the server owner can override a warning or flag issued by the server owner.",
            ));
        }
        if input.issuing_mod_is_bot_owner {
            return Err(WarningActionAuthError::Forbidden(
                "Only the server owner or a bot owner can override a warning or flag issued by a bot owner.",
            ));
        }
        if !input.actor_is_live_admin {
            match input.issuing_mod_lookup {
                IssuingModRankLookup::Present { is_admin, top_rank } => {
                    if is_admin {
                        return Err(WarningActionAuthError::Forbidden(
                            "Server Administrator permissions are required to override a warning or flag issued by an Administrator.",
                        ));
                    }
                    if input.actor_top_rank <= top_rank {
                        return Err(WarningActionAuthError::Forbidden(
                            "Only a server Administrator or a staff member with a higher role than the issuing moderator can do that.",
                        ));
                    }
                }
                IssuingModRankLookup::NotInGuild => {
                    return Err(WarningActionAuthError::Forbidden(
                        "Only a server Administrator can override a warning or flag when the issuing moderator is no longer in the server.",
                    ));
                }
                IssuingModRankLookup::Unavailable | IssuingModRankLookup::NotApplicable => {
                    return Err(WarningActionAuthError::Unavailable(
                        "Couldn't verify the issuing moderator's role hierarchy right now. Try again in a moment.",
                    ));
                }
            }
        }
    }

    Ok(())
}

/// Detailed async fail-closed hierarchy & issuing-moderator authority check with Discord REST
/// fallback on cache miss. Shared between Discord handlers and Web API routes (`flags.rs`).
pub(crate) async fn verify_actor_warning_action_detailed(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    actor: &serenity::Member,
    existing: &WarningRow,
    action: WarningAction,
) -> Result<(), WarningActionAuthError> {
    let actor_id = actor.user.id;
    let actor_is_bot_owner = state.config.bot_owner_ids.contains(&actor_id.get());
    if actor_is_bot_owner {
        return Ok(());
    }

    let Some((guild_owner_id, actor_is_live_admin)) = cache
        .guild(guild_id)
        .map(|g| (g.owner_id, g.member_permissions(actor).administrator()))
    else {
        return Err(WarningActionAuthError::Unavailable(
            "Couldn't verify server role hierarchy right now. Try again in a moment.",
        ));
    };

    if guild_owner_id == actor_id {
        return Ok(());
    }

    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let target_is_bot_owner =
        target_uid.is_some_and(|tid| state.config.bot_owner_ids.contains(&tid));
    let issuing_mod_uid = from_db_id(existing.moderator_id).map(|n| n.get());
    let require_issuing_mod_rank = matches!(action, WarningAction::Delete) || target_uid.is_some();

    enum FetchedMember {
        NotNeeded,
        Present(Box<serenity::Member>),
        NotInGuild,
        Unavailable,
    }

    let fetched_target = if let Some(tid) = target_uid
        && tid != actor_id.get()
        && tid != guild_owner_id.get()
        && !target_is_bot_owner
    {
        let target_user_id = UserId::new(tid);
        if let Some(cached) = cache
            .guild(guild_id)
            .and_then(|g| g.members.get(&target_user_id).cloned())
        {
            FetchedMember::Present(Box::new(cached))
        } else {
            match guild_id.member(http, target_user_id).await {
                Ok(m) => FetchedMember::Present(Box::new(m)),
                Err(serenity::Error::Http(ref e))
                    if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
                {
                    FetchedMember::NotInGuild
                }
                Err(_) => FetchedMember::Unavailable,
            }
        }
    } else {
        FetchedMember::NotNeeded
    };

    let fetched_orig_mod = if require_issuing_mod_rank
        && !actor_is_live_admin
        && let Some(orig_uid) = issuing_mod_uid
        && orig_uid != actor_id.get()
        && orig_uid != guild_owner_id.get()
        && !state.config.bot_owner_ids.contains(&orig_uid)
    {
        let orig_user_id = UserId::new(orig_uid);
        if let Some(cached) = cache
            .guild(guild_id)
            .and_then(|g| g.members.get(&orig_user_id).cloned())
        {
            FetchedMember::Present(Box::new(cached))
        } else {
            match guild_id.member(http, orig_user_id).await {
                Ok(m) => FetchedMember::Present(Box::new(m)),
                Err(serenity::Error::Http(ref e))
                    if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
                {
                    FetchedMember::NotInGuild
                }
                Err(_) => FetchedMember::Unavailable,
            }
        }
    } else {
        FetchedMember::NotNeeded
    };

    let Some(guild) = cache.guild(guild_id) else {
        return Err(WarningActionAuthError::Unavailable(
            "Couldn't verify server role hierarchy right now. Try again in a moment.",
        ));
    };

    let actor_is_live_admin = guild.member_permissions(actor).administrator();
    let actor_top_rank = top_role_rank(&guild, &actor.roles);
    let target_lookup = match &fetched_target {
        FetchedMember::NotNeeded => TargetRankLookup::NotApplicable,
        FetchedMember::Present(tm) => TargetRankLookup::Present(top_role_rank(&guild, &tm.roles)),
        FetchedMember::NotInGuild => TargetRankLookup::NotInGuild,
        FetchedMember::Unavailable => TargetRankLookup::Unavailable,
    };
    let issuing_mod_lookup = match &fetched_orig_mod {
        FetchedMember::NotNeeded => IssuingModRankLookup::NotApplicable,
        FetchedMember::Present(om) => IssuingModRankLookup::Present {
            is_admin: guild.member_permissions(om.as_ref()).administrator(),
            top_rank: top_role_rank(&guild, &om.roles),
        },
        FetchedMember::NotInGuild => IssuingModRankLookup::NotInGuild,
        FetchedMember::Unavailable => IssuingModRankLookup::Unavailable,
    };

    evaluate_warning_action_authority(&WarningActionAuthorityInput {
        guild_owner_id: guild.owner_id.get(),
        actor_id: actor_id.get(),
        actor_is_bot_owner,
        actor_is_live_admin,
        actor_top_rank,
        target_uid,
        target_is_bot_owner,
        target_lookup,
        issuing_mod_uid,
        issuing_mod_is_bot_owner: issuing_mod_uid
            .is_some_and(|uid| state.config.bot_owner_ids.contains(&uid)),
        issuing_mod_lookup,
        require_issuing_mod_rank,
        action,
    })
}

/// Async fail-closed hierarchy & issuing-moderator authority check when only `actor_id` is known
/// (used by Web API flag/warning mutation handlers in `src/api/routes/flags.rs`).
pub(crate) async fn verify_actor_warning_action_for_user(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    actor_id: UserId,
    existing: &WarningRow,
    action: WarningAction,
) -> Result<(), WarningActionAuthError> {
    if state.config.bot_owner_ids.contains(&actor_id.get()) {
        return Ok(());
    }

    let (guild_owner_id, cached_actor) = match cache.guild(guild_id) {
        Some(g) => (g.owner_id, g.members.get(&actor_id).cloned()),
        None => {
            return Err(WarningActionAuthError::Unavailable(
                "Server role hierarchy cache is temporarily unavailable. Please try again in a moment.",
            ));
        }
    };

    if guild_owner_id == actor_id {
        return Ok(());
    }

    if existing.user_id.and_then(from_db_id).map(|n| n.get()) == Some(actor_id.get()) {
        return Err(WarningActionAuthError::SelfWarning(match action {
            WarningAction::Resolve => {
                "You can't resolve your own warning. Ask another moderator to review it."
            }
            WarningAction::Reopen => {
                "You can't reopen your own warning. Ask another moderator to review it."
            }
            WarningAction::Delete => {
                "You can't delete your own warning. Ask another moderator or admin to review it."
            }
        }));
    }

    let actor_member = match cached_actor {
        Some(member) => member,
        None => match guild_id.member(http, actor_id).await {
            Ok(member) => member,
            Err(serenity::Error::Http(ref e))
                if e.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
            {
                return Err(WarningActionAuthError::Forbidden(
                    "Could not verify your live server membership right now.",
                ));
            }
            Err(_) => {
                return Err(WarningActionAuthError::Unavailable(
                    "Could not verify your server role hierarchy with Discord right now; please try again.",
                ));
            }
        },
    };

    verify_actor_warning_action_detailed(
        http,
        cache,
        state,
        guild_id,
        &actor_member,
        existing,
        action,
    )
    .await
}

/// Async fail-closed hierarchy & issuing-moderator authority check with Discord REST fallback on
/// cache miss for `/delwarn`, `/resolve-flag`, `/reopen-flag`, `/flags`, and resolve buttons/modals.
pub(super) async fn verify_actor_warning_action(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    actor: &serenity::Member,
    existing: &WarningRow,
    action: WarningAction,
) -> Result<(), &'static str> {
    verify_actor_warning_action_detailed(http, cache, state, guild_id, actor, existing, action)
        .await
        .map_err(WarningActionAuthError::message)
}

/// Synchronous cache-only authority check for rendering/filtering resolvable warning controls.
/// Fails closed if the guild, actor, warned target, or (for non-admins) issuing moderator is uncached.
pub(super) fn can_actor_resolve_warning(
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    actor_id: UserId,
    existing: &WarningRow,
) -> bool {
    let actor_is_bot_owner = state.config.bot_owner_ids.contains(&actor_id.get());
    if actor_is_bot_owner {
        return true;
    }
    let Some(guild) = cache.guild(guild_id) else {
        return false;
    };
    if guild.owner_id == actor_id {
        return true;
    }
    let Some(actor_member) = guild.members.get(&actor_id) else {
        return false;
    };
    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let issuing_mod_uid = from_db_id(existing.moderator_id).map(|n| n.get());
    let require_issuing_mod_rank = target_uid.is_some();

    let target_lookup = match target_uid {
        Some(tid) => match guild.members.get(&UserId::new(tid)) {
            Some(tm) => TargetRankLookup::Present(top_role_rank(&guild, &tm.roles)),
            None => TargetRankLookup::Unavailable,
        },
        None => TargetRankLookup::NotApplicable,
    };
    let issuing_mod_lookup = match issuing_mod_uid {
        Some(orig_uid) if require_issuing_mod_rank && orig_uid != actor_id.get() => {
            match guild.members.get(&UserId::new(orig_uid)) {
                Some(om) => IssuingModRankLookup::Present {
                    is_admin: guild.member_permissions(om).administrator(),
                    top_rank: top_role_rank(&guild, &om.roles),
                },
                None => IssuingModRankLookup::Unavailable,
            }
        }
        _ => IssuingModRankLookup::NotApplicable,
    };

    evaluate_warning_action_authority(&WarningActionAuthorityInput {
        guild_owner_id: guild.owner_id.get(),
        actor_id: actor_id.get(),
        actor_is_bot_owner,
        actor_is_live_admin: guild.member_permissions(actor_member).administrator(),
        actor_top_rank: top_role_rank(&guild, &actor_member.roles),
        target_uid,
        target_is_bot_owner: target_uid
            .is_some_and(|tid| state.config.bot_owner_ids.contains(&tid)),
        target_lookup,
        issuing_mod_uid,
        issuing_mod_is_bot_owner: issuing_mod_uid
            .is_some_and(|uid| state.config.bot_owner_ids.contains(&uid)),
        issuing_mod_lookup,
        require_issuing_mod_rank,
        action: WarningAction::Resolve,
    })
    .is_ok()
}

/// Disable the resolve button on EITHER a Components V2 card (preserving its full Container body
/// and link buttons) OR a pre-upgrade legacy embed message (preserving legacy link buttons too).
async fn disable_resolve_button_on_message(
    http: &serenity::Http,
    msg: &Message,
    flag_id: i64,
    label: String,
) {
    let is_v2 = msg
        .flags
        .is_some_and(|f| f.contains(MessageFlags::IS_COMPONENTS_V2));
    let target_id = format!("{BTN_RESOLVE_FLAG_PREFIX}{flag_id}");
    let done_id = format!("{BTN_RESOLVE_FLAG_PREFIX}{flag_id}_done");
    let accent = is_v2.then_some(Color::DARK_GREEN);
    if let Some(updated) =
        disable_button_in_v2_components(&msg.components, &target_id, &done_id, &label, accent)
    {
        let mut edit = EditMessage::new().components(updated);
        if is_v2 {
            edit = edit
                .flags(MessageFlags::IS_COMPONENTS_V2)
                .allowed_mentions(CreateAllowedMentions::new());
        }
        let _ = msg.clone().edit(http, edit).await;
    }
}

async fn sync_resolved_flag_messages(
    http: &serenity::Http,
    row: &WarningRow,
    label: &str,
    exclude_msg_id: Option<u64>,
) {
    let mut targets: Vec<(u64, u64)> = Vec::new();
    if let (Some(ch), Some(msg)) = (
        row.log_channel_id.and_then(from_db_id),
        row.log_message_id.and_then(from_db_id),
    ) {
        targets.push((ch.get(), msg.get()));
    }
    if let (Some(ch), Some(msg)) = (
        row.alert_channel_id.and_then(from_db_id),
        row.alert_message_id.and_then(from_db_id),
    ) && !targets.contains(&(ch.get(), msg.get()))
    {
        targets.push((ch.get(), msg.get()));
    }
    for (ch_raw, msg_raw) in targets {
        if exclude_msg_id == Some(msg_raw) {
            continue;
        }
        let ch_id = ChannelId::new(ch_raw);
        let msg_id = MessageId::new(msg_raw);
        if let Ok(msg) = ch_id.widen().message(http, msg_id).await {
            disable_resolve_button_on_message(http, &msg, row.id, label.to_string()).await;
        }
    }
}

/// Sync (disable) the persisted `#mod-log` and `#flag-alerts` Resolve buttons for a warning/flag
/// when it is resolved or deleted from `/flags`, `/resolve-flag`, `/delwarn`, `/dossier`, or Web.
pub async fn sync_resolved_mod_log_button(
    http: &serenity::Http,
    row: &WarningRow,
    label: impl Into<String>,
) {
    let label = label.into();
    sync_resolved_flag_messages(http, row, &label, None).await;
}

/// Build the Modals V2 resolve dialog for any active flag or warning row (shared by `#mod-log`
/// buttons, `/flags`, and `/warnings`).
pub(super) fn build_resolve_flag_modal<'a>(
    modal_custom_id: String,
    existing: &WarningRow,
) -> CreateModal<'a> {
    let flag_id = existing.id;
    let (kind, kind_lower) = if existing.user_id.is_some() {
        ("Warning", "warning")
    } else {
        ("Flag", "flag")
    };
    let summary = format!(
        "**{kind} #{flag_id}** · Severity: **{}**\n**Original reason:** {}",
        existing.warning_type.to_uppercase(),
        truncate_chars(&existing.reason, 240)
    );
    CreateModal::new(modal_custom_id, format!("Resolve {kind} #{flag_id}")).components(vec![
        modal_note(summary),
        modal_radio(
            "Outcome",
            format!("How was this {kind_lower} handled?"),
            FIELD_OUTCOME,
            vec![
                CreateRadioGroupOption::new("Addressed", "addressed")
                    .description("Sorted out or cooled down")
                    .default_selection(true),
                CreateRadioGroupOption::new("False Alarm", "false_alarm")
                    .description("Nothing to worry about or a misunderstanding"),
                CreateRadioGroupOption::new("Escalated", "escalated")
                    .description("Led to a warning, timeout, kick, or ban"),
            ],
            true,
        ),
        modal_text_input(
            "Note (optional)",
            "Saved to mod history and posted in #mod-log.",
            FIELD_NOTE,
            InputTextStyle::Paragraph,
            Some("e.g. Chatted in DMs and got things back on track...".into()),
            None,
            false,
            300,
        ),
    ])
}

/// Outcome of submitting a resolve-flag modal (used by `/flags` and `/warnings` inline loops too).
pub(super) enum ResolveSubmitOutcome {
    Resolved { message: String },
    AlreadyResolved { message: String },
    Failed { message: String },
}

/// Shared database + `#mod-log` resolution logic for Modals V2 resolve submissions.
pub(super) async fn execute_resolve_flag_modal(
    ctx: &serenity::Context,
    state: &AppState,
    guild_id: GuildId,
    flag_id: i64,
    actor: &serenity::Member,
    modal_sub: &ModalInteraction,
    update_source_message: bool,
) -> ResolveSubmitOutcome {
    let guild_id_raw = guild_id.get();
    let existing = match db::warnings::get_warning_by_id(&state.pool, guild_id_raw, flag_id).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            return ResolveSubmitOutcome::Failed {
                message: format!("Couldn't find flag or warning `#{flag_id}`."),
            };
        }
        Err(err) => {
            error!(flag_id, error = %err, "Failed to load flag during modal resolve");
            return ResolveSubmitOutcome::Failed {
                message: "Couldn't resolve that right now. Please try again.".into(),
            };
        }
    };
    let (kind, kind_lower) = if existing.user_id.is_some() {
        ("Warning", "warning")
    } else {
        ("Flag", "flag")
    };
    if let Err(msg) = verify_actor_warning_action(
        &ctx.http,
        &ctx.cache,
        state,
        guild_id,
        actor,
        &existing,
        WarningAction::Resolve,
    )
    .await
    {
        return ResolveSubmitOutcome::Failed {
            message: msg.to_string(),
        };
    }

    let vals = ModalValues::extract(&modal_sub.data.components);
    let (outcome_key, outcome_label) = match vals.radio(FIELD_OUTCOME) {
        Some("false_alarm") => ("false_alarm", "False Alarm"),
        Some("escalated") => ("escalated", "Escalated"),
        _ => ("addressed", "Addressed"),
    };
    let formatted_note = match vals.text(FIELD_NOTE) {
        Some(note) => truncate_chars(&format!("[{outcome_label}] {note}"), 300),
        None => format!("[{outcome_label}]"),
    };

    match db::warnings::resolve_warning_with_outcome(
        &state.pool,
        guild_id_raw,
        flag_id,
        actor.user.id.get(),
        Some(&formatted_note),
        Some(outcome_key),
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            if update_source_message && let Some(msg) = modal_sub.message.as_ref() {
                let label =
                    match db::warnings::get_warning_by_id(&state.pool, guild_id_raw, flag_id).await
                    {
                        Ok(Some(latest)) => resolved_label_from_row(ctx, guild_id, &latest),
                        _ => "Already Resolved".to_string(),
                    };
                disable_resolve_button_on_message(&ctx.http, msg, flag_id, label).await;
            }
            return ResolveSubmitOutcome::AlreadyResolved {
                message: format!("ℹ️ {kind} **#{flag_id}** was already resolved."),
            };
        }
        Err(err) => {
            error!(flag_id, error = %err, "Database error resolving flag in modal submit");
            return ResolveSubmitOutcome::Failed {
                message: "Couldn't save that right now. Please try again.".into(),
            };
        }
    }

    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = existing.channel_id.and_then(from_db_id).map(|n| n.get());
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id_raw,
        "flag_resolved",
        target_uid,
        target_cid,
        actor.user.id.get(),
        &format!("Resolved {kind_lower} #{flag_id}: {formatted_note}"),
    )
    .await;
    let mut audit = crate::bot::audit_entry_for_user(
        &actor.user,
        guild_id_raw,
        db::admin_audit::AuditCategory::Moderation,
        "moderation.flag_resolved",
        format!("Resolved {kind_lower} #{flag_id} ({outcome_label})"),
    )
    .target(
        db::admin_audit::AuditTargetType::Flag,
        flag_id.to_string(),
        format!("{kind} #{flag_id}"),
    )
    .details(serde_json::json!({
        "flag_id": flag_id,
        "kind": kind_lower,
        "outcome": outcome_label,
    }));
    if let Some(uid) = target_uid {
        audit = audit.target_user_ref(uid);
    }
    let _ = db::admin_audit::record(&state.pool, audit).await;

    crate::bot::flag_abuse::on_channel_flag_resolved(
        state,
        guild_id_raw,
        &existing,
        Some(outcome_key),
    )
    .await;

    let resolved_label = format!("Resolved ({outcome_label}) by {}", actor.display_name());
    let mut synced_source_msg_id: Option<u64> = None;
    if update_source_message && let Some(msg) = modal_sub.message.as_ref() {
        synced_source_msg_id = Some(msg.id.get());
        disable_resolve_button_on_message(&ctx.http, msg, flag_id, resolved_label.clone()).await;
    }
    sync_resolved_flag_messages(&ctx.http, &existing, &resolved_label, synced_source_msg_id).await;

    let mut card = ModLogCard::new(format!("✅ {kind} #{flag_id} Resolved"), Color::DARK_GREEN)
        .field("Resolved By", format!("<@{}>", actor.user.id.get()))
        .field("Outcome", outcome_label);
    if let Some(uid) = target_uid {
        card = card.field("Member", format!("<@{uid}>"));
    }
    if let Some(cid) = target_cid {
        card = card.field("Channel", format!("<#{cid}>"));
    }
    card = card
        .field("Original Reason", normalize_reason(&existing.reason, 400))
        .block("Resolution Note", &formatted_note);
    send_mod_log_v2(&ctx.http, state, guild_id, card).await;

    ResolveSubmitOutcome::Resolved {
        message: format!(
            "✅ Marked {kind_lower} **#{flag_id}** as resolved (**{outcome_label}**)."
        ),
    }
}

fn resolved_label_from_row(ctx: &serenity::Context, guild_id: GuildId, row: &WarningRow) -> String {
    let outcome = row
        .resolution_note
        .as_deref()
        .and_then(|n| n.strip_prefix('['))
        .and_then(|rest| rest.split(']').next())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let resolver = row.resolved_by.and_then(from_db_id).and_then(|nz| {
        let uid = UserId::new(nz.get());
        ctx.cache
            .guild(guild_id)
            .and_then(|g| g.members.get(&uid).map(|m| m.display_name().to_string()))
    });
    match (outcome, resolver) {
        (Some(out), Some(name)) => format!("Resolved ({out}) by {name}"),
        (None, Some(name)) => format!("Resolved by {name}"),
        (Some(out), None) => format!("Resolved ({out})"),
        (None, None) => "Already Resolved".to_string(),
    }
}

async fn resolve_staff_member(
    ctx: &serenity::Context,
    guild_id: GuildId,
    user_id: UserId,
    interaction_member: Option<&serenity::Member>,
    state: &AppState,
) -> Option<serenity::Member> {
    let member = if let Some(m) = interaction_member
        && m.user.id == user_id
        && m.guild_id == guild_id
    {
        m.clone()
    } else if let Some(cached) = ctx
        .cache
        .guild(guild_id)
        .and_then(|g| g.members.get(&user_id).cloned())
    {
        cached
    } else {
        guild_id.member(&ctx.http, user_id).await.ok()?
    };
    let gcfg = state.guild_config(guild_id.get()).await;
    member_is_staff_moderator(&ctx.cache, guild_id, &member, state, &gcfg).then_some(member)
}

async fn find_warning_in_active_guilds(
    state: &AppState,
    flag_id: i64,
) -> Result<Option<(GuildId, WarningRow)>, sqlx::Error> {
    for gid in state.active_guild_ids().await {
        if let Some(row) = db::warnings::get_warning_by_id(&state.pool, gid, flag_id).await? {
            return Ok(Some((GuildId::new(gid), row)));
        }
    }
    Ok(None)
}

async fn reply_comp_ephemeral(
    http: &serenity::Http,
    component: &ComponentInteraction,
    content: impl Into<String>,
) {
    let _ = component
        .create_response(
            http,
            CreateInteractionResponse::Message(
                CreateInteractionResponseMessage::new()
                    .content(content.into())
                    .ephemeral(true)
                    .allowed_mentions(CreateAllowedMentions::new()),
            ),
        )
        .await;
}

/// Handle `resolve_flag_<id>` button clicks from `#mod-log` or `/red` alerts (guild or staff DM)
/// by opening a Modals V2 resolution dialog (outcome RadioGroup + optional Paragraph note).
pub async fn handle_resolve_flag_button(
    ctx: &serenity::Context,
    component: &ComponentInteraction,
    state: &AppState,
) {
    let Some(id_str) = component
        .data
        .custom_id
        .strip_prefix(BTN_RESOLVE_FLAG_PREFIX)
    else {
        return;
    };
    let Some(flag_id) = id_str.parse::<i64>().ok().filter(|&id| id > 0) else {
        reply_comp_ephemeral(&ctx.http, component, "That button isn't valid anymore.").await;
        return;
    };

    let (guild_id, actor, existing) = if let Some(guild_id) = component.guild_id {
        if !state.is_guild_allowed(guild_id.get()) {
            return;
        }
        let Some(actor) = resolve_staff_member(
            ctx,
            guild_id,
            component.user.id,
            component.member.as_deref(),
            state,
        )
        .await
        else {
            reply_comp_ephemeral(
                &ctx.http,
                component,
                "Only moderators can resolve flags or warnings.",
            )
            .await;
            return;
        };

        let row = match db::warnings::get_warning_by_id(&state.pool, guild_id.get(), flag_id).await
        {
            Ok(Some(row)) => row,
            Ok(None) => {
                reply_comp_ephemeral(
                    &ctx.http,
                    component,
                    format!("Couldn't find flag or warning `#{flag_id}`."),
                )
                .await;
                return;
            }
            Err(err) => {
                error!(error = %err, "Failed to load flag during button resolve");
                reply_comp_ephemeral(
                    &ctx.http,
                    component,
                    "Couldn't load that right now. Try again in a moment.",
                )
                .await;
                return;
            }
        };
        (guild_id, actor, row)
    } else {
        // Staff DM click from `/red` alert: resolve owning guild across active servers,
        // then verify live staff permissions in that guild before disclosing anything.
        let found = match find_warning_in_active_guilds(state, flag_id).await {
            Ok(Some(pair)) => pair,
            Ok(None) => {
                reply_comp_ephemeral(
                    &ctx.http,
                    component,
                    format!("Couldn't find flag or warning `#{flag_id}`."),
                )
                .await;
                return;
            }
            Err(err) => {
                error!(error = %err, "Failed to load flag during DM button resolve");
                reply_comp_ephemeral(
                    &ctx.http,
                    component,
                    "Couldn't load that right now. Try again in a moment.",
                )
                .await;
                return;
            }
        };
        let Some(actor) = resolve_staff_member(ctx, found.0, component.user.id, None, state).await
        else {
            reply_comp_ephemeral(
                &ctx.http,
                component,
                "Only moderators can resolve flags or warnings.",
            )
            .await;
            return;
        };
        (found.0, actor, found.1)
    };

    let kind = if existing.user_id.is_some() {
        "Warning"
    } else {
        "Flag"
    };

    if !existing.is_active {
        let label = resolved_label_from_row(ctx, guild_id, &existing);
        reply_comp_ephemeral(
            &ctx.http,
            component,
            format!("ℹ️ {kind} **#{flag_id}** is already resolved."),
        )
        .await;
        disable_resolve_button_on_message(&ctx.http, &component.message, flag_id, label).await;
        return;
    }
    if let Err(msg) = verify_actor_warning_action(
        &ctx.http,
        &ctx.cache,
        state,
        guild_id,
        &actor,
        &existing,
        WarningAction::Resolve,
    )
    .await
    {
        reply_comp_ephemeral(&ctx.http, component, msg).await;
        return;
    }

    let modal = build_resolve_flag_modal(
        format!("{MODAL_RESOLVE_FLAG_PREFIX}{}_{flag_id}", guild_id.get()),
        &existing,
    );

    if let Err(err) = component
        .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
        .await
    {
        warn!(flag_id, error = %err, "Failed to open V2 resolve-flag modal");
    }
}

/// Handle submissions from the V2 `resolve_flag_modal_<guild_id>_<id>` (or legacy `resolve_flag_modal_<id>`) dialog.
pub async fn handle_resolve_flag_modal(
    ctx: &serenity::Context,
    modal: &ModalInteraction,
    state: &AppState,
) {
    let Some(id_str) = modal.data.custom_id.strip_prefix(MODAL_RESOLVE_FLAG_PREFIX) else {
        return;
    };
    if let Err(err) = modal
        .create_response(
            &ctx.http,
            CreateInteractionResponse::Defer(
                CreateInteractionResponseMessage::new().ephemeral(true),
            ),
        )
        .await
    {
        warn!(custom_id = %modal.data.custom_id, error = %err, "Failed to defer resolve-flag modal");
        return;
    }

    let edit_reply = |content: String| {
        EditInteractionResponse::new()
            .content(content)
            .allowed_mentions(CreateAllowedMentions::new())
    };

    let (encoded_guild_id, flag_id) = match id_str.split_once('_') {
        Some((gid_part, fid_part)) => {
            let gid = gid_part.parse::<u64>().ok().filter(|&v| v > 0);
            let fid = fid_part.parse::<i64>().ok().filter(|&id| id > 0);
            match (gid, fid) {
                (Some(g), Some(f)) => (Some(GuildId::new(g)), f),
                _ => {
                    let _ = modal
                        .edit_response(
                            &ctx.http,
                            edit_reply("That form isn't valid anymore.".into()),
                        )
                        .await;
                    return;
                }
            }
        }
        None => match id_str.parse::<i64>().ok().filter(|&id| id > 0) {
            Some(f) => (None, f),
            None => {
                let _ = modal
                    .edit_response(
                        &ctx.http,
                        edit_reply("That form isn't valid anymore.".into()),
                    )
                    .await;
                return;
            }
        },
    };

    let guild_id = match (modal.guild_id, encoded_guild_id) {
        (Some(modal_gid), Some(enc_gid)) if modal_gid != enc_gid => {
            let _ = modal
                .edit_response(
                    &ctx.http,
                    edit_reply("This flag belongs to another server.".into()),
                )
                .await;
            return;
        }
        (Some(modal_gid), _) => modal_gid,
        (None, Some(enc_gid)) => enc_gid,
        (None, None) => match find_warning_in_active_guilds(state, flag_id).await {
            Ok(Some((gid, _))) => gid,
            Ok(None) => {
                let _ = modal
                    .edit_response(
                        &ctx.http,
                        edit_reply(format!("Couldn't find flag or warning `#{flag_id}`.")),
                    )
                    .await;
                return;
            }
            Err(err) => {
                error!(flag_id, error = %err, "Failed to resolve guild for DM flag modal");
                let _ = modal
                    .edit_response(
                        &ctx.http,
                        edit_reply("Couldn't resolve that right now. Please try again.".into()),
                    )
                    .await;
                return;
            }
        },
    };

    if !state.is_guild_allowed(guild_id.get()) {
        let _ = modal
            .edit_response(
                &ctx.http,
                edit_reply("This flag belongs to another server.".into()),
            )
            .await;
        return;
    }

    // Re-verify live staff moderator status on submit (never rely solely on modal open check).
    let Some(member) =
        resolve_staff_member(ctx, guild_id, modal.user.id, modal.member.as_deref(), state).await
    else {
        let _ = modal
            .edit_response(
                &ctx.http,
                edit_reply("Only moderators can resolve flags or warnings.".into()),
            )
            .await;
        return;
    };

    let reply =
        match execute_resolve_flag_modal(ctx, state, guild_id, flag_id, &member, modal, true).await
        {
            ResolveSubmitOutcome::Resolved { message }
            | ResolveSubmitOutcome::AlreadyResolved { message }
            | ResolveSubmitOutcome::Failed { message } => message,
        };

    let _ = modal.edit_response(&ctx.http, edit_reply(reply)).await;
}

#[cfg(test)]
mod tests {
    use std::cmp::Reverse;

    use super::*;

    fn base_personal_warning_input() -> WarningActionAuthorityInput {
        WarningActionAuthorityInput {
            guild_owner_id: 1,
            actor_id: 20,
            actor_is_bot_owner: false,
            actor_is_live_admin: false,
            actor_top_rank: Some((10, Reverse(200))),
            target_uid: Some(50),
            target_is_bot_owner: false,
            target_lookup: TargetRankLookup::Present(Some((2, Reverse(500)))),
            issuing_mod_uid: Some(30),
            issuing_mod_is_bot_owner: false,
            issuing_mod_lookup: IssuingModRankLookup::Present {
                is_admin: false,
                top_rank: Some((8, Reverse(300))),
            },
            require_issuing_mod_rank: true,
            action: WarningAction::Resolve,
        }
    }

    #[test]
    fn enforces_target_and_issuing_mod_rank_hierarchy_and_fail_closed_uncached() {
        // 1. Strictly higher mod resolving a lower mod's personal warning on a regular member succeeds.
        assert!(evaluate_warning_action_authority(&base_personal_warning_input()).is_ok());

        // 2. Self-warning is rejected across Resolve, Reopen, and Delete (even for live Admin).
        for action in [
            WarningAction::Resolve,
            WarningAction::Reopen,
            WarningAction::Delete,
        ] {
            let mut self_warn = base_personal_warning_input();
            self_warn.action = action;
            self_warn.actor_is_live_admin = true;
            self_warn.target_uid = Some(self_warn.actor_id);
            assert!(evaluate_warning_action_authority(&self_warn).is_err());
        }

        // 3. Target with equal or higher role (or guild owner) is rejected, even for live Admin.
        let mut higher_target = base_personal_warning_input();
        higher_target.actor_is_live_admin = true;
        higher_target.target_lookup = TargetRankLookup::Present(Some((10, Reverse(150))));
        assert!(evaluate_warning_action_authority(&higher_target).is_err());

        let mut owner_target = base_personal_warning_input();
        owner_target.actor_is_live_admin = true;
        owner_target.target_uid = Some(1);
        assert!(matches!(
            evaluate_warning_action_authority(&owner_target),
            Err(WarningActionAuthError::Forbidden(_))
        ));

        let mut bot_owner_target = base_personal_warning_input();
        bot_owner_target.actor_is_live_admin = true;
        bot_owner_target.target_is_bot_owner = true;
        bot_owner_target.target_lookup = TargetRankLookup::Present(None);
        assert!(matches!(
            evaluate_warning_action_authority(&bot_owner_target),
            Err(WarningActionAuthError::Forbidden(_))
        ));

        // 4. Uncached target fails closed as Unavailable; departed target (NotInGuild) succeeds.
        let mut uncached_target = base_personal_warning_input();
        uncached_target.target_lookup = TargetRankLookup::Unavailable;
        assert!(matches!(
            evaluate_warning_action_authority(&uncached_target),
            Err(WarningActionAuthError::Unavailable(_))
        ));

        let mut left_target = base_personal_warning_input();
        left_target.target_lookup = TargetRankLookup::NotInGuild;
        assert!(evaluate_warning_action_authority(&left_target).is_ok());

        // 5. Equal/higher issuing moderator or Admin issuing moderator blocks non-admin mod.
        let mut equal_mod = base_personal_warning_input();
        equal_mod.issuing_mod_lookup = IssuingModRankLookup::Present {
            is_admin: false,
            top_rank: Some((10, Reverse(200))),
        };
        assert!(evaluate_warning_action_authority(&equal_mod).is_err());

        let mut admin_mod = base_personal_warning_input();
        admin_mod.issuing_mod_lookup = IssuingModRankLookup::Present {
            is_admin: true,
            top_rank: Some((5, Reverse(400))),
        };
        assert!(evaluate_warning_action_authority(&admin_mod).is_err());

        // Live Admin can override another non-owner Admin/mod's warning, but NOT the guild owner's.
        admin_mod.actor_is_live_admin = true;
        assert!(evaluate_warning_action_authority(&admin_mod).is_ok());

        let mut owner_issued = base_personal_warning_input();
        owner_issued.actor_is_live_admin = true;
        owner_issued.issuing_mod_uid = Some(1);
        assert!(evaluate_warning_action_authority(&owner_issued).is_err());

        // 6. Uncached or departed issuing moderator fails closed for non-admin mod.
        for missing in [
            IssuingModRankLookup::Unavailable,
            IssuingModRankLookup::NotInGuild,
        ] {
            let mut input = base_personal_warning_input();
            input.issuing_mod_lookup = missing;
            assert!(evaluate_warning_action_authority(&input).is_err());
        }

        // 7. Channel flag resolve allows any mod even if opened by higher user, while /delwarn enforces issuing rank.
        let mut channel_flag_resolve = base_personal_warning_input();
        channel_flag_resolve.target_uid = None;
        channel_flag_resolve.target_lookup = TargetRankLookup::NotApplicable;
        channel_flag_resolve.issuing_mod_lookup = IssuingModRankLookup::Present {
            is_admin: true,
            top_rank: Some((15, Reverse(100))),
        };
        channel_flag_resolve.require_issuing_mod_rank = false;
        assert!(evaluate_warning_action_authority(&channel_flag_resolve).is_ok());

        channel_flag_resolve.action = WarningAction::Delete;
        channel_flag_resolve.require_issuing_mod_rank = true;
        assert!(evaluate_warning_action_authority(&channel_flag_resolve).is_err());

        // 8. Guild owner and Bot owner bypass all hierarchy restrictions.
        let mut guild_owner = base_personal_warning_input();
        guild_owner.actor_id = 1;
        guild_owner.target_uid = Some(1);
        assert!(evaluate_warning_action_authority(&guild_owner).is_ok());

        let mut bot_owner = base_personal_warning_input();
        bot_owner.actor_is_bot_owner = true;
        bot_owner.issuing_mod_uid = Some(1);
        assert!(evaluate_warning_action_authority(&bot_owner).is_ok());
    }
}

use std::sync::Arc;
use std::time::Duration;

use dashmap::DashSet;
use poise::serenity_prelude as serenity;
use regex::{Regex, RegexBuilder};
use serenity::{
    ActionRowComponent, ButtonStyle, ChannelId, Color, ComponentInteraction, CreateActionRow,
    CreateAllowedMentions, CreateButton, CreateEmbed, CreateInputText, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateMessage, CreateModal, EditInteractionResponse,
    EditMember, GuildId, InputTextStyle, Interaction, Member, ModalInteraction, RoleId, UserId,
};
use tracing::{error, info, warn};

use crate::bot::moderation::{check_hierarchy, is_staff_moderator, send_mod_log};
use crate::bot::{BotContext, BotError};
use crate::config::DEFAULT_PRONOUN_REGEX;
use crate::db;
use crate::state::AppState;

struct ApprovalInFlightGuard {
    set: Arc<DashSet<u64>>,
    user_id: u64,
}

impl ApprovalInFlightGuard {
    fn try_acquire(set: &Arc<DashSet<u64>>, user_id: u64) -> Option<Self> {
        if set.insert(user_id) {
            Some(Self {
                set: set.clone(),
                user_id,
            })
        } else {
            None
        }
    }
}

impl Drop for ApprovalInFlightGuard {
    fn drop(&mut self) {
        self.set.remove(&self.user_id);
    }
}

pub const BTN_SHE_HER: &str = "pronoun_she_her";
pub const BTN_HE_HIM: &str = "pronoun_he_him";
pub const BTN_THEY_THEM: &str = "pronoun_they_them";
pub const BTN_SHE_THEY: &str = "pronoun_she_they";
pub const BTN_CUSTOM: &str = "pronoun_custom";
pub const MODAL_CUSTOM: &str = "pronoun_custom_modal";
pub const INPUT_PRONOUNS: &str = "pronouns_input";
pub const INPUT_PREFERRED_NAME: &str = "preferred_name_input";

const JOB_ENFORCE_PRONOUNS: &str = "enforce_pronouns";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalOutcome {
    AlreadyApproved,
    Approved { granted_new_in_town: bool },
}

/// Build a sanitized nickname with appended pronouns, stripping accidental outer parentheses/brackets,
/// respecting optional preferred names and custom admin regexes, and staying within Discord's 32-char limit.
pub fn build_pronoun_nickname(
    fallback_name: &str,
    current_nick: Option<&str>,
    preferred_name: Option<&str>,
    pronouns: &str,
    pronoun_re: &Regex,
    format_hint: Option<&str>,
) -> Result<String, String> {
    let stripped_outer = pronouns
        .trim()
        .trim_matches(|c| matches!(c, '(' | ')' | '[' | ']'))
        .trim();

    if stripped_outer.is_empty() || !stripped_outer.chars().any(char::is_alphabetic) {
        let hint = format_hint.unwrap_or("`pronoun/pronoun` (e.g., `she/her`, `ze/zir`)");
        return Err(format!("Please enter valid pronouns in the format {hint}."));
    }

    let is_default_regex = pronoun_re.as_str() == DEFAULT_PRONOUN_REGEX;
    let normalized_pronouns = if stripped_outer.contains('/') {
        let segments: Vec<&str> = stripped_outer
            .split('/')
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().any(char::is_alphabetic))
            .collect();
        if segments.len() < 2 {
            let hint = format_hint.unwrap_or("`pronoun/pronoun` (e.g., `she/her`, `ze/zir`)");
            return Err(format!("Please use the format {hint}."));
        }
        segments.join("/")
    } else if is_default_regex {
        let hint = format_hint.unwrap_or("`pronoun/pronoun` (e.g., `she/her`, `ze/zir`)");
        return Err(format!("Please use the format {hint}."));
    } else {
        stripped_outer.to_string()
    };

    let clean_fallback = {
        let stripped = pronoun_re.replace_all(fallback_name, "").trim().to_string();
        if stripped.is_empty() {
            fallback_name.trim().to_string()
        } else {
            stripped
        }
    };

    let custom_base = preferred_name.map(str::trim).filter(|s| !s.is_empty());
    let base = if let Some(pref) = custom_base {
        let stripped = pronoun_re.replace_all(pref, "").trim().to_string();
        if stripped.is_empty() {
            clean_fallback
        } else {
            stripped
        }
    } else {
        match current_nick {
            Some(nick) => {
                let stripped = pronoun_re.replace_all(nick, "").trim().to_string();
                if stripped.is_empty() {
                    clean_fallback
                } else {
                    stripped
                }
            }
            None => clean_fallback,
        }
    };

    // Prefer parentheses `Base (pronouns)` by default; if a custom regex rejects parentheses
    // (e.g., an admin configured `[pronouns]` brackets), try brackets automatically.
    let paren_candidate = format!("{base} ({normalized_pronouns})");
    let candidate = if pronoun_re.is_match(&paren_candidate) {
        paren_candidate
    } else {
        let bracket_candidate = format!("{base} [{normalized_pronouns}]");
        if pronoun_re.is_match(&bracket_candidate) {
            bracket_candidate
        } else {
            paren_candidate
        }
    };

    if candidate.chars().count() > 32 {
        return Err(
            "Your resulting nickname exceeds Discord's 32-character limit. Click **Custom** and enter a shorter **Preferred Name** along with your pronouns."
                .into(),
        );
    }

    if !pronoun_re.is_match(&candidate) {
        let hint_suffix = format_hint
            .map(|h| format!(" Expected format: {h}."))
            .unwrap_or_default();
        return Err(format!(
            "Those pronouns do not match this server's required pronoun format.{hint_suffix}"
        ));
    }

    Ok(candidate)
}

pub fn pronoun_buttons_row() -> CreateActionRow {
    CreateActionRow::Buttons(vec![
        CreateButton::new(BTN_SHE_HER)
            .label("she/her")
            .style(ButtonStyle::Secondary),
        CreateButton::new(BTN_HE_HIM)
            .label("he/him")
            .style(ButtonStyle::Secondary),
        CreateButton::new(BTN_THEY_THEM)
            .label("they/them")
            .style(ButtonStyle::Secondary),
        CreateButton::new(BTN_SHE_THEY)
            .label("she/they")
            .style(ButtonStyle::Secondary),
        CreateButton::new(BTN_CUSTOM)
            .label("Custom / Name")
            .style(ButtonStyle::Primary),
    ])
}

pub async fn resolve_pronoun_config(
    state: &AppState,
    guild_id: GuildId,
) -> (Regex, Option<String>) {
    if let Ok(Some(settings)) = db::settings::get_guild_settings(&state.pool, guild_id.get()).await
    {
        let hint = settings
            .pronoun_format_hint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(pattern) = settings.pronoun_regex
            && pattern.len() <= 256
            && let Ok(re) = RegexBuilder::new(&pattern)
                .size_limit(1 << 20)
                .dfa_size_limit(1 << 20)
                .build()
        {
            return (re, hint);
        }
        let fallback_re = Regex::new(&state.config.pronoun_regex).unwrap_or_else(|_| {
            Regex::new(DEFAULT_PRONOUN_REGEX).expect("default pronoun regex is valid")
        });
        return (fallback_re, hint);
    }

    let re = Regex::new(&state.config.pronoun_regex).unwrap_or_else(|_| {
        Regex::new(DEFAULT_PRONOUN_REGEX).expect("default pronoun regex is valid")
    });
    (re, None)
}

/// Post the permanent waiting-room pronoun panel (usable from both `/setup-waiting-room` and Dashboard API).
pub async fn post_waiting_room_panel(
    http: &serenity::Http,
    channel_id: ChannelId,
    guild_name: &str,
) -> Result<(), Box<serenity::Error>> {
    let embed = CreateEmbed::new()
        .title(format!("Welcome to {guild_name} — Set Your Pronouns"))
        .description(
            "To keep our community welcoming and inclusive, all members display their pronouns in their server nickname.\n\n\
             Click a button below (or **Custom / Name** if you'd like to set a preferred name or custom pronouns) to unlock full server access!",
        )
        .color(Color::BLUE);

    channel_id
        .send_message(
            http,
            CreateMessage::new()
                .embed(embed)
                .components(vec![pronoun_buttons_row()]),
        )
        .await
        .map_err(Box::new)?;
    Ok(())
}

/// Assign the unapproved role and greet the member in the waiting room with persistent buttons.
pub async fn on_member_join(ctx: &serenity::Context, member: &Member, state: &AppState) {
    if member.user.bot || member.pending {
        return;
    }
    if state.config.guild_id != Some(member.guild_id.get()) {
        return;
    }

    let (Some(waiting_room_id), Some(unapproved_role_id)) = (
        state.config.approval_waiting_room_channel_id,
        state.config.approval_unapproved_role_id,
    ) else {
        error!("Approval waiting room or unapproved role ID not configured.");
        return;
    };

    if let Err(err) = ctx
        .http
        .add_member_role(
            member.guild_id,
            member.user.id,
            RoleId::new(unapproved_role_id),
            Some("New member, awaiting pronoun approval."),
        )
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to assign unapproved role");
        return;
    }

    let guild_name = ctx
        .cache
        .guild(member.guild_id)
        .map(|g| g.name.clone())
        .unwrap_or_else(|| "the server".to_string());

    let embed = CreateEmbed::new()
        .title(format!("Welcome to {guild_name}!"))
        .description(
            "To ensure an inclusive community, we ask all members to display their pronouns in their server nickname.\n\n\
             Please use the buttons below to set your pronouns (or **Custom / Name** for a shorter preferred name). This will automatically update your nickname and grant you access to the server.",
        )
        .color(Color::BLUE);

    let msg = CreateMessage::new()
        .content(format!("Welcome, <@{}>!", member.user.id.get()))
        .embed(embed)
        .components(vec![pronoun_buttons_row()])
        .allowed_mentions(CreateAllowedMentions::new().users([member.user.id]));

    if let Err(err) = ChannelId::new(waiting_room_id)
        .send_message(&ctx.http, msg)
        .await
    {
        error!(channel_id = waiting_room_id, error = %err, "Failed to send waiting room greeting");
    } else {
        info!(user = %member.user.name, "Assigned unapproved role and greeted new member");
    }
}

/// Handle Membership Screening completion and manual pronoun nickname updates.
pub async fn on_member_update(
    ctx: &serenity::Context,
    before: Option<&Member>,
    after: &Member,
    state: &AppState,
) {
    if after.user.bot || state.config.guild_id != Some(after.guild_id.get()) {
        return;
    }

    // If a member just completed Discord Membership Screening (`pending` true -> false, or
    // cache-miss where `before` is `None` and the member is roleless & no longer pending)
    // and has neither Member nor Unapproved role yet, greet & place them in waiting room.
    let completed_screening = before.is_some_and(|prev| prev.pending && !after.pending)
        || (before.is_none() && !after.pending && after.roles.is_empty());
    if completed_screening
        && let (Some(unapproved_id), Some(member_id)) = (
            state.config.approval_unapproved_role_id,
            state.config.approval_member_role_id,
        )
        && !after.roles.contains(&RoleId::new(unapproved_id))
        && !after.roles.contains(&RoleId::new(member_id))
    {
        on_member_join(ctx, after, state).await;
        return;
    }

    let Some(member_role_id) = state.config.approval_member_role_id else {
        return;
    };
    let member_role = RoleId::new(member_role_id);
    let unapproved_role = state.config.approval_unapproved_role_id.map(RoleId::new);

    // Clear graduation queue if New In Town role was manually removed in Discord.
    if let Some(nit_id) = state.config.welcome_new_in_town_role_id {
        let nit_role = RoleId::new(nit_id);
        if let Some(prev) = before
            && prev.roles.contains(&nit_role)
            && !after.roles.contains(&nit_role)
        {
            let _ =
                db::graduations::remove_from_queue(&state.pool, after.user.id.get() as i64).await;
        }
    }

    // Only auto-approve members who lack the Member role (or still hold Unapproved).
    let needs_approval = !after.roles.contains(&member_role)
        || unapproved_role.is_some_and(|u| after.roles.contains(&u));
    if !needs_approval {
        return;
    }

    if let Some(prev) = before
        && prev.nick == after.nick
    {
        return;
    }

    // Skip if a button / modal / `/approve` handler already holds the in-flight lock for this user.
    if state.approvals_in_flight.contains(&after.user.id.get()) {
        return;
    }

    let (re, _) = resolve_pronoun_config(state, after.guild_id).await;
    let display = after.nick.as_deref().or(after.user.global_name.as_deref());
    if let Some(name) = display
        && re.is_match(name)
    {
        info!(user = %after.display_name(), "Member nickname matches pronouns; approving");
        if let Err(err) = approve_member(
            ctx,
            after.guild_id,
            after.user.id,
            &after.roles,
            None,
            state,
        )
        .await
        {
            warn!(user_id = after.user.id.get(), error = %err, "Auto-approval on nickname update failed");
        }
    }
}

/// Handle persistent pronoun buttons and custom pronoun modal submissions.
pub async fn on_interaction_create(
    ctx: &serenity::Context,
    interaction: &Interaction,
    state: &AppState,
) {
    match interaction {
        Interaction::Component(component) => {
            if state.config.guild_id != component.guild_id.map(|g| g.get()) {
                return;
            }
            match component.data.custom_id.as_str() {
                BTN_SHE_HER => handle_pronoun_button(ctx, component, "she/her", state).await,
                BTN_HE_HIM => handle_pronoun_button(ctx, component, "he/him", state).await,
                BTN_THEY_THEM => handle_pronoun_button(ctx, component, "they/them", state).await,
                BTN_SHE_THEY => handle_pronoun_button(ctx, component, "she/they", state).await,
                BTN_CUSTOM => {
                    let modal = CreateModal::new(MODAL_CUSTOM, "Set Pronouns & Preferred Name")
                        .components(vec![
                            CreateActionRow::InputText(
                                CreateInputText::new(
                                    InputTextStyle::Short,
                                    "Your Pronouns",
                                    INPUT_PRONOUNS,
                                )
                                .placeholder("e.g., ze/zir, fae/faer, he/they")
                                .required(true)
                                .max_length(20),
                            ),
                            CreateActionRow::InputText(
                                CreateInputText::new(
                                    InputTextStyle::Short,
                                    "Preferred Name (optional)",
                                    INPUT_PREFERRED_NAME,
                                )
                                .placeholder("Leave blank to keep your current name")
                                .required(false)
                                .max_length(24),
                            ),
                        ]);
                    if let Err(err) = component
                        .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
                        .await
                    {
                        warn!(error = %err, "Failed to open custom pronoun modal");
                    }
                }
                _ => {}
            }
        }
        Interaction::Modal(modal) if modal.data.custom_id == MODAL_CUSTOM => {
            if state.config.guild_id != modal.guild_id.map(|g| g.get()) {
                return;
            }
            handle_pronoun_modal(ctx, modal, state).await;
        }
        _ => {}
    }
}

async fn handle_pronoun_button(
    ctx: &serenity::Context,
    component: &ComponentInteraction,
    pronouns: &str,
    state: &AppState,
) {
    if let Err(err) = component
        .create_response(
            &ctx.http,
            CreateInteractionResponse::Defer(
                CreateInteractionResponseMessage::new().ephemeral(true),
            ),
        )
        .await
    {
        warn!(error = %err, "Failed to defer pronoun button interaction");
        return;
    }

    let Some(guild_id) = component.guild_id else {
        let _ = component
            .edit_response(
                &ctx.http,
                EditInteractionResponse::new().content("This button can only be used in a server."),
            )
            .await;
        return;
    };

    let result =
        apply_pronouns_and_approve(ctx, guild_id, component.user.id, None, pronouns, state).await;
    let reply_text = format_pronoun_reply(result, pronouns);
    if let Err(err) = component
        .edit_response(
            &ctx.http,
            EditInteractionResponse::new().content(reply_text),
        )
        .await
    {
        warn!(error = %err, "Failed to edit deferred pronoun button response");
    }
}

async fn handle_pronoun_modal(ctx: &serenity::Context, modal: &ModalInteraction, state: &AppState) {
    if let Err(err) = modal
        .create_response(
            &ctx.http,
            CreateInteractionResponse::Defer(
                CreateInteractionResponseMessage::new().ephemeral(true),
            ),
        )
        .await
    {
        warn!(error = %err, "Failed to defer pronoun modal interaction");
        return;
    }

    let Some(guild_id) = modal.guild_id else {
        let _ = modal
            .edit_response(
                &ctx.http,
                EditInteractionResponse::new()
                    .content("This form can only be submitted in a server."),
            )
            .await;
        return;
    };

    let mut pronouns = String::new();
    let mut preferred_name: Option<String> = None;
    for comp in modal
        .data
        .components
        .iter()
        .flat_map(|row| row.components.iter())
    {
        if let ActionRowComponent::InputText(input) = comp {
            match input.custom_id.as_str() {
                INPUT_PRONOUNS => pronouns = input.value.clone().unwrap_or_default(),
                INPUT_PREFERRED_NAME => {
                    preferred_name = input
                        .value
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                }
                _ => {}
            }
        }
    }

    let result = apply_pronouns_and_approve(
        ctx,
        guild_id,
        modal.user.id,
        preferred_name.as_deref(),
        &pronouns,
        state,
    )
    .await;
    let reply_text = format_pronoun_reply(result, pronouns.trim());
    if let Err(err) = modal
        .edit_response(
            &ctx.http,
            EditInteractionResponse::new().content(reply_text),
        )
        .await
    {
        warn!(error = %err, "Failed to edit deferred pronoun modal response");
    }
}

fn format_pronoun_reply(
    result: Result<(String, ApprovalOutcome), String>,
    pronouns: &str,
) -> String {
    match result {
        Ok((nick, ApprovalOutcome::Approved { .. })) => format!(
            "✅ Your pronouns have been set to `{pronouns}` (`{nick}`) and you now have full server access! Welcome aboard!"
        ),
        Ok((nick, ApprovalOutcome::AlreadyApproved)) => {
            format!("✅ Your pronouns have been updated to `{pronouns}` (`{nick}`)!")
        }
        Err(msg) => msg,
    }
}

async fn apply_pronouns_and_approve(
    ctx: &serenity::Context,
    guild_id: GuildId,
    user_id: UserId,
    preferred_name: Option<&str>,
    pronouns: &str,
    state: &AppState,
) -> Result<(String, ApprovalOutcome), String> {
    let member = guild_id
        .member(&ctx.http, user_id)
        .await
        .map_err(|_| "Could not load your server profile. Please try again.".to_string())?;

    let fallback_name = member
        .user
        .global_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&member.user.name);

    let (re, format_hint) = resolve_pronoun_config(state, guild_id).await;
    let new_nick = build_pronoun_nickname(
        fallback_name,
        member.nick.as_deref(),
        preferred_name,
        pronouns,
        &re,
        format_hint.as_deref(),
    )?;

    // Acquire the in-flight guard BEFORE calling `edit_member` so the resulting `GUILD_MEMBER_UPDATE`
    // gateway event does not race this handler or steal approval/error reporting.
    let _guard = ApprovalInFlightGuard::try_acquire(&state.approvals_in_flight, user_id.get())
        .ok_or_else(|| {
            "Your approval is already being processed—please wait a second and try again."
                .to_string()
        })?;

    guild_id
        .edit_member(&ctx.http, user_id, EditMember::new().nickname(&new_nick))
        .await
        .map_err(|err| {
            warn!(user_id = user_id.get(), error = %err, "Failed to update member nickname");
            "I don't have permission to update your nickname (for example, if you are the server owner or have a higher role). Please update your server nickname manually with your pronouns included.".to_string()
        })?;

    let outcome = approve_member_locked(ctx, guild_id, user_id, &member.roles, None, state).await?;
    Ok((new_nick, outcome))
}

/// Approve a member who is either Unapproved or roleless (missing Member role after bot downtime/screening).
/// Returns an explicit error if Discord role assignment fails so users are never falsely told they succeeded.
pub async fn approve_member(
    ctx: &serenity::Context,
    guild_id: GuildId,
    user_id: UserId,
    roles: &[RoleId],
    approved_by: Option<u64>,
    state: &AppState,
) -> Result<ApprovalOutcome, String> {
    let Some(_guard) =
        ApprovalInFlightGuard::try_acquire(&state.approvals_in_flight, user_id.get())
    else {
        return Ok(ApprovalOutcome::AlreadyApproved);
    };
    approve_member_locked(ctx, guild_id, user_id, roles, approved_by, state).await
}

async fn approve_member_locked(
    ctx: &serenity::Context,
    guild_id: GuildId,
    user_id: UserId,
    roles: &[RoleId],
    approved_by: Option<u64>,
    state: &AppState,
) -> Result<ApprovalOutcome, String> {
    let (Some(unapproved_id), Some(member_id), Some(new_in_town_id)) = (
        state.config.approval_unapproved_role_id,
        state.config.approval_member_role_id,
        state.config.welcome_new_in_town_role_id,
    ) else {
        error!("Approval or Welcome Wagon role IDs are missing from config.");
        return Err(
            "Your nickname was updated, but server approval roles are not configured yet—please let staff know."
                .into(),
        );
    };

    let unapproved_role = RoleId::new(unapproved_id);
    let member_role = RoleId::new(member_id);
    let new_in_town_role = RoleId::new(new_in_town_id);

    // Already approved cleanly (has Member role and does not carry Unapproved).
    if roles.contains(&member_role) && !roles.contains(&unapproved_role) {
        return Ok(ApprovalOutcome::AlreadyApproved);
    }

    let result = approve_member_inner(
        ctx,
        guild_id,
        user_id,
        unapproved_role,
        member_role,
        new_in_town_role,
        approved_by,
        state,
    )
    .await;

    match result {
        Ok(outcome) => Ok(outcome),
        Err(err) => {
            error!(user_id = user_id.get(), error = %err, "Member approval encountered an error");
            Err(
                "Your nickname was updated, but I couldn't assign your Member role (check bot role hierarchy or permissions). Please ping a staff member."
                    .into(),
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn approve_member_inner(
    ctx: &serenity::Context,
    guild_id: GuildId,
    user_id: UserId,
    unapproved_role: RoleId,
    member_role: RoleId,
    new_in_town_role: RoleId,
    approved_by: Option<u64>,
    state: &AppState,
) -> anyhow::Result<ApprovalOutcome> {
    // Re-fetch live member state to avoid racing stale snapshots.
    let member = guild_id.member(&ctx.http, user_id).await?;
    if member.roles.contains(&member_role) && !member.roles.contains(&unapproved_role) {
        return Ok(ApprovalOutcome::AlreadyApproved);
    }

    // Check prior onboarding history BEFORE recording this approval so returning veterans
    // (or members reverted by pronoun enforcement) are NOT re-enrolled into `New In Town`.
    let prior_history =
        db::moderation::has_prior_onboarding_history(&state.pool, guild_id.get(), user_id.get())
            .await
            .unwrap_or(false);
    let already_approved_row = db::levels::get_user(&state.pool, user_id.get(), guild_id.get())
        .await
        .ok()
        .flatten()
        .is_some_and(|u| u.is_approved);
    let is_returning_veteran = prior_history || already_approved_row;

    // Add Member role BEFORE removing Unapproved role so failures never strand a user roleless.
    if !member.roles.contains(&member_role) {
        ctx.http
            .add_member_role(guild_id, user_id, member_role, Some("Pronouns approved."))
            .await?;
    }

    let granted_new_in_town = if !is_returning_veteran && !member.roles.contains(&new_in_town_role)
    {
        if let Err(err) = ctx
            .http
            .add_member_role(
                guild_id,
                user_id,
                new_in_town_role,
                Some("Enrolled in Welcome Wagon."),
            )
            .await
        {
            warn!(user_id = user_id.get(), error = %err, "Failed to add New In Town role during approval");
            false
        } else {
            true
        }
    } else {
        false
    };

    if member.roles.contains(&unapproved_role) {
        ctx.http
            .remove_member_role(
                guild_id,
                user_id,
                unapproved_role,
                Some("Pronouns approved."),
            )
            .await?;
    }

    let _ = db::levels::set_user_approved(&state.pool, user_id.get(), guild_id.get(), true).await;
    let (actor_id, reason) = match approved_by {
        Some(staff_id) => (staff_id, "Approved manually by staff (/approve)"),
        None => (
            ctx.cache.current_user().id.get(),
            "Pronouns verified; member approved",
        ),
    };
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id.get(),
        "approve",
        Some(user_id.get()),
        None,
        actor_id,
        reason,
    )
    .await;

    let guild_name = ctx
        .cache
        .guild(guild_id)
        .map(|g| g.name.clone())
        .unwrap_or_else(|| "the server".to_string());

    if let Ok(dm) = user_id.create_dm_channel(&ctx.http).await {
        let _ = dm
            .say(
                &ctx.http,
                format!(
                    "Thank you! Your nickname has been updated and you now have full access to **{guild_name}**."
                ),
            )
            .await;
    }

    Ok(ApprovalOutcome::Approved {
        granted_new_in_town,
    })
}

/// Periodically verify approved members still display pronouns and catch any missed downtime joins.
/// Uses persistent `scheduled_job_runs` so restarts do not starve the hourly cadence, and reads the
/// live `DiscordHandle` on each tick so gateway reconnects never use a stale cache.
pub fn spawn_enforce_pronouns_task(state: AppState) {
    tokio::spawn(async move {
        // Check every 10 minutes whether the hourly run is due (and catch up shortly after boot).
        let mut interval = tokio::time::interval(Duration::from_secs(600));
        // Brief initial delay so guild member chunking completes first.
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(45)) => {}
        }

        loop {
            if db::jobs::is_due(
                &state.pool,
                JOB_ENFORCE_PRONOUNS,
                chrono::Duration::hours(1),
            )
            .await
            .unwrap_or(false)
                && let Some(handle) = state.discord_handle().await
                && run_pronoun_enforcement_once(&handle.http, &handle.cache, &state).await
            {
                let _ = db::jobs::record_run(&state.pool, JOB_ENFORCE_PRONOUNS).await;
            }

            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping hourly pronoun enforcement task");
                    break;
                }
                _ = interval.tick() => {}
            }
        }
    });
}

/// Returns `true` when the guild was cached and the enforcement sweep executed.
async fn run_pronoun_enforcement_once(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
) -> bool {
    let (Some(guild_id_raw), Some(member_role_raw), Some(unapproved_role_raw)) = (
        state.config.guild_id,
        state.config.approval_member_role_id,
        state.config.approval_unapproved_role_id,
    ) else {
        return false;
    };

    let guild_id = GuildId::new(guild_id_raw);
    let member_role = RoleId::new(member_role_raw);
    let unapproved_role = RoleId::new(unapproved_role_raw);
    let new_in_town_role = state.config.welcome_new_in_town_role_id.map(RoleId::new);
    let bot_user_id = cache.current_user().id;
    let (re, _) = resolve_pronoun_config(state, guild_id).await;

    struct EnforcementSweep {
        guild_name: String,
        revert_targets: Vec<(UserId, String, bool)>, // (uid, display_name, has_new_in_town)
        roleless_targets: Vec<(UserId, String)>,
    }

    let sweep: Option<EnforcementSweep> = cache.guild(guild_id).map(|guild| {
        let top_rank = |roles: &[RoleId]| -> (u16, std::cmp::Reverse<u64>) {
            roles
                .iter()
                .filter_map(|r| {
                    guild
                        .roles
                        .get(r)
                        .map(|role| (role.position, std::cmp::Reverse(role.id.get())))
                })
                .max()
                .unwrap_or((0, std::cmp::Reverse(u64::MAX)))
        };

        let bot_top_rank = guild
            .members
            .get(&bot_user_id)
            .map(|bot_m| top_rank(&bot_m.roles))
            .unwrap_or((0, std::cmp::Reverse(u64::MAX)));

        let mut revert_targets = Vec::new();
        let mut roleless_targets = Vec::new();

        for member in guild.members.values() {
            if member.user.bot || member.user.id == guild.owner_id || member.pending {
                continue;
            }
            if top_rank(&member.roles) >= bot_top_rank {
                continue;
            }

            let has_member = member.roles.contains(&member_role);

            // Catch truly roleless members stranded after joining during bot downtime
            // (never overwrite members holding other roles like Muted, VIP, or Staff).
            if member.roles.is_empty() {
                roleless_targets.push((member.user.id, member.display_name().to_string()));
                continue;
            }

            if !has_member {
                continue;
            }

            let effective_name = member
                .nick
                .as_deref()
                .or(member.user.global_name.as_deref());
            let has_pronouns = effective_name.is_some_and(|n| re.is_match(n));
            if !has_pronouns {
                let has_nit = new_in_town_role.is_some_and(|nit| member.roles.contains(&nit));
                revert_targets.push((member.user.id, member.display_name().to_string(), has_nit));
            }
        }

        EnforcementSweep {
            guild_name: guild.name.clone(),
            revert_targets,
            roleless_targets,
        }
    });

    let Some(sweep) = sweep else {
        return false;
    };

    // Sweep 1: Rescue truly roleless members who joined during bot downtime.
    for (user_id, display_name) in sweep.roleless_targets {
        if let Err(err) = http
            .add_member_role(
                guild_id,
                user_id,
                unapproved_role,
                Some("Assigned unapproved role during onboarding sweep."),
            )
            .await
        {
            warn!(user = %display_name, error = %err, "Failed to assign unapproved role to roleless member");
        } else {
            info!(user = %display_name, "Assigned unapproved role to member missed during downtime");
            if let Some(wr_id) = state.config.approval_waiting_room_channel_id {
                let _ = ChannelId::new(wr_id)
                    .send_message(
                        http,
                        CreateMessage::new()
                            .content(format!(
                                "Welcome <@{}>! Please click a button below (or use `/pronouns`) to set your pronouns and unlock full server access.",
                                user_id.get()
                            ))
                            .components(vec![pronoun_buttons_row()])
                            .allowed_mentions(CreateAllowedMentions::new().users([user_id])),
                    )
                    .await;
            }
        }
    }

    if !sweep.revert_targets.is_empty() {
        info!(
            count = sweep.revert_targets.len(),
            "Enforcing pronoun policy on members missing pronouns"
        );
    }

    let waiting_room_mention = state
        .config
        .approval_waiting_room_channel_id
        .map(|cid| format!("<#{cid}>"))
        .unwrap_or_else(|| "the waiting room".to_string());

    // Sweep 2: Revert approved members whose nickname no longer includes pronouns.
    for (user_id, display_name, has_nit) in sweep.revert_targets {
        if let Err(err) = http
            .add_member_role(
                guild_id,
                user_id,
                unapproved_role,
                Some("Pronoun policy enforcement."),
            )
            .await
        {
            warn!(user = %display_name, error = %err, "Skipping pronoun revert (could not assign unapproved role)");
            continue;
        }

        if let Err(err) = http
            .remove_member_role(
                guild_id,
                user_id,
                member_role,
                Some("Pronoun policy enforcement."),
            )
            .await
        {
            warn!(user = %display_name, error = %err, "Failed to remove member role during pronoun revert");
            continue;
        }

        if has_nit && let Some(nit_role) = new_in_town_role {
            let _ = http
                .remove_member_role(
                    guild_id,
                    user_id,
                    nit_role,
                    Some("Pronoun policy enforcement."),
                )
                .await;
        }

        let _ =
            db::levels::set_user_approved(&state.pool, user_id.get(), guild_id.get(), false).await;
        let _ = db::moderation::record_action(
            &state.pool,
            guild_id.get(),
            "pronoun_revert",
            Some(user_id.get()),
            None,
            bot_user_id.get(),
            "Reverted to Unapproved: nickname missing pronouns",
        )
        .await;

        let dm_text = format!(
            "Hi there! We noticed your nickname on **{}** no longer includes pronouns.\n\n\
             To regain access right away, please visit {} and click a pronoun button (or run `/pronouns`). Thank you!",
            sweep.guild_name, waiting_room_mention
        );
        let dm_sent = match user_id.create_dm_channel(http).await {
            Ok(dm) => dm.say(http, &dm_text).await.is_ok(),
            Err(_) => false,
        };

        // Fallback to waiting-room ping if member has DMs disabled so they aren't silently locked out.
        if !dm_sent && let Some(wr_id) = state.config.approval_waiting_room_channel_id {
            let _ = ChannelId::new(wr_id)
                .send_message(
                    http,
                    CreateMessage::new()
                        .content(format!(
                            "Hi <@{}>! Your nickname no longer includes pronouns, so your server access was temporarily paused. Click a button below (or use `/pronouns`) to restore access right away!",
                            user_id.get()
                        ))
                        .components(vec![pronoun_buttons_row()])
                        .allowed_mentions(CreateAllowedMentions::new().users([user_id])),
                )
                .await;
        }

        let mod_embed = CreateEmbed::new()
            .title("🔄 Pronoun Policy Revert")
            .field(
                "Member",
                format!("{display_name} (<@{}>)", user_id.get()),
                true,
            )
            .field(
                "Notification",
                if dm_sent {
                    "DM sent"
                } else {
                    "DM closed (pinged in waiting room)"
                },
                true,
            )
            .description(
                "Nickname no longer matched server pronoun format; reverted to Unapproved.",
            )
            .color(Color::ORANGE);
        send_mod_log(http, state, guild_id, mod_embed).await;
    }

    true
}

/// Set or update your server pronouns using interactive buttons or directly via parameter.
#[poise::command(slash_command, guild_only)]
pub async fn pronouns(
    ctx: BotContext<'_>,
    #[description = "Optional pronouns to set immediately (e.g., she/her, they/them)"]
    #[max_length = 20]
    pronouns: Option<String>,
    #[description = "Optional preferred name if your nickname would exceed 32 characters"]
    #[max_length = 24]
    preferred_name: Option<String>,
) -> Result<(), BotError> {
    if let Some(direct) = pronouns {
        ctx.defer_ephemeral().await?;
        let Some(guild_id) = ctx.guild_id() else {
            return Ok(());
        };
        let result = apply_pronouns_and_approve(
            ctx.serenity_context(),
            guild_id,
            ctx.author().id,
            preferred_name.as_deref(),
            &direct,
            ctx.data(),
        )
        .await;
        ctx.say(format_pronoun_reply(result, direct.trim())).await?;
        return Ok(());
    }

    let current_name = ctx
        .author_member()
        .await
        .map(|m| m.display_name().to_string())
        .unwrap_or_else(|| ctx.author().display_name().to_string());

    let embed = CreateEmbed::new()
        .title("Set Your Pronouns")
        .description(format!(
            "Current server display name: **{current_name}**\n\n\
             Choose one of the buttons below or click **Custom / Name** to update your pronouns (and optional preferred name)."
        ))
        .color(Color::BLUE);

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .components(vec![pronoun_buttons_row()])
            .ephemeral(true),
    )
    .await?;
    Ok(())
}

/// Manually approve a member (optionally updating their pronouns/nickname) — Staff only.
#[poise::command(slash_command, guild_only)]
pub async fn approve(
    ctx: BotContext<'_>,
    #[description = "Member to approve"] member: Member,
    #[description = "Optional pronouns to apply to their nickname before approving"]
    #[max_length = 20]
    pronouns: Option<String>,
    #[description = "Optional shorter preferred name if nickname exceeds 32 chars"]
    #[max_length = 24]
    preferred_name: Option<String>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You need a configured Moderator role or Administrator permissions to approve members.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if member.user.bot {
        ctx.send(
            poise::CreateReply::default()
                .content("Bots do not need member approval.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let guild_id = member.guild_id;
    let member_role = ctx.data().config.approval_member_role_id.map(RoleId::new);
    let unapproved_role = ctx
        .data()
        .config
        .approval_unapproved_role_id
        .map(RoleId::new);

    // Check AlreadyApproved BEFORE mutating the target member's nickname.
    if let (Some(mr), Some(ur)) = (member_role, unapproved_role)
        && member.roles.contains(&mr)
        && !member.roles.contains(&ur)
    {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "ℹ️ **{}** is already approved.",
                    member.display_name()
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    // Enforce role hierarchy before modifying another member's nickname.
    if pronouns.is_some()
        && let Err(msg) = check_hierarchy(ctx, guild_id, &member).await
    {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    // Acquire the in-flight guard BEFORE calling `edit_member` so `GUILD_MEMBER_UPDATE`
    // does not race `/approve` or steal moderator attribution in `moderation_logs`.
    let Some(_guard) =
        ApprovalInFlightGuard::try_acquire(&ctx.data().approvals_in_flight, member.user.id.get())
    else {
        ctx.say("⏳ An approval for this member is already in progress—please wait a moment.")
            .await?;
        return Ok(());
    };

    let mut updated_nick: Option<String> = None;
    let mut nick_warning: Option<String> = None;
    if let Some(ref p) = pronouns {
        let fallback_name = member
            .user
            .global_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&member.user.name);
        let (re, hint) = resolve_pronoun_config(ctx.data(), guild_id).await;
        match build_pronoun_nickname(
            fallback_name,
            member.nick.as_deref(),
            preferred_name.as_deref(),
            p,
            &re,
            hint.as_deref(),
        ) {
            Ok(nick) => {
                if let Err(err) = guild_id
                    .edit_member(
                        ctx.http(),
                        member.user.id,
                        EditMember::new().nickname(&nick),
                    )
                    .await
                {
                    warn!(user_id = member.user.id.get(), error = %err, "Failed to update nickname during /approve");
                    nick_warning = Some(
                        "⚠️ Could not update nickname (check bot Manage Nicknames / role hierarchy), proceeding with role approval.\n"
                            .to_string(),
                    );
                } else {
                    updated_nick = Some(nick);
                }
            }
            Err(err) => {
                ctx.say(err).await?;
                return Ok(());
            }
        }
    }

    let warn_prefix = nick_warning.unwrap_or_default();
    let reply_text = match approve_member_locked(
        ctx.serenity_context(),
        guild_id,
        member.user.id,
        &member.roles,
        Some(ctx.author().id.get()),
        ctx.data(),
    )
    .await
    {
        Ok(ApprovalOutcome::AlreadyApproved) => {
            format!(
                "{warn_prefix}ℹ️ **{}** is already approved.",
                member.display_name()
            )
        }
        Ok(ApprovalOutcome::Approved {
            granted_new_in_town,
        }) => {
            let nick_note = updated_nick
                .map(|n| format!(" (nickname set to `{n}`)"))
                .unwrap_or_default();
            let nit_note = if granted_new_in_town {
                " and enrolled in **New In Town**"
            } else {
                ""
            };
            format!(
                "{warn_prefix}✅ Approved **{}** (<@{}>){nick_note}{nit_note}.",
                member.display_name(),
                member.user.id.get()
            )
        }
        Err(msg) => format!("{warn_prefix}❌ {msg}"),
    };

    ctx.send(
        poise::CreateReply::default()
            .content(reply_text)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Post a permanent pronoun-selection panel in the waiting room (Staff only).
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MANAGE_ROLES",
    required_bot_permissions = "SEND_MESSAGES | EMBED_LINKS",
    default_member_permissions = "MANAGE_ROLES",
    rename = "setup-waiting-room"
)]
pub async fn setup_waiting_room(
    ctx: BotContext<'_>,
    #[description = "Optional channel override (defaults to configured waiting room)"]
    channel: Option<serenity::GuildChannel>,
) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;

    let (target_channel, fell_back) = if let Some(ch) = channel {
        (ch.id, false)
    } else if let Some(configured) = ctx.data().config.approval_waiting_room_channel_id {
        (ChannelId::new(configured), false)
    } else {
        (ctx.channel_id(), true)
    };

    let guild_name = ctx
        .guild_id()
        .and_then(|gid| ctx.cache().guild(gid).map(|g| g.name.clone()))
        .unwrap_or_else(|| "the server".to_string());

    post_waiting_room_panel(ctx.http(), target_channel, &guild_name).await?;

    let note = if fell_back {
        " *(waiting room channel was not configured, so posted in this channel)*"
    } else {
        ""
    };
    ctx.say(format!(
        "✅ Posted permanent pronoun selection panel in <#{}>.{note}",
        target_channel.get()
    ))
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_pronoun_nickname_and_replaces_existing() {
        let re = Regex::new(DEFAULT_PRONOUN_REGEX).unwrap();
        let nick =
            build_pronoun_nickname("evey", Some("Evey (she/her)"), None, "they/them", &re, None)
                .unwrap();
        assert_eq!(nick, "Evey (they/them)");

        // Non-greedy default regex preserves earlier parentheticals!
        let preserved = build_pronoun_nickname(
            "alice",
            Some("Alice (Dev) (she/her)"),
            None,
            "they/them",
            &re,
            None,
        )
        .unwrap();
        assert_eq!(preserved, "Alice (Dev) (they/them)");

        // Strips outer parens so `(she/her)` never becomes `((she/her))`
        let no_double =
            build_pronoun_nickname("alice", None, None, "(she/her)", &re, None).unwrap();
        assert_eq!(no_double, "alice (she/her)");

        // Preferred name rescues long usernames over 32 chars
        let long_user = "a".repeat(28);
        let rescued =
            build_pronoun_nickname(&long_user, None, Some("Alex"), "they/them", &re, None).unwrap();
        assert_eq!(rescued, "Alex (they/them)");

        // Strips existing pronouns from global_name fallback so pronouns never duplicate
        let dedup =
            build_pronoun_nickname("Alex (she/her)", None, None, "they/them", &re, None).unwrap();
        assert_eq!(dedup, "Alex (they/them)");

        // Supports custom bracket regexes automatically
        let bracket_re = Regex::new(r"\[[^\[\]]*\/[^\[\]]*\]").unwrap();
        let bracketed =
            build_pronoun_nickname("Alex", None, None, "they/them", &bracket_re, None).unwrap();
        assert_eq!(bracketed, "Alex [they/them]");
    }

    #[test]
    fn rejects_invalid_format_slashes_only_and_overlong_nicknames() {
        let re = Regex::new(DEFAULT_PRONOUN_REGEX).unwrap();
        assert!(build_pronoun_nickname("evey", None, None, "noslash", &re, None).is_err());
        assert!(build_pronoun_nickname("evey", None, None, "///", &re, None).is_err());
        assert!(build_pronoun_nickname("evey", None, None, "é/", &re, None).is_err());

        let long_name = "a".repeat(28);
        assert!(build_pronoun_nickname(&long_name, None, None, "they/them", &re, None).is_err());
    }

    #[test]
    fn enforces_custom_pronoun_regex_match_including_single_token() {
        let strict_re = Regex::new(r"\((she/her|he/him|they/them|any)\)").unwrap();
        assert!(build_pronoun_nickname("evey", None, None, "she/her", &strict_re, None).is_ok());
        assert!(build_pronoun_nickname("evey", None, None, "any", &strict_re, None).is_ok());
        assert!(build_pronoun_nickname("evey", None, None, "foo/bar", &strict_re, None).is_err());
    }
}

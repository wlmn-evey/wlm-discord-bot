use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, ComponentInteraction, CreateAllowedMentions, CreateContainerComponent,
    CreateInteractionResponse, CreateInteractionResponseMessage, CreateModal,
    CreateRadioGroupOption, EditInteractionResponse, InputTextStyle, Interaction, Member,
    ModalInteraction, RoleId,
};
use tracing::{error, info, warn};

use crate::bot::ui::{
    ModalValues, container, divider, modal_note, modal_radio, modal_text_input, section_thumb,
    text, v2_channel_message,
};
use crate::db;
use crate::state::AppState;

const PRONOUN_PRESETS: &[&str] = &[
    "she/her",
    "he/him",
    "they/them",
    "she/they",
    "he/they",
    "any/all",
];

use super::pronouns::{
    apply_pronouns_and_approve, format_pronoun_reply, pronoun_buttons_row, resolve_pronoun_config,
    strip_existing_pronouns,
};
use super::{
    BTN_CUSTOM, BTN_HE_HIM, BTN_SHE_HER, BTN_SHE_THEY, BTN_THEY_THEM, INPUT_PREFERRED_NAME,
    INPUT_PRONOUNS, MODAL_CUSTOM, RADIO_PRONOUNS, RADIO_PRONOUNS_CUSTOM, approve_member,
};

/// Assign the unapproved role and greet the member in the waiting room with persistent buttons.
pub async fn on_member_join(ctx: &serenity::Context, member: &Member, state: &AppState) {
    if member.user.bot() || member.pending() {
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
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());
    let (_, format_hint) = resolve_pronoun_config(state, member.guild_id).await;
    let hint_line = format_hint
        .as_deref()
        .map(|h| format!("**Server format:** {h}"))
        .unwrap_or_else(|| "**Format:** `Name (pronoun/pronoun)`".into());

    let card = container(
        Color::from_rgb(88, 101, 242),
        vec![
            section_thumb(
                vec![
                    format!(
                        "## 👋 Welcome to {guild_name}, <@{}>!",
                        member.user.id.get()
                    ),
                    format!(
                        "Everyone here puts their pronouns in their server nickname so folks know how to refer to you.\n{hint_line}"
                    ),
                ],
                member.face(),
                Some("Member avatar".into()),
            ),
            divider(),
            text(
                "Pick a quick button below, or hit **✨ Choose / Custom** to enter your own pronouns or preferred name. Once you're set, the rest of the server unlocks right away!",
            ),
            CreateContainerComponent::ActionRow(pronoun_buttons_row()),
        ],
    );

    let msg = v2_channel_message(
        vec![card],
        CreateAllowedMentions::new().users(vec![member.user.id]),
    );

    match ChannelId::new(waiting_room_id)
        .widen()
        .send_message(&ctx.http, msg)
        .await
    {
        Ok(sent) => {
            if let Some((_, (old_ch, old_msg, _))) =
                state.waiting_room_greetings.remove(&member.user.id.get())
            {
                let _ = ChannelId::new(old_ch)
                    .widen()
                    .delete_message(
                        &ctx.http,
                        serenity::MessageId::new(old_msg),
                        Some("Replacing older waiting room greeting."),
                    )
                    .await;
            }
            if state.waiting_room_greetings.len() > 1000 {
                state.waiting_room_greetings.retain(|_, (_, _, ts)| {
                    ts.elapsed() < std::time::Duration::from_secs(7 * 86_400)
                });
            }
            state.waiting_room_greetings.insert(
                member.user.id.get(),
                (waiting_room_id, sent.id.get(), std::time::Instant::now()),
            );
            info!(user = %member.user.name, "Assigned unapproved role and greeted new member");
        }
        Err(err) => {
            error!(channel_id = waiting_room_id, error = %err, "Failed to send waiting room greeting");
        }
    }
}

/// Handle Membership Screening completion and manual pronoun nickname updates.
pub async fn on_member_update(
    ctx: &serenity::Context,
    before: Option<&Member>,
    after: &Member,
    state: &AppState,
) {
    if after.user.bot() || state.config.guild_id != Some(after.guild_id.get()) {
        return;
    }

    // If a member just completed Discord Membership Screening (`pending` true -> false, or
    // cache-miss where `before` is `None` and the member is roleless & no longer pending)
    // and has neither Member nor Unapproved role yet, greet & place them in waiting room.
    let completed_screening = before.is_some_and(|prev| prev.pending() && !after.pending())
        || (before.is_none() && !after.pending() && after.roles.is_empty());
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
        // If an already-approved member removes their pronouns from their nickname, send one
        // friendly grace-window DM reminder so they can fix it before the hourly check reverts them.
        if let Some(prev) = before
            && prev.nick != after.nick
        {
            let is_owner = ctx
                .cache
                .guild(after.guild_id)
                .is_some_and(|g| g.owner_id == after.user.id);
            if !is_owner {
                let (re, format_hint) = resolve_pronoun_config(state, after.guild_id).await;
                let before_name = prev.nick.as_deref().or(prev.user.global_name.as_deref());
                let after_name = after.nick.as_deref().or(after.user.global_name.as_deref());
                if before_name.is_some_and(|n| re.is_match(n))
                    && !after_name.is_some_and(|n| re.is_match(n))
                {
                    let now_inst = std::time::Instant::now();
                    let cooldown = std::time::Duration::from_secs(6 * 3600);
                    let on_cooldown = state
                        .pronoun_warning_cooldowns
                        .get(&after.user.id.get())
                        .is_some_and(|ts| now_inst.duration_since(*ts) < cooldown);
                    if !on_cooldown {
                        if state.pronoun_warning_cooldowns.len() > 1000 {
                            state
                                .pronoun_warning_cooldowns
                                .retain(|_, ts| now_inst.duration_since(*ts) < cooldown);
                        }
                        state
                            .pronoun_warning_cooldowns
                            .insert(after.user.id.get(), now_inst);
                        let guild_name = ctx
                            .cache
                            .guild(after.guild_id)
                            .map(|g| g.name.to_string())
                            .unwrap_or_else(|| "the server".to_string());
                        let hint_str = format_hint
                            .as_deref()
                            .map(|h| format!("\n**Server format:** {h}"))
                            .unwrap_or_else(|| {
                                "\n**Format:** `Name (pronoun/pronoun)`".to_string()
                            });
                        if let Ok(dm) = after.user.id.create_dm_channel(&ctx.http).await {
                            let card = vec![container(
                                Color::from_rgb(250, 204, 21),
                                vec![
                                    text(format!(
                                        "## 👋 Quick Heads-Up from {guild_name}\n\
                                         It looks like your pronouns were removed from your server nickname.{hint_str}"
                                    )),
                                    divider(),
                                    text(
                                        "Run `/pronouns` in the server (or add them back to your nickname) whenever you get a moment so the hourly check doesn't move you back to the waiting room.",
                                    ),
                                ],
                            )];
                            let _ = dm
                                .id
                                .widen()
                                .send_message(
                                    &ctx.http,
                                    v2_channel_message(card, CreateAllowedMentions::new()),
                                )
                                .await;
                        }
                    }
                }
            }
        }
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

pub(super) fn build_custom_pronoun_modal<'a>(
    current_display: &str,
    re: &regex::Regex,
    format_hint: Option<&str>,
    preferred_override: Option<&str>,
) -> CreateModal<'a> {
    let existing_pronouns = super::pronouns::extract_existing_pronouns(current_display, re);
    let existing_lower = existing_pronouns.as_deref().map(str::to_lowercase);
    let matched_preset = existing_lower
        .as_deref()
        .filter(|p| PRONOUN_PRESETS.contains(p));
    let custom_prefill = match (&existing_pronouns, matched_preset) {
        (Some(p), None) => Some(p.chars().take(20).collect::<String>()),
        _ => None,
    };

    let prefill_name = preferred_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(24).collect::<String>())
        .or_else(|| {
            let base = strip_existing_pronouns(current_display, re);
            let trimmed = base
                .chars()
                .take(20)
                .collect::<String>()
                .trim_end()
                .to_string();
            (!trimmed.is_empty()).then_some(trimmed)
        });

    let guide_text = format_hint
        .map(|h| {
            format!("**Format:** {h}\nPick a preset below, or choose **Custom** and type your own.")
        })
        .unwrap_or_else(|| {
            "**Example:** `Alex (they/them)`\nPick a preset below, or choose **Custom** and type your own."
                .to_string()
        });

    let mut radio_opts: Vec<CreateRadioGroupOption<'a>> = PRONOUN_PRESETS
        .iter()
        .map(|&preset| {
            let mut opt = CreateRadioGroupOption::new(preset, preset);
            if matched_preset == Some(preset) {
                opt = opt.default_selection(true);
            }
            opt
        })
        .collect();
    let mut custom_opt = CreateRadioGroupOption::new("Custom (type below)", RADIO_PRONOUNS_CUSTOM)
        .description("Enter your own pronouns in the box below");
    if custom_prefill.is_some() {
        custom_opt = custom_opt.default_selection(true);
    }
    radio_opts.push(custom_opt);

    CreateModal::new(MODAL_CUSTOM, "Pronouns & Preferred Name").components(vec![
        modal_note(guide_text),
        modal_radio(
            "Pronouns",
            "Pick a preset, or choose Custom to type your own below.",
            RADIO_PRONOUNS,
            radio_opts,
            true,
        ),
        modal_text_input(
            "Custom Pronouns",
            "Only needed if you picked Custom (e.g. ze/zir, fae/faer, it/its)",
            INPUT_PRONOUNS,
            InputTextStyle::Short,
            Some("e.g. ze/zir, fae/faer".into()),
            custom_prefill,
            false,
            20,
        ),
        modal_text_input(
            "Preferred Name (optional)",
            "Pre-filled with your name. Shorten it here if you'd like a shorter nickname.",
            INPUT_PREFERRED_NAME,
            InputTextStyle::Short,
            Some("Leave as is, or type a shorter name".into()),
            prefill_name,
            false,
            24,
        ),
    ])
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
                    let (re, format_hint) = match component.guild_id {
                        Some(gid) => resolve_pronoun_config(state, gid).await,
                        None => (
                            regex::Regex::new(&state.config.pronoun_regex).unwrap_or_else(|_| {
                                regex::Regex::new(crate::config::DEFAULT_PRONOUN_REGEX)
                                    .expect("default pronoun regex is valid")
                            }),
                            None,
                        ),
                    };

                    let current_display = component
                        .guild_id
                        .and_then(|gid| {
                            ctx.cache.guild(gid).and_then(|g| {
                                g.members
                                    .get(&component.user.id)
                                    .map(|m| m.display_name().to_string())
                            })
                        })
                        .unwrap_or_else(|| component.user.display_name().to_string());
                    let modal = build_custom_pronoun_modal(
                        &current_display,
                        &re,
                        format_hint.as_deref(),
                        None,
                    );
                    if let Err(err) = component
                        .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
                        .await
                    {
                        warn!(error = %err, "Failed to open V2 pronoun setup modal");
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
                EditInteractionResponse::new()
                    .content("You can only use this button inside a server."),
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
            EditInteractionResponse::new()
                .content(reply_text)
                .allowed_mentions(CreateAllowedMentions::new()),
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
                    .content("You can only submit this inside a server.")
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await;
        return;
    };

    let vals = ModalValues::extract(&modal.data.components);
    let selected_radio = vals.radio(RADIO_PRONOUNS);
    let custom_pronouns = vals.text(INPUT_PRONOUNS);
    let preferred_name = vals.text(INPUT_PREFERRED_NAME);

    // Respect the selected radio option first so switching from pre-filled custom pronouns back
    // to a preset honors the preset instead of keeping stale text in the Custom Pronouns field.
    let pronouns = match selected_radio {
        Some(preset) if PRONOUN_PRESETS.contains(&preset) => preset.to_string(),
        Some(RADIO_PRONOUNS_CUSTOM) | None => {
            if let Some(custom) = custom_pronouns {
                custom.to_string()
            } else {
                let _ = modal
                    .edit_response(
                        &ctx.http,
                        EditInteractionResponse::new()
                            .content(
                                "You picked **Custom**, so type your pronouns into the Custom Pronouns box (like `ze/zir`).",
                            )
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await;
                return;
            }
        }
        Some(_) => {
            let _ = modal
                .edit_response(
                    &ctx.http,
                    EditInteractionResponse::new()
                        .content("Something went wrong with that selection. Please try again!")
                        .allowed_mentions(CreateAllowedMentions::new()),
                )
                .await;
            return;
        }
    };

    let result = apply_pronouns_and_approve(
        ctx,
        guild_id,
        modal.user.id,
        preferred_name,
        &pronouns,
        state,
    )
    .await;
    let reply_text = format_pronoun_reply(result, pronouns.trim());
    if let Err(err) = modal
        .edit_response(
            &ctx.http,
            EditInteractionResponse::new()
                .content(reply_text)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await
    {
        warn!(error = %err, "Failed to edit deferred pronoun modal response");
    }
}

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
                        "To ensure an inclusive community, we ask all members to display their pronouns in their server nickname.\n{hint_line}"
                    ),
                ],
                member.face(),
                Some("Member avatar".into()),
            ),
            divider(),
            text(
                "Tap a preset below or click **✨ Choose / Custom** to set custom pronouns & a preferred name — your full server access unlocks automatically!",
            ),
            CreateContainerComponent::ActionRow(pronoun_buttons_row()),
        ],
    );

    let msg = v2_channel_message(
        vec![card],
        CreateAllowedMentions::new().users(vec![member.user.id]),
    );

    if let Err(err) = ChannelId::new(waiting_room_id)
        .widen()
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
                    let prefill_name = {
                        let base = strip_existing_pronouns(&current_display, &re);
                        let trimmed = base
                            .chars()
                            .take(20)
                            .collect::<String>()
                            .trim_end()
                            .to_string();
                        (!trimmed.is_empty()).then_some(trimmed)
                    };

                    let guide_text = format_hint
                        .as_deref()
                        .map(|h| format!("**Server pronoun format:** {h}\nChoose a preset below or select **Custom** and type your own."))
                        .unwrap_or_else(|| {
                            "**Example nickname:** `Alex (they/them)`\nChoose a preset below or select **Custom** and enter your own pronouns."
                                .to_string()
                        });

                    let modal = CreateModal::new(MODAL_CUSTOM, "Set Pronouns & Preferred Name")
                        .components(vec![
                            modal_note(guide_text),
                            modal_radio(
                                "Pronouns",
                                "Select a common set, or choose 'Custom' to enter your own below.",
                                RADIO_PRONOUNS,
                                vec![
                                    CreateRadioGroupOption::new("she/her", "she/her"),
                                    CreateRadioGroupOption::new("he/him", "he/him"),
                                    CreateRadioGroupOption::new("they/them", "they/them"),
                                    CreateRadioGroupOption::new("she/they", "she/they"),
                                    CreateRadioGroupOption::new("he/they", "he/they"),
                                    CreateRadioGroupOption::new("any/all", "any/all"),
                                    CreateRadioGroupOption::new("Custom — enter below", RADIO_PRONOUNS_CUSTOM)
                                        .description("Type your own pronouns in the field below"),
                                ],
                                true,
                            ),
                            modal_text_input(
                                "Custom Pronouns (if Custom selected)",
                                "Examples: ze/zir, fae/faer, it/its, she/he/they",
                                INPUT_PRONOUNS,
                                InputTextStyle::Short,
                                Some("e.g., ze/zir, fae/faer".into()),
                                None,
                                false,
                                20,
                            ),
                            modal_text_input(
                                "Preferred Name (optional)",
                                "Pre-filled with your name — shorten if your nickname exceeds 32 chars",
                                INPUT_PREFERRED_NAME,
                                InputTextStyle::Short,
                                Some("Leave as-is or enter a shorter preferred name".into()),
                                prefill_name,
                                false,
                                24,
                            ),
                        ]);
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
                    .content("This form can only be submitted in a server.")
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await;
        return;
    };

    let vals = ModalValues::extract(&modal.data.components);
    let selected_radio = vals.radio(RADIO_PRONOUNS);
    let custom_pronouns = vals.text(INPUT_PRONOUNS);
    let preferred_name = vals.text(INPUT_PREFERRED_NAME);

    // If the user typed explicit custom pronouns, honor them; otherwise validate the selected preset.
    let pronouns = if let Some(custom) = custom_pronouns {
        custom.to_string()
    } else {
        match selected_radio {
            Some(preset) if PRONOUN_PRESETS.contains(&preset) => preset.to_string(),
            Some(RADIO_PRONOUNS_CUSTOM) | None => {
                let _ = modal
                    .edit_response(
                        &ctx.http,
                        EditInteractionResponse::new()
                            .content(
                                "You selected **Custom** pronouns—please enter your pronouns in the Custom Pronouns field (for example: `ze/zir`).",
                            )
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await;
                return;
            }
            Some(_) => {
                let _ = modal
                    .edit_response(
                        &ctx.http,
                        EditInteractionResponse::new()
                            .content("Invalid pronoun preset selection—please try again.")
                            .allowed_mentions(CreateAllowedMentions::new()),
                    )
                    .await;
                return;
            }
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

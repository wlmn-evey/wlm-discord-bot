use std::time::Duration;

use poise::serenity_prelude as serenity;
use regex::Regex;
use serenity::{
    ActionRowComponent, ButtonStyle, ChannelId, Color, ComponentInteraction, CreateActionRow,
    CreateButton, CreateEmbed, CreateInputText, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateMessage, CreateModal, EditInteractionResponse,
    EditMember, GuildId, InputTextStyle, Interaction, Member, ModalInteraction, RoleId, UserId,
};
use tracing::{error, info, warn};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::state::AppState;

pub const BTN_SHE_HER: &str = "pronoun_she_her";
pub const BTN_HE_HIM: &str = "pronoun_he_him";
pub const BTN_THEY_THEM: &str = "pronoun_they_them";
pub const BTN_CUSTOM: &str = "pronoun_custom";
pub const MODAL_CUSTOM: &str = "pronoun_custom_modal";
pub const INPUT_PRONOUNS: &str = "pronouns_input";

/// Build a sanitized nickname with appended pronouns, ensuring non-empty segments on both sides of `/`,
/// matching the configured `pronoun_re`, and staying within Discord's 32-character limit.
pub fn build_pronoun_nickname(
    username: &str,
    current_nick: Option<&str>,
    pronouns: &str,
    pronoun_re: &Regex,
) -> Result<String, String> {
    let cleaned_pronouns = pronouns.trim();
    let segments: Vec<&str> = cleaned_pronouns
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().any(char::is_alphabetic))
        .collect();

    if segments.len() < 2 {
        return Err("Please use the format `pronoun/pronoun` (e.g., `she/her`, `ze/zir`).".into());
    }
    let normalized_pronouns = segments.join("/");

    let base = match current_nick {
        Some(nick) => {
            let stripped = pronoun_re.replace_all(nick, "").trim().to_string();
            if stripped.is_empty() {
                username.to_string()
            } else {
                stripped
            }
        }
        None => username.to_string(),
    };

    let candidate = format!("{base} ({normalized_pronouns})");
    if candidate.chars().count() > 32 {
        return Err(
            "Your resulting nickname exceeds Discord's 32-character limit. Please shorten your nickname and try again."
                .into(),
        );
    }

    if !pronoun_re.is_match(&candidate) {
        return Err(
            "Those pronouns do not match this server's required pronoun format. Please try again."
                .into(),
        );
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
        CreateButton::new(BTN_CUSTOM)
            .label("Custom")
            .style(ButtonStyle::Primary),
    ])
}

async fn resolve_pronoun_regex(state: &AppState, guild_id: GuildId) -> Regex {
    if let Ok(Some(settings)) = db::settings::get_guild_settings(&state.pool, guild_id.get()).await
        && let Some(pattern) = settings.pronoun_regex
        && let Ok(re) = Regex::new(&pattern)
    {
        return re;
    }

    Regex::new(&state.config.pronoun_regex).unwrap_or_else(|_| {
        Regex::new(crate::config::DEFAULT_PRONOUN_REGEX).expect("default pronoun regex is valid")
    })
}

/// Assign the unapproved role and greet the member in the waiting room with persistent buttons.
pub async fn on_member_join(ctx: &serenity::Context, member: &Member, state: &AppState) {
    if member.user.bot {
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
             Please use the buttons below to set your pronouns. This will automatically update your nickname and grant you access to the server.",
        )
        .color(Color::BLUE);

    let msg = CreateMessage::new()
        .content(format!("Welcome, <@{}>!", member.user.id.get()))
        .embed(embed)
        .components(vec![pronoun_buttons_row()]);

    if let Err(err) = ChannelId::new(waiting_room_id)
        .send_message(&ctx.http, msg)
        .await
    {
        error!(channel_id = waiting_room_id, error = %err, "Failed to send waiting room greeting");
    } else {
        info!(user = %member.user.name, "Assigned unapproved role and greeted new member");
    }
}

/// Approve unapproved members when they manually set a nickname containing pronouns.
pub async fn on_member_update(
    ctx: &serenity::Context,
    before: Option<&Member>,
    after: &Member,
    state: &AppState,
) {
    if after.user.bot || state.config.guild_id != Some(after.guild_id.get()) {
        return;
    }

    let Some(unapproved_role_id) = state.config.approval_unapproved_role_id else {
        return;
    };
    if !after.roles.contains(&RoleId::new(unapproved_role_id)) {
        return;
    }

    if let Some(prev) = before
        && prev.nick == after.nick
    {
        return;
    }

    let re = resolve_pronoun_regex(state, after.guild_id).await;
    if let Some(nick) = after.nick.as_deref()
        && re.is_match(nick)
    {
        info!(user = %after.display_name(), "Member set nickname with pronouns; approving");
        approve_member(ctx, after.guild_id, after.user.id, &after.roles, state).await;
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
                BTN_CUSTOM => {
                    let modal =
                        CreateModal::new(MODAL_CUSTOM, "Set Custom Pronouns").components(vec![
                            CreateActionRow::InputText(
                                CreateInputText::new(
                                    InputTextStyle::Short,
                                    "Your Pronouns",
                                    INPUT_PRONOUNS,
                                )
                                .placeholder("e.g., ze/zir, fae/faer")
                                .required(true)
                                .max_length(20),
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
    // Defer immediately so multi-step REST/DB work never misses Discord's 3-second deadline.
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

    let result = apply_pronouns_and_approve(
        ctx,
        guild_id,
        component.user.id,
        &component.user.name,
        pronouns,
        state,
    )
    .await;
    let reply_text = match result {
        Ok(nick) => format!("Your pronouns have been set to `{pronouns}` (`{nick}`)!"),
        Err(msg) => msg,
    };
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

    let pronouns = modal
        .data
        .components
        .iter()
        .flat_map(|row| row.components.iter())
        .find_map(|comp| match comp {
            ActionRowComponent::InputText(input) if input.custom_id == INPUT_PRONOUNS => {
                input.value.clone()
            }
            _ => None,
        })
        .unwrap_or_default();

    let result = apply_pronouns_and_approve(
        ctx,
        guild_id,
        modal.user.id,
        &modal.user.name,
        &pronouns,
        state,
    )
    .await;
    let reply_text = match result {
        Ok(nick) => format!(
            "Your pronouns have been set to `{}` (`{nick}`)!",
            pronouns.trim()
        ),
        Err(msg) => msg,
    };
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

async fn apply_pronouns_and_approve(
    ctx: &serenity::Context,
    guild_id: GuildId,
    user_id: UserId,
    username: &str,
    pronouns: &str,
    state: &AppState,
) -> Result<String, String> {
    let member = guild_id
        .member(&ctx.http, user_id)
        .await
        .map_err(|_| "Could not load your server profile. Please try again.".to_string())?;

    let re = resolve_pronoun_regex(state, guild_id).await;
    let new_nick = build_pronoun_nickname(username, member.nick.as_deref(), pronouns, &re)?;

    guild_id
        .edit_member(&ctx.http, user_id, EditMember::new().nickname(&new_nick))
        .await
        .map_err(|err| {
            warn!(user_id = user_id.get(), error = %err, "Failed to update member nickname");
            "I don't have permission to update your nickname (for example, if you are the server owner or have a higher role). Please set your nickname manually with pronouns included.".to_string()
        })?;

    approve_member(ctx, guild_id, user_id, &member.roles, state).await;
    Ok(new_nick)
}

async fn approve_member(
    ctx: &serenity::Context,
    guild_id: GuildId,
    user_id: UserId,
    roles: &[RoleId],
    state: &AppState,
) {
    let (Some(unapproved_id), Some(member_id), Some(new_in_town_id)) = (
        state.config.approval_unapproved_role_id,
        state.config.approval_member_role_id,
        state.config.welcome_new_in_town_role_id,
    ) else {
        error!("Approval or Welcome Wagon role IDs are missing from config.");
        return;
    };

    let unapproved_role = RoleId::new(unapproved_id);
    if !roles.contains(&unapproved_role) {
        return;
    }

    // Deduplicate concurrent calls triggered by button handler + `GUILD_MEMBER_UPDATE`.
    {
        let mut in_flight = state.approvals_in_flight.lock().await;
        if !in_flight.insert(user_id.get()) {
            return;
        }
    }

    let result = approve_member_inner(
        ctx,
        guild_id,
        user_id,
        unapproved_role,
        RoleId::new(member_id),
        RoleId::new(new_in_town_id),
        state,
    )
    .await;

    {
        let mut in_flight = state.approvals_in_flight.lock().await;
        in_flight.remove(&user_id.get());
    }

    if let Err(err) = result {
        error!(user_id = user_id.get(), error = %err, "Member approval encountered an error");
    }
}

async fn approve_member_inner(
    ctx: &serenity::Context,
    guild_id: GuildId,
    user_id: UserId,
    unapproved_role: RoleId,
    member_role: RoleId,
    new_in_town_role: RoleId,
    state: &AppState,
) -> anyhow::Result<()> {
    // Re-check fresh member roles to prevent duplicate work after a concurrent approval finished.
    let fresh_member = guild_id.member(&ctx.http, user_id).await?;
    if !fresh_member.roles.contains(&unapproved_role) {
        return Ok(());
    }

    // Add target roles BEFORE removing unapproved role so failures never strand a user roleless.
    ctx.http
        .add_member_role(
            guild_id,
            user_id,
            member_role,
            Some("Pronoun-based approval."),
        )
        .await?;
    if let Err(err) = ctx
        .http
        .add_member_role(
            guild_id,
            user_id,
            new_in_town_role,
            Some("Pronoun-based approval."),
        )
        .await
    {
        warn!(user_id = user_id.get(), error = %err, "Failed to assign New In Town role");
    }

    ctx.http
        .remove_member_role(
            guild_id,
            user_id,
            unapproved_role,
            Some("Pronouns set; member approved."),
        )
        .await?;

    let bot_user_id = ctx.cache.current_user().id.get();
    let _ = db::levels::set_user_approved(&state.pool, user_id.get(), guild_id.get(), true).await;
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id.get(),
        "approve",
        Some(user_id.get()),
        None,
        bot_user_id,
        "Approved via pronoun check",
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

    Ok(())
}

/// Periodically verify approved members still display pronouns, skipping bots, owner, and higher roles.
pub fn spawn_enforce_pronouns_task(ctx: serenity::Context, state: AppState) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(3600));
        interval.tick().await;

        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping hourly pronoun enforcement task");
                    break;
                }
                _ = interval.tick() => {
                    run_pronoun_enforcement_once(&ctx, &state).await;
                }
            }
        }
    });
}

async fn run_pronoun_enforcement_once(ctx: &serenity::Context, state: &AppState) {
    let (Some(guild_id_raw), Some(member_role_raw), Some(unapproved_role_raw)) = (
        state.config.guild_id,
        state.config.approval_member_role_id,
        state.config.approval_unapproved_role_id,
    ) else {
        return;
    };

    let guild_id = GuildId::new(guild_id_raw);
    let member_role = RoleId::new(member_role_raw);
    let unapproved_role = RoleId::new(unapproved_role_raw);
    let bot_user_id = ctx.cache.current_user().id;
    let re = resolve_pronoun_regex(state, guild_id).await;

    let candidates: Option<(String, Vec<(UserId, String)>)> =
        ctx.cache.guild(guild_id).map(|guild| {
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

            let mut flagged = Vec::new();
            for member in guild.members.values() {
                if member.user.bot || member.user.id == guild.owner_id {
                    continue;
                }
                if !member.roles.contains(&member_role) || member.roles.contains(&unapproved_role) {
                    continue;
                }

                let member_top_rank = top_rank(&member.roles);
                if member_top_rank >= bot_top_rank {
                    continue;
                }

                let has_pronouns = member.nick.as_deref().is_some_and(|n| re.is_match(n));
                if !has_pronouns {
                    flagged.push((member.user.id, member.display_name().to_string()));
                }
            }
            (guild.name.clone(), flagged)
        });

    let Some((guild_name, flagged)) = candidates else {
        return;
    };

    if !flagged.is_empty() {
        info!(
            count = flagged.len(),
            "Enforcing pronoun policy on members missing pronouns"
        );
    }

    for (user_id, display_name) in flagged {
        // Add unapproved role BEFORE removing member role so failures never strand a user roleless.
        if let Err(err) = ctx
            .http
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

        if let Err(err) = ctx
            .http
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

        let _ =
            db::levels::set_user_approved(&state.pool, user_id.get(), guild_id.get(), false).await;

        if let Ok(dm) = user_id.create_dm_channel(&ctx.http).await {
            let _ = dm
                .say(
                    &ctx.http,
                    format!(
                        "Hi there! We noticed your nickname on **{guild_name}** no longer includes pronouns.\n\n\
                         To regain access, please head to the waiting room and set them again. Thank you!"
                    ),
                )
                .await;
        }
    }
}

/// Set or update your server pronouns using interactive buttons.
#[poise::command(slash_command, guild_only)]
pub async fn pronouns(ctx: BotContext<'_>) -> Result<(), BotError> {
    let embed = CreateEmbed::new()
        .title("Set Your Pronouns")
        .description(
            "Choose one of the buttons below or click **Custom** to update your server nickname with your pronouns.",
        )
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

/// Post a permanent pronoun-selection panel in the waiting room (Staff only).
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MANAGE_ROLES",
    default_member_permissions = "MANAGE_ROLES",
    rename = "setup-waiting-room"
)]
pub async fn setup_waiting_room(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;

    let target_channel = ctx
        .data()
        .config
        .approval_waiting_room_channel_id
        .map(ChannelId::new)
        .unwrap_or_else(|| ctx.channel_id());

    let guild_name = ctx
        .guild_id()
        .and_then(|gid| ctx.cache().guild(gid).map(|g| g.name.clone()))
        .unwrap_or_else(|| "the server".to_string());

    let embed = CreateEmbed::new()
        .title(format!("Welcome to {guild_name} — Set Your Pronouns"))
        .description(
            "To keep our community welcoming and inclusive, all members display their pronouns in their server nickname.\n\n\
             Click a button below to add or update your pronouns and unlock full server access!",
        )
        .color(Color::BLUE);

    target_channel
        .send_message(
            ctx.http(),
            CreateMessage::new()
                .embed(embed)
                .components(vec![pronoun_buttons_row()]),
        )
        .await?;

    ctx.say(format!(
        "✅ Posted permanent pronoun selection panel in <#{}>.",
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
        let re = Regex::new(crate::config::DEFAULT_PRONOUN_REGEX).unwrap();
        let nick =
            build_pronoun_nickname("evey", Some("Evey (she/her)"), "they/them", &re).unwrap();
        assert_eq!(nick, "Evey (they/them)");
    }

    #[test]
    fn rejects_invalid_format_slashes_only_and_overlong_nicknames() {
        let re = Regex::new(crate::config::DEFAULT_PRONOUN_REGEX).unwrap();
        assert!(build_pronoun_nickname("evey", None, "noslash", &re).is_err());
        assert!(build_pronoun_nickname("evey", None, "///", &re).is_err());
        assert!(build_pronoun_nickname("evey", None, "é/", &re).is_err());

        let long_name = "a".repeat(28);
        assert!(build_pronoun_nickname(&long_name, None, "they/them", &re).is_err());
    }

    #[test]
    fn enforces_custom_pronoun_regex_match() {
        let strict_re = Regex::new(r"\((she/her|he/him|they/them)\)").unwrap();
        assert!(build_pronoun_nickname("evey", None, "she/her", &strict_re).is_ok());
        assert!(build_pronoun_nickname("evey", None, "foo/bar", &strict_re).is_err());
    }
}

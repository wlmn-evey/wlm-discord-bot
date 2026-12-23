//! What happens when a form is sent.

use std::sync::Arc;
use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{GuildId, Interaction, Member, ModalInteraction, Permissions};
use tracing::{error, warn};

use crate::bot::action::ActionCtx;
use crate::bot::{
    announcements, approval, context_menus, flag, levels, moderation, sam, welcome_wagon,
};
use crate::state::AppState;

use super::id::{FormId, PREFIX};
use super::reply::{accept, reply_to, reply_with_typed_text};
use super::{Form, FormResult, Outcome, Submission, lists};

/// How long a form waits for the bot to load the server it is from.
const SERVER_WAIT: Duration = Duration::from_secs(10);

const NOT_RECOGNIZED: &str =
    "This form was opened before the bot was updated, so nothing was saved. Please open it again.";
const STOPPED_PARTWAY: &str = "Something went wrong partway through, so some of this may have been saved. Please check before you try again.";

/// Handles every form opened through [`super::open_from_command`] or [`super::open_from_list`].
/// Returns `false` for anything else.
pub(crate) async fn handle_form_interaction(
    ctx: &serenity::Context,
    interaction: &Interaction,
    state: &AppState,
) -> bool {
    let Interaction::Modal(modal) = interaction else {
        return false;
    };
    if !modal.data.custom_id.starts_with(PREFIX) {
        return false;
    }
    let (http, cache) = (Arc::clone(&ctx.http), Arc::clone(&ctx.cache));
    let (form_state, form) = (state.clone(), modal.clone());
    // Tracked, so that a restart waits for a form that has already been accepted.
    let work =
        state.spawn_tracked(async move { submit_form(&http, &cache, &form_state, &form).await });
    if let Err(err) = work.await {
        error!(custom_id = %modal.data.custom_id, error = %err, "A form stopped partway through");
        reply_with_typed_text(&ctx.http, modal, STOPPED_PARTWAY).await;
    }
    true
}

/// Answers a form that no part of the bot recognizes, such as one opened before an update.
pub async fn answer_unrecognized_form(
    http: &serenity::Http,
    state: &AppState,
    modal: &ModalInteraction,
) {
    if accept(http, state, modal).await {
        warn!(custom_id = %modal.data.custom_id, "Received a form that nothing recognizes");
        reply_with_typed_text(http, modal, NOT_RECOGNIZED).await;
    }
}

/// Does what a form asks for, tells the person how it went, and updates the list it came from.
pub async fn submit_form(
    http: &Arc<serenity::Http>,
    cache: &Arc<serenity::Cache>,
    state: &AppState,
    modal: &ModalInteraction,
) {
    if !accept(http, state, modal).await {
        return;
    }
    let Some(FormId { form, list }) = FormId::parse(&modal.data.custom_id) else {
        warn!(custom_id = %modal.data.custom_id, "Received a form with an ID that can't be read");
        reply_with_typed_text(http, modal, NOT_RECOGNIZED).await;
        return;
    };

    let ctx = ActionCtx::new(http, cache, state, modal.channel_id);
    let Outcome { reply, dealt_with } = run(ctx, form, modal).await;
    let list_is_updated =
        list.is_some_and(|list| lists::form_done(state, list, modal.user.id, dealt_with));
    match reply {
        Ok(message) if list_is_updated => {
            let message = format!("{message}\n-# The view above is up to date, too.");
            reply_to(http, modal, &message).await;
        }
        Ok(message) => reply_to(http, modal, &message).await,
        Err(reason) => reply_with_typed_text(http, modal, &reason).await,
    }
}

async fn run(ctx: ActionCtx<'_>, form: Form, modal: &ModalInteraction) -> Outcome {
    let refused = |reason: String| Outcome::from(FormResult::Err(reason));
    let Some(guild_id) = modal.guild_id else {
        return refused("This form only works in a server, so nothing was saved.".into());
    };
    if let Err(reason) = wait_for_server(ctx.cache(), guild_id).await {
        return refused(reason);
    }
    let Some(actor) = live_sender(ctx, guild_id, modal).await else {
        return refused("Couldn't verify your permissions, so nothing was saved.".into());
    };
    let access = Access::needed_for(&form);
    if !access.held_by(ctx, guild_id, &actor).await {
        return refused(format!(
            "Your {} changed, so nothing was saved.",
            access.name()
        ));
    }

    let form_sent = Submission {
        ctx,
        guild_id,
        actor: &actor,
        modal,
    };
    match form {
        Form::Warn { user } => moderation::submit_warn(form_sent, user).await.into(),
        Form::WarnMessage {
            author,
            channel,
            message,
            attachments,
        } => context_menus::submit_warn_message(form_sent, author, channel, message, attachments)
            .await
            .into(),
        Form::Note { user } => moderation::submit_note(form_sent, user).await.into(),
        Form::Timeout { user } => moderation::submit_timeout(form_sent, user).await.into(),
        Form::Untimeout { user } => moderation::submit_untimeout(form_sent, user).await.into(),
        Form::Kick { user } => moderation::submit_kick(form_sent, user).await.into(),
        Form::Ban { user, minutes } => moderation::submit_ban(form_sent, user, minutes)
            .await
            .into(),
        Form::Flag { kind, channel } => flag::submit_flag(form_sent, kind, channel).await.into(),
        Form::ProfileEdit { version } => announcements::submit_profile_edit(form_sent, &version)
            .await
            .into(),
        Form::ProfileClear { version } => announcements::submit_profile_clear(form_sent, &version)
            .await
            .into(),
        Form::XpReset { user } => levels::submit_xp_reset(form_sent, user).await.into(),
        Form::XpExclusions => levels::submit_xp_exclusions(form_sent).await.into(),
        Form::SkipList => sam::submit_skip_list(form_sent).await.into(),
        Form::Approve { user } => approval::submit_quick_approve(form_sent, user).await.into(),
        Form::Graduate => welcome_wagon::submit_quick_graduate(form_sent).await.into(),
        Form::WelcomeQueue => welcome_wagon::submit_queue_action(form_sent).await.into(),
        Form::Resolve { flag_id } => moderation::submit_resolve(form_sent, flag_id).await.into(),
    }
}

/// Waits until the bot has loaded a server. Just after a restart it hasn't yet, and then nobody's
/// permissions can be checked.
pub(crate) async fn wait_for_server(
    cache: &serenity::Cache,
    guild_id: GuildId,
) -> Result<(), String> {
    let loaded = async {
        while cache.guild(guild_id).is_none() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    tokio::time::timeout(SERVER_WAIT, loaded)
        .await
        .map_err(|_| {
            "The bot has only just started and isn't ready yet, so nothing was saved. Please try again in a minute.".into()
        })
}

/// The person who sent the form, with the roles they have now. Discord includes them with the form.
async fn live_sender(
    ctx: ActionCtx<'_>,
    guild_id: GuildId,
    modal: &ModalInteraction,
) -> Option<Member> {
    match modal.member.as_deref() {
        Some(member) if member.user.id == modal.user.id && member.guild_id == guild_id => {
            Some(member.clone())
        }
        _ => ctx.live_member(guild_id, modal.user.id).await.ok(),
    }
}

/// What someone needs to be allowed to send a form.
///
/// This is only the first check. Whether they may do it to this person, or in this channel, is up
/// to the action itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    Moderator,
    TimeOutMembers,
    KickMembers,
    BanMembers,
    Administrator,
    WelcomeHost,
    AnyMember,
}

impl Access {
    fn needed_for(form: &Form) -> Self {
        match form {
            Form::Warn { .. }
            | Form::WarnMessage { .. }
            | Form::Note { .. }
            | Form::Resolve { .. }
            | Form::Approve { .. } => Self::Moderator,
            Form::Timeout { .. } | Form::Untimeout { .. } => Self::TimeOutMembers,
            Form::Kick { .. } => Self::KickMembers,
            Form::Ban { .. } => Self::BanMembers,
            Form::XpReset { .. } | Form::XpExclusions | Form::SkipList => Self::Administrator,
            Form::Graduate | Form::WelcomeQueue => Self::WelcomeHost,
            Form::Flag { .. } | Form::ProfileEdit { .. } | Form::ProfileClear { .. } => {
                Self::AnyMember
            }
        }
    }

    async fn held_by(self, ctx: ActionCtx<'_>, guild_id: GuildId, member: &Member) -> bool {
        let (cache, state) = (ctx.cache(), ctx.data());
        match self {
            Self::Moderator => {
                let gcfg = state.guild_config(guild_id.get()).await;
                moderation::member_is_staff_moderator(cache, guild_id, member, state, &gcfg)
            }
            Self::TimeOutMembers => moderation::member_can_timeout(cache, guild_id, member),
            Self::KickMembers => moderation::member_has_guild_perm(
                cache,
                guild_id,
                member,
                Permissions::KICK_MEMBERS,
            ),
            Self::BanMembers => {
                moderation::member_has_guild_perm(cache, guild_id, member, Permissions::BAN_MEMBERS)
            }
            Self::Administrator => sam::member_is_admin_or_owner(cache, guild_id, member, state),
            Self::WelcomeHost => {
                let gcfg = state.guild_config(guild_id.get()).await;
                welcome_wagon::member_has_welcome_wagon_permission_with_config(
                    cache, guild_id, member, state, &gcfg,
                )
            }
            Self::AnyMember => true,
        }
    }

    /// Fits in "Your ... changed, so nothing was saved."
    fn name(self) -> &'static str {
        match self {
            Self::Moderator => "moderator permissions",
            Self::TimeOutMembers => "permission to time people out",
            Self::KickMembers => "permission to kick people",
            Self::BanMembers => "permission to ban people",
            Self::Administrator => "administrator permissions",
            Self::WelcomeHost => "Welcome Wagon permissions",
            Self::AnyMember => "membership",
        }
    }
}

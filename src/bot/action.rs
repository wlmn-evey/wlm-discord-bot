//! What an action needs from Discord and the app, whoever or whatever started it.

use std::sync::Arc;

use poise::serenity_prelude as serenity;
use serenity::{GenericChannelId, GuildId, User, UserId};

use crate::bot::BotContext;
use crate::state::AppState;

/// The parts of a request that staff and member actions use: the Discord connection, the member
/// cache, the app's state, and the channel the request came from.
///
/// The same action can be started by a slash command that is still running, or by a form that was
/// sent long after its command ended. Taking an `ActionCtx` instead of a [`BotContext`] lets one
/// function serve both.
///
/// Who is acting is deliberately not in here. Actions take the live `Member` as a separate
/// argument, so each one shows whose permissions it checks.
#[derive(Clone, Copy)]
pub struct ActionCtx<'a> {
    http: &'a Arc<serenity::Http>,
    cache: &'a Arc<serenity::Cache>,
    state: &'a AppState,
    channel_id: GenericChannelId,
}

impl<'a> ActionCtx<'a> {
    pub fn new(
        http: &'a Arc<serenity::Http>,
        cache: &'a Arc<serenity::Cache>,
        state: &'a AppState,
        channel_id: GenericChannelId,
    ) -> Self {
        Self {
            http,
            cache,
            state,
            channel_id,
        }
    }

    /// Start an action from a slash command. `state` is the caller's `ctx.data()`, which the
    /// caller has to keep alive for as long as the action runs.
    pub fn from_command(ctx: BotContext<'a>, state: &'a AppState) -> Self {
        let discord = ctx.serenity_context();
        Self::new(&discord.http, &discord.cache, state, ctx.channel_id())
    }

    pub fn http(self) -> &'a serenity::Http {
        self.http
    }

    pub fn cache(self) -> &'a serenity::Cache {
        self.cache
    }

    /// An owned connection and cache, for work that carries on in the background.
    pub fn handles(self) -> (Arc<serenity::Http>, Arc<serenity::Cache>) {
        (Arc::clone(self.http), Arc::clone(self.cache))
    }

    pub fn data(self) -> &'a AppState {
        self.state
    }

    /// The channel the command was used in or the form was sent from.
    pub fn channel_id(self) -> GenericChannelId {
        self.channel_id
    }

    pub fn bot_id(self) -> UserId {
        self.cache.current_user().id
    }

    /// Looks someone up by their ID, whether or not they are still in the server.
    pub async fn find_user(self, guild_id: GuildId, user_id: UserId) -> Option<User> {
        let member = self.cache.guild(guild_id).and_then(|guild| {
            guild
                .members
                .get(&user_id)
                .map(|member| member.user.clone())
        });
        match member {
            Some(user) => Some(user),
            None => self.http.get_user(user_id).await.ok(),
        }
    }
}

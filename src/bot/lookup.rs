//! Looking people and channels up on Discord again, because a lot can change between the moment a
//! form is opened and the moment it is sent.

use poise::serenity_prelude as serenity;
use serenity::{
    Channel, ChannelId, GenericChannelId, Guild, GuildChannel, GuildId, GuildThread, Member, UserId,
};
use tracing::warn;

use super::action::ActionCtx;
use super::retry::{is_not_found, until_clear_answer};

/// Why there is no member to work with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoMember {
    NotInServer,
    /// Discord didn't say, so they may well be in the server.
    Unknown,
}

/// What to tell whoever asked.
impl From<NoMember> for String {
    fn from(why: NoMember) -> Self {
        match why {
            NoMember::NotInServer => "That person isn't in the server anymore.",
            NoMember::Unknown => {
                "Couldn't look that person up on Discord right now. Please try again in a moment."
            }
        }
        .into()
    }
}

/// A channel or thread in a server.
pub struct Place {
    /// For a thread this is the channel it is in, because that is where its permissions are set.
    pub channel: GuildChannel,
    pub thread: Option<GuildThread>,
}

/// Why there is no channel or thread to work with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoPlace {
    Deleted,
    OtherServer,
    /// Discord didn't say, for example because the bot isn't allowed to see it.
    Unknown,
}

impl ActionCtx<'_> {
    /// Looks up a member of the server, with the roles they have right now.
    pub async fn live_member(self, guild_id: GuildId, user_id: UserId) -> Result<Member, NoMember> {
        until_clear_answer(|| guild_id.member(self.http(), user_id))
            .await
            .map_err(|err| {
                if is_not_found(&err) {
                    return NoMember::NotInServer;
                }
                warn!(user_id = user_id.get(), error = %err, "Failed to look up a member");
                NoMember::Unknown
            })
    }

    /// Looks up a channel or thread, and makes sure that it is in this server.
    ///
    /// This asks Discord at most once, so a command can use it before it opens a form.
    pub async fn find_place(
        self,
        guild_id: GuildId,
        id: GenericChannelId,
    ) -> Result<Place, NoPlace> {
        let known = self
            .cache()
            .guild(guild_id)
            .and_then(|guild| known_place(&guild, id));
        if let Some(place) = known {
            return Ok(place);
        }
        // The bot doesn't keep track of some of them, such as archived threads.
        let found = self.http().get_channel(id).await.map_err(|err| {
            if is_not_found(&err) {
                return NoPlace::Deleted;
            }
            warn!(channel_id = id.get(), error = %err, "Failed to look up a channel");
            NoPlace::Unknown
        })?;
        match found {
            Channel::GuildViewable(channel) if channel.base.guild_id == guild_id => Ok(Place {
                channel,
                thread: None,
            }),
            Channel::GuildThread(thread) if thread.base.guild_id == guild_id => self
                .cache()
                .guild(guild_id)
                .and_then(|guild| place_of_thread(&guild, &thread))
                .ok_or(NoPlace::Unknown),
            _ => Err(NoPlace::OtherServer),
        }
    }
}

fn known_place(guild: &Guild, id: GenericChannelId) -> Option<Place> {
    let channel = guild.viewable_channels.get(&ChannelId::new(id.get()));
    if let Some(channel) = channel {
        return Some(Place {
            channel: channel.clone(),
            thread: None,
        });
    }
    let thread = guild.threads.iter().find(|t| t.id.get() == id.get())?;
    place_of_thread(guild, thread)
}

fn place_of_thread(guild: &Guild, thread: &GuildThread) -> Option<Place> {
    Some(Place {
        channel: guild.viewable_channels.get(&thread.parent_id)?.clone(),
        thread: Some(thread.clone()),
    })
}

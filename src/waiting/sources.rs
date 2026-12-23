//! Where the waiting work comes from.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use poise::serenity_prelude as serenity;
use regex::Regex;
use serenity::{ChannelId, Guild, GuildId, GuildRef, Member, RoleId, ThreadId, UserId};
use sqlx::PgPool;

use crate::bot::approval::{
    WaitingRule, extract_existing_pronouns, member_joined_at_utc, resolve_pronoun_config,
    strip_existing_pronouns,
};
use crate::bot::moderation::{check_may_overrule, check_member_hierarchy_in_guild};
use crate::bot::welcome_wagon::load_welcome_queue;
use crate::db::guilds::ResolvedGuildConfig;
use crate::db::waiting::{self, PendingAppeal, PendingPost};
use crate::db::{activity, ask_mod, channel_locks, graduations, privacy};
use crate::serde_snowflake::{from_db_id, parse_stored_time as time, truncate_chars};
use crate::state::{AppState, DiscordHandle};

use super::{Item, Job, Kind, Person, Place, Viewer, WhoCan, Why};

/// A privacy request can wait until this long before its deadline.
const PRIVACY_REMINDER: Duration = Duration::days(3);

/// How much of an announcement is quoted.
const QUOTE_CHARS: usize = 80;

/// How long a channel gets to open by itself once its time is up. The bot looks every minute.
const UNLOCK_TIME: Duration = Duration::minutes(5);

pub(super) struct Found {
    /// `None` if nothing is known.
    pub(super) items: Option<Vec<Item>>,
    /// Why there may be more. Empty if this is everything.
    pub(super) gaps: Vec<Why>,
}

impl Found {
    fn all(items: impl Iterator<Item = Item>) -> Self {
        Self {
            items: Some(items.collect()),
            gaps: Vec::new(),
        }
    }

    fn nothing() -> Self {
        Self::all(std::iter::empty())
    }

    pub(super) fn unknown(why: Why) -> Self {
        Self {
            items: None,
            gaps: vec![why],
        }
    }
}

/// Finds the work for one person, at one moment.
pub(super) struct Desk<'a> {
    pub(super) now: DateTime<Utc>,
    state: &'a AppState,
    guild_id: GuildId,
    viewer: Viewer,
    discord: Option<DiscordHandle>,
    /// How this server writes pronouns in a nickname.
    pronouns: Regex,
}

impl<'a> Desk<'a> {
    pub(super) async fn open(state: &'a AppState, guild_id: GuildId, viewer: Viewer) -> Self {
        let (pronouns, _) = resolve_pronoun_config(state, guild_id).await;
        Self {
            now: Utc::now(),
            state,
            guild_id,
            viewer,
            discord: state.discord_handle().await,
            pronouns,
        }
    }

    pub(super) async fn find(&self, kind: Kind) -> anyhow::Result<Found> {
        let (pool, gid) = (self.pool(), self.guild_id.get());
        match kind {
            Kind::Flag => self.flags().await,
            Kind::AskMod => self.inquiries().await,
            Kind::Appeal => self.appeals().await,
            Kind::WelcomeHelp => self.calls_for_help().await,
            Kind::Announcement => self.failed_announcements().await,
            Kind::PrivacyRequest => self.privacy_requests().await,
            Kind::WaitingRoom => self.waiting_room().await,
            Kind::Newcomer => self.newcomers().await,
            Kind::Question => {
                let posts = waiting::pending_questions(pool, gid).await?;
                Ok(self.posts(posts, |title, person| Job::Question { title, person }))
            }
            Kind::Answer => {
                let posts = waiting::pending_answers(pool, gid).await?;
                Ok(self.posts(posts, |question, person| Job::Answer { question, person }))
            }
            Kind::Suggestion => {
                let posts = waiting::pending_suggestions(pool, gid).await?;
                Ok(self.posts(posts, |title, person| Job::Suggestion { title, person }))
            }
            Kind::AutomodSuggestion => self.automod_suggestions().await,
            Kind::Graduation => self.graduations().await,
            Kind::Lock => self.locks().await,
        }
    }

    async fn flags(&self) -> anyhow::Result<Found> {
        let rows = waiting::open_channel_flags(self.pool(), self.guild_id.get()).await?;
        Ok(Found::all(rows.into_iter().map(|row| {
            let job = Job::Flag {
                red: row.severity == "red",
                channel: row.channel_id.and_then(|id| self.place(id)),
                raised_by: self.person(row.raised_by),
            };
            Item::new(job, row.id, time(&row.raised_at))
        })))
    }

    async fn inquiries(&self) -> anyhow::Result<Found> {
        let rows = ask_mod::inquiries_awaiting_staff(self.pool(), self.guild_id.get()).await?;
        Ok(Found::all(rows.into_iter().map(|row| {
            let job = Job::AskMod {
                person: self.person(row.author_id),
            };
            let item = Item::new(job, row.id, time(&row.waiting_since));
            self.taken_by(row.claimed_by, item)
        })))
    }

    async fn appeals(&self) -> anyhow::Result<Found> {
        let rows = waiting::pending_appeals(self.pool(), self.guild_id.get()).await?;
        Ok(Found::all(rows.into_iter().map(|row| {
            let who_can = self.who_decides(&row);
            let job = Job::Appeal {
                person: row.appellant_id.and_then(|id| self.person(id)),
                action: row.action,
                case_id: row.case_id,
            };
            Item {
                due: time(&row.decide_by),
                who_can,
                ..Item::new(job, row.id, time(&row.sent_at))
            }
        })))
    }

    /// Nobody decides about their own penalty, about one they gave, or about someone who ranks
    /// above them. And whoever could turn an appeal down but never accept it can't really decide.
    /// It's all checked again when someone decides; this is so they don't try in vain.
    fn who_decides(&self, appeal: &PendingAppeal) -> WhoCan {
        let user = |id: i64| from_db_id(id).map(|id| UserId::new(id.get()));
        let Some(me) = self.viewer.user_id else {
            return WhoCan::You;
        };
        let appellant = appeal.appellant_id.and_then(user);
        let issuer = user(appeal.moderator_id);
        if [appellant, issuer].contains(&Some(me)) {
            return WhoCan::AnotherModerator;
        }
        let Some(server) = self.server() else {
            return WhoCan::You;
        };
        // Someone the bot doesn't see has left, unless it doesn't know everyone yet.
        let knows_everyone = self.state.has_whole_member_list(self.guild_id.get());
        let is_known = |id: UserId| knows_everyone || server.members.get(&id).is_some();
        if !is_known(me) {
            return WhoCan::You;
        }
        let member = |id: Option<UserId>| id.and_then(|id| server.members.get(&id));
        let owners = &self.state.config.bot_owner_ids;
        let ranks_above_appellant = member(appellant).is_none_or(|appellant| {
            check_member_hierarchy_in_guild(&server, me, appellant, owners).is_ok()
        });
        let may_accept = issuer.is_some_and(|issuer| !is_known(issuer))
            || check_may_overrule(&server, me, appeal.moderator_id, member(issuer), owners).is_ok();
        if ranks_above_appellant && may_accept {
            WhoCan::You
        } else {
            WhoCan::AnotherModerator
        }
    }

    async fn calls_for_help(&self) -> anyhow::Result<Found> {
        let settings = self.settings().await?;
        let queue = load_welcome_queue(self.state, &settings).await?;
        let asked = queue.into_values().filter(|row| row.status == "escalated");
        Ok(Found::all(asked.map(|row| {
            let job = Job::WelcomeHelp {
                person: self.person(row.user_id),
                asked_by: row.escalated_by.and_then(|id| self.person(id)),
            };
            Item::new(job, row.user_id, row.escalated_at.as_deref().and_then(time))
        })))
    }

    async fn failed_announcements(&self) -> anyhow::Result<Found> {
        let rows = waiting::failed_announcements(self.pool(), self.guild_id.get()).await?;
        Ok(Found::all(rows.into_iter().map(|row| {
            let job = Job::Announcement {
                channel: self.place(row.channel_id),
                starts_with: truncate_chars(row.content.trim(), QUOTE_CHARS),
            };
            Item::new(job, row.id, time(&row.scheduled_at))
        })))
    }

    async fn privacy_requests(&self) -> anyhow::Result<Found> {
        let rows = waiting::open_privacy_requests(self.pool(), self.guild_id.get()).await?;
        Ok(Found::all(rows.into_iter().map(|row| {
            let since = time(&row.sent_at);
            let due = since.map(privacy::answer_by);
            let job = Job::PrivacyRequest {
                request: row.request_type,
            };
            Item {
                due,
                now: due.is_none_or(|due| due - self.now <= PRIVACY_REMINDER),
                ..Item::new(job, row.id, since)
            }
        })))
    }

    async fn waiting_room(&self) -> anyhow::Result<Found> {
        let rule = WaitingRule::load(self.state, self.guild_id).await?;
        if !rule.settings().approval_enabled {
            return Ok(Found::nothing());
        }
        let who_can = if self.viewer.can.can_moderate() {
            WhoCan::You
        } else {
            WhoCan::AModerator
        };
        let items = self.members(|server, member| {
            rule.check(server, member).ok()?;
            let job = Job::WaitingRoom {
                person: self.describe(member),
            };
            Some(Item {
                who_can,
                ..Item::new(job, member.user.id, member_joined_at_utc(member))
            })
        });
        Ok(Found {
            items,
            gaps: self.gaps(rule.settings().approval_ready()),
        })
    }

    async fn newcomers(&self) -> anyhow::Result<Found> {
        let settings = self.settings().await?;
        if !settings.welcome_wagon_enabled {
            return Ok(Found::nothing());
        }
        let mut queue = load_welcome_queue(self.state, &settings).await?;
        queue.retain(|_, row| matches!(row.status.as_str(), "pending" | "claimed"));

        let (pool, gid) = (self.pool(), self.guild_id.get());
        let messages = activity::get_message_counts(pool, gid, queue.keys()).await?;
        let items = queue
            .into_iter()
            .filter_map(|(id, row)| {
                let job = Job::Newcomer {
                    person: self.person(row.user_id)?,
                    messages: messages.get(&id).copied().unwrap_or(0),
                };
                let item = Item::new(job, id, time(&row.approved_at));
                Some(self.taken_by(row.claimed_by, item))
            })
            .collect();
        Ok(Found {
            items: Some(items),
            gaps: self.gaps(settings.welcome_wagon_ready()),
        })
    }

    fn posts(&self, posts: Vec<PendingPost>, job: impl Fn(String, Option<Person>) -> Job) -> Found {
        Found::all(posts.into_iter().map(|post| {
            let person = post
                .show_author_name
                .then(|| self.person(post.author_id))
                .flatten();
            Item {
                now: false,
                ..Item::new(job(post.title, person), post.id, time(&post.sent_at))
            }
        }))
    }

    async fn automod_suggestions(&self) -> anyhow::Result<Found> {
        let rows = waiting::pending_automod_suggestions(self.pool(), self.guild_id.get()).await?;
        Ok(Found::all(rows.into_iter().map(|row| {
            let job = Job::AutomodSuggestion {
                person: self.person(row.proposed_by),
                rule: row.rule,
            };
            Item {
                now: false,
                ..Item::new(job, row.id, Some(row.sent_at))
            }
        })))
    }

    /// Someone whose graduation is already on its way isn't waiting for anyone.
    async fn graduations(&self) -> anyhow::Result<Found> {
        let settings = self.settings().await?;
        if !settings.welcome_wagon_enabled {
            return Ok(Found::nothing());
        }
        let Some(newcomer_role) = settings.welcome_new_in_town_role_id.map(RoleId::new) else {
            return Ok(Found::unknown(Why::NotSetUp));
        };
        let newcomers = self.members(|_, member| {
            let is_newcomer = !member.user.bot() && member.roles.contains(&newcomer_role);
            is_newcomer.then(|| {
                let joined = member_joined_at_utc(member);
                (member.user.id.get(), (self.describe(member), joined))
            })
        });
        let Some(newcomers) = newcomers else {
            return Ok(Found::unknown(Why::Connecting));
        };
        let newcomers: HashMap<u64, (Person, Option<DateTime<Utc>>)> =
            newcomers.into_iter().collect();
        let (pool, gid) = (self.pool(), self.guild_id.get());
        let messages = activity::get_message_counts(pool, gid, newcomers.keys()).await?;
        let on_their_way = graduations::people_on_their_way(pool, gid).await?;
        let items = newcomers
            .into_iter()
            .filter_map(|(id, (person, joined))| {
                let messages = messages.get(&id).copied().unwrap_or(0);
                let is_ready = messages >= settings.welcome_graduation_threshold
                    && !on_their_way.contains(&id);
                is_ready.then(|| Item {
                    now: false,
                    ..Item::new(Job::Graduation { person, messages }, id, joined)
                })
            })
            .collect();
        Ok(Found {
            items: Some(items),
            gaps: self.gaps(settings.welcome_wagon_ready()),
        })
    }

    /// Channels with an end time open by themselves, so those only count if that didn't work.
    async fn locks(&self) -> anyhow::Result<Found> {
        let rows = channel_locks::list_locked_channels(self.pool(), self.guild_id.get()).await?;
        let stuck = rows.into_iter().filter(|row| {
            let opens_at = row.unlock_at.as_deref().and_then(time);
            opens_at.is_none_or(|opens_at| opens_at + UNLOCK_TIME <= self.now)
        });
        Ok(Found::all(stuck.map(|row| {
            let job = Job::Lock {
                channel: self.place(row.channel_id),
                locked_by: self.person(row.locked_by),
            };
            Item {
                now: false,
                ..Item::new(job, row.channel_id, time(&row.locked_at))
            }
        })))
    }

    /// Once someone has taken it on, the others can leave it to them.
    fn taken_by(&self, holder: Option<i64>, item: Item) -> Item {
        let holder = holder.and_then(from_db_id).map(|id| UserId::new(id.get()));
        Item {
            now: item.now && holder.is_none_or(|holder| Some(holder) == self.viewer.user_id),
            held_by: holder.and_then(|holder| self.person(holder.get() as i64)),
            ..item
        }
    }

    async fn settings(&self) -> sqlx::Result<Arc<ResolvedGuildConfig>> {
        self.state.try_guild_config(self.guild_id.get()).await
    }

    /// Goes through everyone the bot knows in the server. `None` if it isn't connected to it.
    fn members<T>(&self, pick: impl Fn(&Guild, &Member) -> Option<T>) -> Option<Vec<T>> {
        let server = self.server()?;
        let members = server.members.iter();
        Some(members.filter_map(|member| pick(&server, member)).collect())
    }

    /// Why people may be missing, for a part of the bot that finds them in the server.
    fn gaps(&self, is_set_up: bool) -> Vec<Why> {
        // Discord sends the member list in pieces after the bot has started.
        let knows_everyone =
            self.server().is_some() && self.state.has_whole_member_list(self.guild_id.get());
        let missing = (!knows_everyone).then_some(Why::Connecting);
        let unset = (!is_set_up).then_some(Why::NotSetUp);
        missing.into_iter().chain(unset).collect()
    }

    fn person(&self, id: i64) -> Option<Person> {
        let id = from_db_id(id)?;
        let known = self.server().and_then(|server| {
            let member = server.members.get(&UserId::new(id.get()))?;
            Some(self.describe(member))
        });
        Some(known.unwrap_or_else(|| Person {
            id: id.to_string(),
            name: None,
            pronouns: None,
            avatar_url: None,
        }))
    }

    fn describe(&self, member: &Member) -> Person {
        let nickname = member.display_name();
        Person {
            id: member.user.id.to_string(),
            name: Some(strip_existing_pronouns(nickname, &self.pronouns)),
            pronouns: extract_existing_pronouns(nickname, &self.pronouns),
            avatar_url: Some(member.face()),
        }
    }

    fn place(&self, id: i64) -> Option<Place> {
        let id = from_db_id(id)?.get();
        let name = self.server().and_then(|server| {
            let channel = server.viewable_channels.get(&ChannelId::new(id));
            let thread = server.threads.get(&ThreadId::new(id));
            channel
                .map(|channel| channel.base.name.to_string())
                .or_else(|| thread.map(|thread| thread.base.name.to_string()))
        });
        Some(Place {
            id: id.to_string(),
            name,
        })
    }

    /// The bot's own copy of the server, if it's connected to it. Hold only one at a time, and
    /// never while waiting for something else: until it's dropped, the bot can't take in news from
    /// Discord.
    fn server(&self) -> Option<GuildRef<'_>> {
        self.discord.as_ref()?.cache.guild(self.guild_id)
    }

    fn pool(&self) -> &PgPool {
        &self.state.pool
    }
}

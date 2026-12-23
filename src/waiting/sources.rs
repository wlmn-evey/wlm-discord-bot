//! Where the waiting work comes from.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::Context as _;
use chrono::{DateTime, Duration, Utc};
use poise::serenity_prelude as serenity;
use regex::Regex;
use serenity::{ChannelId, Guild, GuildId, GuildRef, Member, RoleId, ThreadId, UserId};
use sqlx::PgPool;

use crate::bot::approval::{
    WaitingRule, extract_existing_pronouns, member_joined_at_utc, resolve_pronoun_config,
    strip_existing_pronouns,
};
use crate::bot::moderation::check_member_hierarchy_in_guild;
use crate::bot::welcome_wagon::add_unlisted_newcomers;
use crate::db::guilds::ResolvedGuildConfig;
use crate::db::onboarding::welcome_queue::{self, WelcomeQueueItemRow};
use crate::db::waiting::{self, PendingAppeal, PendingPost};
use crate::db::{activity, ask_mod, automod, channel_locks, graduations, privacy};
use crate::serde_snowflake::{from_db_id, parse_stored_time as time, truncate_chars};
use crate::state::{AppState, DiscordHandle};

use super::{Item, Job, Kind, Person, Place, Viewer, WhoCan};

/// A privacy request can wait until this long before its deadline.
const PRIVACY_REMINDER: Duration = Duration::days(3);

/// How much of an announcement is quoted.
const QUOTE_CHARS: usize = 80;

pub(super) struct Found {
    pub(super) items: Vec<Item>,
    /// False as long as the bot doesn't know everyone in the server yet.
    pub(super) is_everything: bool,
}

impl Found {
    fn all(items: impl Iterator<Item = Item>) -> Self {
        Self {
            items: items.collect(),
            is_everything: true,
        }
    }

    fn nothing() -> Self {
        Self::all(std::iter::empty())
    }
}

/// Finds the work for one person, at one moment.
pub(super) struct Desk<'a> {
    pub(super) now: DateTime<Utc>,
    state: &'a AppState,
    guild_id: GuildId,
    viewer: Viewer,
    settings: Arc<ResolvedGuildConfig>,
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
            settings: state.guild_config(guild_id.get()).await,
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
    /// above them. It's checked again when someone decides; this is so they don't try in vain.
    fn who_decides(&self, appeal: &PendingAppeal) -> WhoCan {
        let Some(me) = self.viewer.user_id else {
            return WhoCan::You;
        };
        let is_involved = [appeal.appellant_id, Some(appeal.moderator_id)]
            .into_iter()
            .flatten()
            .filter_map(from_db_id)
            .any(|id| id.get() == me.get());
        let is_outranked = self.server().is_ok_and(|server| {
            let appellant = appeal
                .appellant_id
                .and_then(from_db_id)
                .and_then(|id| server.members.get(&UserId::new(id.get())));
            let owners = &self.state.config.bot_owner_ids;
            appellant.is_some_and(|member| {
                check_member_hierarchy_in_guild(&server, me, member, owners).is_err()
            })
        });
        if is_involved || is_outranked {
            WhoCan::AnotherModerator
        } else {
            WhoCan::You
        }
    }

    async fn calls_for_help(&self) -> anyhow::Result<Found> {
        let rows =
            welcome_queue::list_welcome_queue(self.pool(), self.guild_id.get(), false).await?;
        let asked = rows.into_iter().filter(|row| row.status == "escalated");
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
        if !self.settings.approval_ready() {
            return Ok(Found::nothing());
        }
        let who_can = if self.viewer.can.can_moderate() {
            WhoCan::You
        } else {
            WhoCan::AModerator
        };
        let rule = WaitingRule::load(self.state, self.guild_id).await;
        let items = self.members(|server, member| {
            rule.check(server, member).ok()?;
            let job = Job::WaitingRoom {
                person: self.describe(member),
            };
            Some(Item {
                who_can,
                ..Item::new(job, member.user.id, member_joined_at_utc(member))
            })
        })?;
        Ok(Found {
            items,
            is_everything: self.knows_everyone(),
        })
    }

    async fn newcomers(&self) -> anyhow::Result<Found> {
        let Some(newcomer_role) = self.newcomer_role() else {
            return Ok(Found::nothing());
        };
        let (pool, gid) = (self.pool(), self.guild_id.get());
        let mut queue: HashMap<u64, WelcomeQueueItemRow> =
            welcome_queue::list_welcome_queue(pool, gid, false)
                .await?
                .into_iter()
                .filter_map(|row| Some((from_db_id(row.user_id)?.get(), row)))
                .collect();
        if let Ok(server) = self.server() {
            add_unlisted_newcomers(&mut queue, &server, newcomer_role);
        }
        queue.retain(|_, row| matches!(row.status.as_str(), "pending" | "claimed"));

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
            items,
            is_everything: self.knows_everyone(),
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
        let rows =
            automod::list_proposals(self.pool(), self.guild_id.get(), Some("pending")).await?;
        Ok(Found::all(rows.into_iter().map(|row| {
            let job = Job::AutomodSuggestion {
                person: self.person(row.proposed_by),
                rule: row.target_rule_name,
            };
            Item {
                now: false,
                ..Item::new(job, row.id, Some(row.created_at))
            }
        })))
    }

    /// Someone whose graduation is already on its way isn't waiting for anyone.
    async fn graduations(&self) -> anyhow::Result<Found> {
        let Some(newcomer_role) = self.newcomer_role() else {
            return Ok(Found::nothing());
        };
        let newcomers: HashMap<u64, (Person, Option<DateTime<Utc>>)> = self
            .members(|_, member| {
                let is_newcomer = !member.user.bot() && member.roles.contains(&newcomer_role);
                is_newcomer.then(|| {
                    let joined = member_joined_at_utc(member);
                    (member.user.id.get(), (self.describe(member), joined))
                })
            })?
            .into_iter()
            .collect();
        let (pool, gid) = (self.pool(), self.guild_id.get());
        let messages = activity::get_message_counts(pool, gid, newcomers.keys()).await?;
        let on_its_way: HashSet<u64> = graduations::list_pending_graduations(pool, gid)
            .await?
            .into_iter()
            .filter_map(|row| Some(from_db_id(row.user_id)?.get()))
            .collect();
        let items = newcomers
            .into_iter()
            .filter_map(|(id, (person, joined))| {
                let messages = messages.get(&id).copied().unwrap_or(0);
                let is_ready = messages >= self.settings.welcome_graduation_threshold
                    && !on_its_way.contains(&id);
                is_ready.then(|| Item {
                    now: false,
                    ..Item::new(Job::Graduation { person, messages }, id, joined)
                })
            })
            .collect();
        Ok(Found {
            items,
            is_everything: self.knows_everyone(),
        })
    }

    /// Channels with an end time open by themselves, so those only count once that time has passed.
    async fn locks(&self) -> anyhow::Result<Found> {
        let rows = channel_locks::list_locked_channels(self.pool(), self.guild_id.get()).await?;
        let stuck = rows.into_iter().filter(|row| {
            let opens_at = row.unlock_at.as_deref().and_then(time);
            opens_at.is_none_or(|opens_at| opens_at <= self.now)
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

    /// Nothing if the welcome team's part of the bot is switched off or not set up.
    fn newcomer_role(&self) -> Option<RoleId> {
        self.settings
            .welcome_wagon_ready()
            .then_some(self.settings.welcome_new_in_town_role_id)
            .flatten()
            .map(RoleId::new)
    }

    /// Goes through everyone the bot knows in the server.
    fn members<T>(&self, pick: impl Fn(&Guild, &Member) -> Option<T>) -> anyhow::Result<Vec<T>> {
        let server = self.server()?;
        let members = server.members.iter();
        Ok(members.filter_map(|member| pick(&server, member)).collect())
    }

    /// Discord sends the member list in pieces after the bot has started.
    fn knows_everyone(&self) -> bool {
        self.server().is_ok() && self.state.has_whole_member_list(self.guild_id.get())
    }

    fn person(&self, id: i64) -> Option<Person> {
        let id = from_db_id(id)?;
        let known = self.server().ok().and_then(|server| {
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
        let name = self.server().ok().and_then(|server| {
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

    /// The bot's own copy of the server. Hold only one at a time, and never while waiting for
    /// something else: until it's dropped, the bot can't take in news from Discord.
    fn server(&self) -> anyhow::Result<GuildRef<'_>> {
        self.discord
            .as_ref()
            .and_then(|discord| discord.cache.guild(self.guild_id))
            .context("the bot isn't connected to this server right now")
    }

    fn pool(&self) -> &PgPool {
        &self.state.pool
    }
}

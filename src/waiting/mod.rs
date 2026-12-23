//! Everything that is waiting for someone on the team. The website and the bot share this one list,
//! so they can't disagree about what is waiting or who can do it.

use chrono::{DateTime, Utc};
use serde::Serialize;
use serenity::model::id::{GuildId, UserId};
use tracing::warn;

use crate::api::auth::StaffCapabilities;
use crate::state::AppState;

mod sources;

use sources::{Desk, Found};

/// How many of each kind are listed one by one.
const ITEMS_PER_KIND: usize = 20;

/// The kinds of work, in the order to deal with them: first the single jobs that someone is waiting
/// for, then the people who are arriving, then everything that can wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Flag,
    AskMod,
    Appeal,
    WelcomeHelp,
    Announcement,
    PrivacyRequest,
    WaitingRoom,
    Newcomer,
    Question,
    Answer,
    Suggestion,
    AutomodSuggestion,
    Graduation,
    Lock,
}

const KINDS: [Kind; 14] = [
    Kind::Flag,
    Kind::AskMod,
    Kind::Appeal,
    Kind::WelcomeHelp,
    Kind::Announcement,
    Kind::PrivacyRequest,
    Kind::WaitingRoom,
    Kind::Newcomer,
    Kind::Question,
    Kind::Answer,
    Kind::Suggestion,
    Kind::AutomodSuggestion,
    Kind::Graduation,
    Kind::Lock,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Team {
    Moderators,
    WelcomeHosts,
    Admins,
}

impl Kind {
    /// Whose work it is.
    fn team(self) -> Team {
        match self {
            Self::Flag
            | Self::AskMod
            | Self::Appeal
            | Self::WelcomeHelp
            | Self::WaitingRoom
            | Self::Question
            | Self::Answer
            | Self::Suggestion
            | Self::Lock => Team::Moderators,
            Self::Newcomer | Self::Graduation => Team::WelcomeHosts,
            Self::Announcement | Self::PrivacyRequest | Self::AutomodSuggestion => Team::Admins,
        }
    }
}

/// Who is looking at the list.
#[derive(Debug, Clone, Copy)]
pub struct Viewer {
    /// Nothing for the local sign-in, which has no Discord account.
    pub user_id: Option<UserId>,
    pub can: StaffCapabilities,
}

impl Viewer {
    fn is_in(self, team: Team) -> bool {
        match team {
            Team::Moderators => self.can.can_moderate(),
            Team::WelcomeHosts => self.can.can_manage_welcome_wagon(),
            Team::Admins => self.can.can_admin(),
        }
    }

    /// People see their own team's work. Welcome hosts also see who is waiting to be let in: they
    /// can't let anyone in, but they are asked to help people arrive.
    fn sees(self, kind: Kind) -> bool {
        self.is_in(kind.team()) || (kind == Kind::WaitingRoom && self.is_in(Team::WelcomeHosts))
    }
}

#[derive(Debug, Serialize)]
pub struct WaitingList {
    pub guild_id: String,
    pub checked_at: DateTime<Utc>,
    /// Every kind this person sees, also when there is nothing of it, but not if nothing is known.
    pub kinds: Vec<Summary>,
    /// The most urgent ones of each kind, the most urgent of all first.
    pub items: Vec<Item>,
    /// What couldn't be checked, or not all of it. As long as something is in here, nobody may be
    /// told that nothing is waiting.
    pub incomplete: Vec<Gap>,
}

/// Work of this kind may be missing from the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Gap {
    pub kind: Kind,
    pub why: Why,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// The bot isn't connected to the server, or doesn't know everyone in it yet.
    Connecting,
    /// This part of the bot is switched on, but a role or channel it needs isn't set.
    NotSetUp,
    /// Something went wrong.
    Failed,
}

#[derive(Debug, Serialize)]
pub struct Summary {
    pub kind: Kind,
    pub total: usize,
    /// How many of them can't wait.
    pub now: usize,
    pub oldest: Option<DateTime<Utc>>,
    pub next_due: Option<DateTime<Utc>>,
    pub who_can: WhoCan,
}

impl Summary {
    fn of(kind: Kind, items: &[Item]) -> Self {
        Self {
            kind,
            total: items.len(),
            now: items.iter().filter(|item| item.now).count(),
            oldest: items.iter().filter_map(|item| item.since).min(),
            next_due: items.iter().filter_map(|item| item.due).min(),
            who_can: items
                .iter()
                .map(|item| item.who_can)
                .min()
                .unwrap_or(WhoCan::You),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Item {
    #[serde(flatten)]
    pub job: Job,
    /// The number of the flag, the appeal and so on, or the ID of the person or channel.
    pub id: String,
    pub since: Option<DateTime<Utc>>,
    pub due: Option<DateTime<Utc>>,
    /// False when it can wait, or when someone else is already on it.
    pub now: bool,
    pub held_by: Option<Person>,
    pub who_can: WhoCan,
}

impl Item {
    fn new(job: Job, id: impl ToString, since: Option<DateTime<Utc>>) -> Self {
        Self {
            job,
            id: id.to_string(),
            since,
            due: None,
            now: true,
            held_by: None,
            who_can: WhoCan::You,
        }
    }

    /// Sorts by what this person can do, then by what can't wait, then by the longest wait or the
    /// nearest deadline. A flag is about a conversation that is going on, so red flags come first
    /// there, and then the newest.
    fn urgency(&self) -> impl Ord + use<> {
        let when = self
            .due
            .or(self.since)
            .map_or(i64::MAX, |time| time.timestamp());
        let (is_calmer, when) = match self.job {
            Job::Flag { red, .. } => (!red, -when),
            _ => (false, when),
        };
        (
            self.who_can != WhoCan::You,
            !self.now,
            is_calmer,
            when,
            self.id.clone(),
        )
    }
}

/// What has to be done. Everything here may be shown to whoever sees the list.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Job {
    Flag {
        red: bool,
        channel: Option<Place>,
        raised_by: Option<Person>,
    },
    AskMod {
        person: Option<Person>,
    },
    Appeal {
        person: Option<Person>,
        action: String,
        case_id: i64,
    },
    WelcomeHelp {
        person: Option<Person>,
        asked_by: Option<Person>,
    },
    Announcement {
        channel: Option<Place>,
        starts_with: String,
    },
    /// Who asked is left out on purpose: the page behind it checks who may know.
    PrivacyRequest {
        request: String,
    },
    WaitingRoom {
        person: Person,
    },
    Newcomer {
        person: Person,
        messages: i64,
    },
    /// Without a person if they asked for their name to be left out.
    Question {
        title: String,
        person: Option<Person>,
    },
    Answer {
        question: String,
        person: Option<Person>,
    },
    Suggestion {
        title: String,
        person: Option<Person>,
    },
    AutomodSuggestion {
        person: Option<Person>,
        /// The rule to change, or nothing for a new one.
        rule: Option<String>,
    },
    Graduation {
        person: Person,
        messages: i64,
    },
    Lock {
        channel: Option<Place>,
        locked_by: Option<Person>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WhoCan {
    You,
    AModerator,
    /// This person may not decide about it themself, for example because it was their own decision.
    AnotherModerator,
}

#[derive(Debug, Clone, Serialize)]
pub struct Person {
    pub id: String,
    /// Missing when the bot doesn't see them in the server.
    pub name: Option<String>,
    pub pronouns: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Place {
    pub id: String,
    /// Missing when the channel was deleted, or the bot can't see it.
    pub name: Option<String>,
}

pub async fn load(state: &AppState, guild_id: GuildId, viewer: Viewer) -> WaitingList {
    let desk = Desk::open(state, guild_id, viewer).await;
    let mut list = WaitingList {
        guild_id: guild_id.to_string(),
        checked_at: desk.now,
        kinds: Vec::new(),
        items: Vec::new(),
        incomplete: Vec::new(),
    };
    for kind in KINDS.into_iter().filter(|&kind| viewer.sees(kind)) {
        let found = desk.find(kind).await.unwrap_or_else(|err| {
            warn!(guild_id = guild_id.get(), ?kind, error = %err, "Couldn't check what is waiting");
            Found::unknown(Why::Failed)
        });
        let gaps = found.gaps.into_iter();
        list.incomplete.extend(gaps.map(|why| Gap { kind, why }));
        let Some(mut items) = found.items else {
            continue;
        };
        list.kinds.push(Summary::of(kind, &items));
        items.sort_by_cached_key(Item::urgency);
        items.truncate(ITEMS_PER_KIND);
        list.items.append(&mut items);
    }
    // Keeps the order of the kinds, and the order inside each kind.
    list.items
        .sort_by_key(|item| (item.who_can != WhoCan::You, !item.now));
    list
}

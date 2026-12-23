//! What a form is for, written into the form's ID.

use std::fmt;

use poise::serenity_prelude as serenity;
use serenity::{GenericChannelId, MessageId, UserId};

use crate::db::moderation_cases::MAX_TEMP_BAN_MINUTES;
use crate::db::warnings::FlagType;
use crate::serde_snowflake::parse_snowflake;

use super::lists::OpenList;

/// Every ID written here starts with this, which is how a form is recognized when it comes back.
pub(super) const PREFIX: &str = "form:";

/// A form, and whatever it has to remember until it is sent.
///
/// Discord sends back the form's ID and the answers, and nothing else. So this holds what the
/// answers don't say, such as who a warning is for. It arrives from outside like any other input:
/// an action still has to check everything it finds here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Form {
    Warn {
        user: UserId,
    },
    WarnMessage {
        author: UserId,
        channel: GenericChannelId,
        message: MessageId,
        attachments: u8,
    },
    Note {
        user: UserId,
    },
    Timeout {
        user: UserId,
    },
    Untimeout {
        user: UserId,
    },
    Kick {
        user: UserId,
    },
    Ban {
        user: UserId,
        /// How long the ban lasts. `None` is a ban with no end.
        minutes: Option<i64>,
    },
    Flag {
        kind: FlagType,
        channel: GenericChannelId,
    },
    ProfileEdit {
        /// Which saved version of the profile the form was filled in from.
        version: String,
    },
    ProfileClear {
        version: String,
    },
    XpReset {
        user: UserId,
    },
    XpExclusions,
    SkipList,
    Approve {
        user: UserId,
    },
    Graduate,
    WelcomeQueue,
    Resolve {
        flag_id: i64,
    },
}

impl Form {
    /// The ID to give this form. `list` is the list it was opened from, if there is one, so that
    /// the list can be updated when the form is done.
    pub(crate) fn id(self, list: Option<&OpenList>) -> String {
        FormId {
            form: self,
            list: list.map(OpenList::id),
        }
        .to_string()
    }
}

/// A form's ID, written as `form:<kind>[:<details>][~<list>]`. Discord allows 100 characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FormId {
    pub(super) form: Form,
    pub(super) list: Option<u64>,
}

impl fmt::Display for FormId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(PREFIX)?;
        match &self.form {
            Form::Warn { user } => write!(f, "warn:{user}"),
            Form::WarnMessage {
                author,
                channel,
                message,
                attachments,
            } => write!(f, "warn-msg:{author}:{channel}:{message}:{attachments}"),
            Form::Note { user } => write!(f, "note:{user}"),
            Form::Timeout { user } => write!(f, "timeout:{user}"),
            Form::Untimeout { user } => write!(f, "untimeout:{user}"),
            Form::Kick { user } => write!(f, "kick:{user}"),
            Form::Ban {
                user,
                minutes: None,
            } => write!(f, "ban:{user}"),
            Form::Ban {
                user,
                minutes: Some(minutes),
            } => write!(f, "ban:{user}:{minutes}"),
            Form::Flag { kind, channel } => write!(f, "flag:{}:{channel}", kind.as_str()),
            Form::ProfileEdit { version } => write!(f, "profile-edit:{version}"),
            Form::ProfileClear { version } => write!(f, "profile-clear:{version}"),
            Form::XpReset { user } => write!(f, "xp-reset:{user}"),
            Form::XpExclusions => f.write_str("xp-exclusions"),
            Form::SkipList => f.write_str("skip-list"),
            Form::Approve { user } => write!(f, "approve:{user}"),
            Form::Graduate => f.write_str("graduate"),
            Form::WelcomeQueue => f.write_str("welcome-queue"),
            Form::Resolve { flag_id } => write!(f, "resolve:{flag_id}"),
        }?;
        match self.list {
            Some(list) => write!(f, "~{list}"),
            None => Ok(()),
        }
    }
}

impl FormId {
    /// Reads an ID back. It is only accepted if writing it out again gives exactly the same text,
    /// so there is one way to write each form and no room for anything extra.
    pub(super) fn parse(raw: &str) -> Option<Self> {
        let body = raw.strip_prefix(PREFIX)?;
        let (body, list) = match body.split_once('~') {
            Some((body, list)) => (body, Some(discord_id(list)?)),
            None => (body, None),
        };
        let parts: Vec<&str> = body.split(':').collect();
        let form = match parts.as_slice() {
            ["warn", user] => Form::Warn {
                user: discord_id(user)?,
            },
            ["warn-msg", author, channel, message, attachments] => Form::WarnMessage {
                author: discord_id(author)?,
                channel: discord_id(channel)?,
                message: discord_id(message)?,
                attachments: attachments.parse().ok()?,
            },
            ["note", user] => Form::Note {
                user: discord_id(user)?,
            },
            ["timeout", user] => Form::Timeout {
                user: discord_id(user)?,
            },
            ["untimeout", user] => Form::Untimeout {
                user: discord_id(user)?,
            },
            ["kick", user] => Form::Kick {
                user: discord_id(user)?,
            },
            ["ban", user] => Form::Ban {
                user: discord_id(user)?,
                minutes: None,
            },
            ["ban", user, minutes] => Form::Ban {
                user: discord_id(user)?,
                minutes: Some(
                    minutes
                        .parse()
                        .ok()
                        .filter(|m| (1..=MAX_TEMP_BAN_MINUTES).contains(m))?,
                ),
            },
            ["flag", kind, channel] => Form::Flag {
                kind: [FlagType::Yellow, FlagType::Red]
                    .into_iter()
                    .find(|flag| flag.as_str() == *kind)?,
                channel: discord_id(channel)?,
            },
            ["profile-edit", version] => Form::ProfileEdit {
                version: (*version).to_string(),
            },
            ["profile-clear", version] => Form::ProfileClear {
                version: (*version).to_string(),
            },
            ["xp-reset", user] => Form::XpReset {
                user: discord_id(user)?,
            },
            ["xp-exclusions"] => Form::XpExclusions,
            ["skip-list"] => Form::SkipList,
            ["approve", user] => Form::Approve {
                user: discord_id(user)?,
            },
            ["graduate"] => Form::Graduate,
            ["welcome-queue"] => Form::WelcomeQueue,
            ["resolve", flag_id] => Form::Resolve {
                flag_id: flag_id.parse().ok()?,
            },
            _ => return None,
        };
        let id = Self { form, list };
        (id.to_string() == raw).then_some(id)
    }
}

fn discord_id<T: From<u64>>(raw: &str) -> Option<T> {
    parse_snowflake(raw).ok().map(|id| T::from(id.get()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The largest ID Discord can hand out that still fits the database.
    const LARGEST: u64 = i64::MAX as u64;

    /// One of every form, filled with the longest details it can carry.
    fn every_form() -> Vec<Form> {
        let user = UserId::new(LARGEST);
        let channel = GenericChannelId::new(LARGEST);
        let version = "f".repeat(64);
        vec![
            Form::Warn { user },
            Form::WarnMessage {
                author: user,
                channel,
                message: MessageId::new(LARGEST),
                attachments: u8::MAX,
            },
            Form::Note { user },
            Form::Timeout { user },
            Form::Untimeout { user },
            Form::Kick { user },
            Form::Ban {
                user,
                minutes: None,
            },
            Form::Ban {
                user,
                minutes: Some(MAX_TEMP_BAN_MINUTES),
            },
            Form::Flag {
                kind: FlagType::Yellow,
                channel,
            },
            Form::Flag {
                kind: FlagType::Red,
                channel,
            },
            Form::ProfileEdit {
                version: version.clone(),
            },
            Form::ProfileClear { version },
            Form::XpReset { user },
            Form::XpExclusions,
            Form::SkipList,
            Form::Approve { user },
            Form::Graduate,
            Form::WelcomeQueue,
            Form::Resolve { flag_id: i64::MAX },
        ]
    }

    #[test]
    fn every_form_reads_back_as_itself() {
        for form in every_form() {
            for list in [None, Some(LARGEST)] {
                let id = FormId {
                    form: form.clone(),
                    list,
                };
                assert_eq!(FormId::parse(&id.to_string()), Some(id));
            }
        }
    }

    #[test]
    fn every_id_fits_discords_limit() {
        for form in every_form() {
            // These two are only opened by a command, so they never carry a list.
            let list = match form {
                Form::WarnMessage { .. } | Form::ProfileEdit { .. } | Form::ProfileClear { .. } => {
                    None
                }
                _ => Some(LARGEST),
            };
            let id = FormId { form, list }.to_string();
            assert!(id.len() <= 100, "{id} has {} characters", id.len());
        }
    }

    #[test]
    fn anything_not_written_here_is_refused() {
        for raw in [
            "",
            "form:",
            "form:unknown:1",
            "warn:1",
            "ctx_warn_modal_123",
            "form:warn",
            "form:warn:",
            "form:warn:0",
            "form:warn:01",
            "form:warn:+1",
            "form:warn: 1",
            "form:warn:1 ",
            "form:warn:-1",
            "form:warn:abc",
            "form:warn:1:2",
            "form:warn:1~",
            "form:warn:1~0",
            "form:warn:1~2~3",
            "form:warn:18446744073709551615",
            "form:warn:9223372036854775808",
            "form:warn-msg:1:2:3",
            "form:warn-msg:1:2:3:256",
            "form:warn-msg:1:2:3:-1",
            "form:ban:1:0",
            "form:ban:1:-5",
            "form:ban:1:525601",
            "form:ban:1:",
            "form:flag:green:1",
            "form:flag:RED:1",
            "form:resolve:",
            "form:resolve:007",
            "form:graduate:1",
            "form:profile-edit",
        ] {
            assert_eq!(FormId::parse(raw), None, "{raw:?} should be refused");
        }
    }
}

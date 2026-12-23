//! What members are told in private about a penalty, or about their appeal against one.
//!
//! Someone who is timed out can't use commands, and someone who was kicked or banned isn't in the
//! server anymore. So every message about a penalty leads to the website, where all of them can
//! appeal and read the answer.

use poise::serenity_prelude as serenity;
use serenity::{Color, CreateButton, CreateContainerComponent, GuildId, UserId};

use crate::bot::automod::humanize_mod_action;
use crate::bot::server_name;
use crate::bot::ui::{button_row, container, divider, safe_v2_text, send_private_card, text};
use crate::config::AppConfig;
use crate::db::moderation_cases::{
    APPEAL_WINDOW_HOURS, AppealResult, AppealRow, PenaltyNow, penalty_name,
};
use crate::db::privacy::build_privacy_rights_pointer;
use crate::db::warnings::FlagType;
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::mod_log::resolve_dm_privacy_url;

type Part = CreateContainerComponent<'static>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Penalty {
    Warning(FlagType),
    /// `until` is a Unix time, here and below.
    Timeout {
        length: String,
        until: i64,
    },
    /// Also for a ban that is lifted right away and only deletes messages: they can come back.
    Kick,
    /// `until` is set if the ban ends by itself.
    Ban {
        until: Option<i64>,
    },
}

/// Tells a member about a penalty they got.
#[derive(Debug)]
pub struct PenaltyNotice<'a> {
    pub guild_id: GuildId,
    pub penalty: Penalty,
    pub reason: &'a str,
    /// `None` if the penalty couldn't be written down. Then there is nothing to appeal.
    pub case_id: Option<i64>,
}

impl PenaltyNotice<'_> {
    /// Sends it. `false` if the member doesn't take private messages from the bot.
    pub async fn send(&self, http: &serenity::Http, state: &AppState, member: UserId) -> bool {
        let server = server_name(state, self.guild_id).await;
        let mut parts = self.parts(&server, &state.config);
        if !matches!(self.penalty, Penalty::Warning(_)) {
            parts.extend(data_rights(state, self.guild_id).await);
        }
        send_private_card(http, member, container(self.color(), parts)).await
    }

    fn color(&self) -> Color {
        match self.penalty {
            Penalty::Warning(FlagType::Yellow) => Color::from_rgb(250, 204, 21),
            Penalty::Warning(FlagType::Red) => Color::RED,
            Penalty::Timeout { .. } => Color::ORANGE,
            Penalty::Kick => Color::DARK_ORANGE,
            Penalty::Ban { .. } => Color::DARK_RED,
        }
    }

    fn parts(&self, server: &str, config: &AppConfig) -> Vec<Part> {
        let what = match &self.penalty {
            Penalty::Warning(FlagType::Yellow) => format!(
                "## 🟨 Yellow Warning from {server}\nThe staff team in **{server}** sent you a gentle warning."
            ),
            Penalty::Warning(FlagType::Red) => format!(
                "## 🚨 Red Warning from {server}\nThe staff team in **{server}** sent you a serious warning."
            ),
            Penalty::Timeout { length, until } => format!(
                "## 🔇 Timeout Notice from {server}\nYou've been timed out in **{server}** for **{length}** (ends <t:{until}:R>). After that, you can chat and join voice again."
            ),
            Penalty::Kick => {
                format!("## 👢 Removed from {server}\nYou've been kicked from **{server}**.")
            }
            Penalty::Ban { until: None } => {
                format!("## 🔨 Banned from {server}\nYou've been banned from **{server}**.")
            }
            Penalty::Ban { until: Some(until) } => format!(
                "## 🔨 Banned from {server}\nYou've been banned from **{server}** until <t:{until}:F> (<t:{until}:R>)."
            ),
        };
        let mut parts = vec![
            text(what),
            divider(),
            text(safe_v2_text(&format!("**Reason**\n{}", self.reason), 1_500)),
        ];
        parts.extend(how_to_appeal(config, self.guild_id, self.case_id));
        parts
    }
}

/// The end of every message about a penalty.
pub fn how_to_appeal(config: &AppConfig, guild_id: GuildId, case_id: Option<i64>) -> Vec<Part> {
    let number = case_id.map(|case_id| text(format!("**Case ID:** `#{case_id}`")));
    let page = case_id.and_then(|case_id| {
        config.website_page(&format!("/appeals?guild_id={guild_id}&case={case_id}"))
    });
    let how = match page {
        Some(page) => vec![
            text(
                "**Think this was a mistake?**\nYou can appeal on our website, even if you can't write in the server. A moderator who wasn't involved decides, and you'll find the answer there.",
            ),
            button_row(vec![
                CreateButton::new_link(page).label("Appeal on the Website"),
            ]),
        ],
        None => vec![text(
            "-# If you think this was a mistake, contact the server's moderators.",
        )],
    };
    number.into_iter().chain(how).collect()
}

/// Tells a member how their appeal ended.
#[derive(Debug)]
pub struct AppealNotice<'a> {
    pub appeal: &'a AppealRow,
    /// What became of the penalty, if the appeal was accepted.
    pub penalty: Option<PenaltyNow>,
}

impl AppealNotice<'_> {
    /// Sends it. `false` if the member doesn't take private messages from the bot, or if their data
    /// was erased.
    pub async fn send(&self, http: &serenity::Http, state: &AppState) -> bool {
        let Some(member) = from_db_id(self.appeal.appellant_id) else {
            return false;
        };
        let member = UserId::new(member.get());
        let guild_id = GuildId::new(self.appeal.guild_id as u64);
        let server = server_name(state, guild_id).await;
        let mut parts = self.parts(&server, &state.config);
        parts.extend(data_rights(state, guild_id).await);
        let (color, _) = look_of(self.appeal.result());
        send_private_card(http, member, container(color, parts)).await
    }

    /// The same in a few words for the team.
    pub fn for_staff(&self, told: bool) -> String {
        format!(
            "Appeal #{}: {} ({})",
            self.appeal.id,
            self.appeal.result().label(),
            if told { "DM sent" } else { "Couldn't DM" }
        )
    }

    fn parts(&self, server: &str, config: &AppConfig) -> Vec<Part> {
        let appeal = self.appeal;
        let result = appeal.result();
        let (_, emoji) = look_of(result);
        let mut parts = vec![
            text(format!(
                "## {emoji} Your Appeal in {server}: {}\n{}",
                result.label(),
                what_it_means(result, &appeal.action, self.penalty)
            )),
            divider(),
            text(format!(
                "**About:** {} (Case #{})",
                humanize_mod_action(&appeal.action),
                appeal.case_id
            )),
        ];
        if let Some(why) = appeal.why() {
            parts.push(text(safe_v2_text(&format!("**Why**\n{why}"), 1_500)));
        }
        parts.push(text(
            "-# If you still have questions, contact the server's moderators.",
        ));
        let page = config.website_page(&format!("/appeals?guild_id={}", appeal.guild_id));
        parts.extend(
            page.map(|page| {
                button_row(vec![CreateButton::new_link(page).label("See Your Appeals")])
            }),
        );
        parts
    }
}

/// The color and the picture that go with a result. The words always say it too.
pub(crate) fn look_of(result: AppealResult) -> (Color, &'static str) {
    match result {
        AppealResult::Waiting => (Color::BLURPLE, "📩"),
        AppealResult::TurnedDown => (Color::ORANGE, "📋"),
        AppealResult::RanOut => (Color::ORANGE, "⏱️"),
        AppealResult::PartlyAccepted => (Color::GOLD, "⚖️"),
        AppealResult::Accepted => (Color::DARK_GREEN, "✅"),
        AppealResult::Withdrawn => (Color::BLURPLE, "📋"),
    }
}

/// What a result means for the member, in a sentence or two.
fn what_it_means(result: AppealResult, action: &str, penalty: Option<PenaltyNow>) -> String {
    let name = penalty_name(action);
    match result {
        AppealResult::Waiting => "A moderator still has to decide.".to_string(),
        AppealResult::TurnedDown => format!("The {name} stands."),
        AppealResult::RanOut => format!(
            "Nobody decided about it within {APPEAL_WINDOW_HOURS} hours, so the {name} stands."
        ),
        AppealResult::PartlyAccepted => format!(
            "A moderator agreed with part of it, and explains below what changes. The {name} stays on your record."
        ),
        AppealResult::Withdrawn => "It was closed without a decision.".to_string(),
        AppealResult::Accepted => {
            let now = match penalty {
                Some(PenaltyNow::Lifted) if name == "ban" => {
                    " It was lifted, so you can join the server again.".to_string()
                }
                Some(PenaltyNow::Lifted) => " It was lifted.".to_string(),
                Some(PenaltyNow::HadEnded) => " It had already ended.".to_string(),
                Some(PenaltyNow::NewerPenalty) => {
                    format!(" You got another {name} after it, and that one still applies.")
                }
                Some(PenaltyNow::NotLifted) => {
                    " It hasn't been lifted on Discord, though. If you have questions about that, contact the server's moderators.".to_string()
                }
                Some(PenaltyNow::Unknown) => {
                    " We couldn't check whether it still applies on Discord. If it does, contact the server's moderators.".to_string()
                }
                Some(PenaltyNow::NotOnDiscord) | None => String::new(),
            };
            format!("The {name} doesn't count against you anymore.{now}")
        }
    }
}

/// Where someone can ask for their data or have it erased, if the server has a page for it.
pub async fn data_rights(state: &AppState, guild_id: GuildId) -> Vec<Part> {
    let page = resolve_dm_privacy_url(state, guild_id.get()).await;
    match build_privacy_rights_pointer(page.as_deref()) {
        Some(pointer) => vec![divider(), text(safe_v2_text(&pointer, 600))],
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn config(website: &str) -> AppConfig {
        AppConfig::from_map(&HashMap::from([(
            "DASHBOARD_ORIGIN".to_string(),
            website.to_string(),
        )]))
    }

    fn shown(parts: &[Part]) -> String {
        serde_json::to_string(parts).unwrap()
    }

    fn every_penalty() -> [Penalty; 6] {
        [
            Penalty::Warning(FlagType::Yellow),
            Penalty::Warning(FlagType::Red),
            Penalty::Timeout {
                length: "2 hours".to_string(),
                until: 1_800_000_000,
            },
            Penalty::Kick,
            Penalty::Ban { until: None },
            Penalty::Ban {
                until: Some(1_800_000_000),
            },
        ]
    }

    fn notice(penalty: Penalty, case_id: Option<i64>) -> PenaltyNotice<'static> {
        PenaltyNotice {
            guild_id: GuildId::new(700),
            penalty,
            reason: "Spam in the lounge",
            case_id,
        }
    }

    #[test]
    fn every_penalty_leads_to_the_appeal_for_its_case() {
        let config = config("https://bot.example.org");
        for penalty in every_penalty() {
            let shown = shown(&notice(penalty, Some(42)).parts("Northwind", &config));
            assert!(
                shown.contains("https://bot.example.org/appeals?guild_id=700&case=42"),
                "{shown}"
            );
            assert!(shown.contains("Spam in the lounge"), "{shown}");
            // Someone who is timed out or not in the server can't use a command.
            assert!(!shown.contains("`/"), "{shown}");
            assert!(!shown.contains(['—', '–']), "{shown}");
        }
    }

    #[test]
    fn without_a_public_website_or_a_case_members_are_sent_to_the_moderators() {
        for (website, case_id) in [
            ("http://localhost:5173", Some(42)),
            ("https://bot.example.org", None),
        ] {
            for penalty in every_penalty() {
                let shown = shown(&notice(penalty, case_id).parts("Northwind", &config(website)));
                assert!(shown.contains("contact the server's moderators"), "{shown}");
                assert!(!shown.contains("http"), "{shown}");
            }
        }
    }

    #[test]
    fn a_ban_says_when_it_ends() {
        let shown = shown(
            &notice(
                Penalty::Ban {
                    until: Some(1_800_000_000),
                },
                None,
            )
            .parts("Northwind", &config("")),
        );
        assert!(shown.contains("until <t:1800000000:F>"), "{shown}");
    }

    #[test]
    fn an_accepted_appeal_says_what_became_of_the_penalty() {
        let says =
            |action: &str, penalty| what_it_means(AppealResult::Accepted, action, Some(penalty));
        assert_eq!(
            says("timeout", PenaltyNow::Lifted),
            "The timeout doesn't count against you anymore. It was lifted."
        );
        assert_eq!(
            says("tempban", PenaltyNow::Lifted),
            "The ban doesn't count against you anymore. It was lifted, so you can join the server again."
        );
        assert_eq!(
            says("ban", PenaltyNow::HadEnded),
            "The ban doesn't count against you anymore. It had already ended."
        );
        assert_eq!(
            says("timeout", PenaltyNow::NewerPenalty),
            "The timeout doesn't count against you anymore. You got another timeout after it, and that one still applies."
        );
        assert_eq!(
            says("ban", PenaltyNow::NotLifted),
            "The ban doesn't count against you anymore. It hasn't been lifted on Discord, though. If you have questions about that, contact the server's moderators."
        );
        assert_eq!(
            says("ban", PenaltyNow::Unknown),
            "The ban doesn't count against you anymore. We couldn't check whether it still applies on Discord. If it does, contact the server's moderators."
        );
        assert_eq!(
            says("warn_red", PenaltyNow::NotOnDiscord),
            "The warning doesn't count against you anymore."
        );
    }

    #[test]
    fn a_penalty_stands_unless_the_appeal_was_accepted() {
        assert_eq!(
            what_it_means(AppealResult::TurnedDown, "softban", None),
            "The kick stands."
        );
        assert_eq!(
            what_it_means(AppealResult::RanOut, "timeout", None),
            "Nobody decided about it within 72 hours, so the timeout stands."
        );
        let partly = what_it_means(AppealResult::PartlyAccepted, "timeout", None);
        assert!(partly.contains("stays on your record"), "{partly}");
    }
}

use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, CreateButton, CreateComponent, CreateModal, CreateSelectMenu,
    CreateSelectMenuKind, CreateSelectMenuOption, InputTextStyle,
};

use crate::bot::forms::{Form, OpenList};
use crate::bot::ui::{
    button_row, container, divider, modal_checkbox, modal_note, modal_select_menu,
    modal_text_input, pagination_row, safe_v2_text, select_row, text, unicode_emoji,
};
use crate::serde_snowflake::truncate_chars;

pub(super) const NEW_MEMBERS_PER_PAGE: usize = 12;
pub(super) const FIELD_GRAD_USERS: &str = "ww_grad_users";
pub(super) const FIELD_GRAD_ANNOUNCE: &str = "ww_grad_announce";
pub(super) const FIELD_GRAD_DM: &str = "ww_grad_dm";
pub(super) const FIELD_GRAD_NOTE: &str = "ww_grad_note";
pub(super) const FIELD_QUEUE_USER: &str = "ww_queue_user";
pub(super) const FIELD_QUEUE_ACTION: &str = "ww_queue_action";
pub(super) const FIELD_QUEUE_NOTE: &str = "ww_queue_note";

#[derive(Clone)]
pub(super) struct NewMemberEntry {
    pub uid: u64,
    pub name: String,
    pub msg_count: i64,
    pub joined: Option<i64>,
    pub last_active: Option<i64>,
    pub queue_status: String,
    pub claimed_by: Option<u64>,
    pub falling_off: bool,
    /// Their graduation is already on its way.
    pub graduating: bool,
}

impl NewMemberEntry {
    /// They have written enough to graduate, and someone still has to see to it.
    pub fn is_ready(&self, threshold: i64) -> bool {
        self.msg_count >= threshold && !self.graduating
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum NewMemberSort {
    MostActive,
    NewestJoins,
    LongestWaiting,
}

impl NewMemberSort {
    pub fn key(self) -> &'static str {
        match self {
            Self::MostActive => "most_active",
            Self::NewestJoins => "newest",
            Self::LongestWaiting => "oldest",
        }
    }

    pub fn from_key(key: &str) -> Self {
        match key {
            "newest" => Self::NewestJoins,
            "oldest" => Self::LongestWaiting,
            _ => Self::MostActive,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::MostActive => "Most Active",
            Self::NewestJoins => "Newest Joins",
            Self::LongestWaiting => "Longest Waiting",
        }
    }

    pub fn sort_entries(self, entries: &mut [NewMemberEntry]) {
        match self {
            Self::MostActive => entries.sort_by(|a, b| {
                b.msg_count
                    .cmp(&a.msg_count)
                    .then_with(|| b.last_active.cmp(&a.last_active))
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            }),
            Self::NewestJoins => entries.sort_by(|a, b| {
                b.joined
                    .unwrap_or(0)
                    .cmp(&a.joined.unwrap_or(0))
                    .then_with(|| b.msg_count.cmp(&a.msg_count))
            }),
            Self::LongestWaiting => entries.sort_by(|a, b| {
                a.joined
                    .unwrap_or(i64::MAX)
                    .cmp(&b.joined.unwrap_or(i64::MAX))
                    .then_with(|| b.msg_count.cmp(&a.msg_count))
            }),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct NewMembersControls<'a> {
    pub sort_id: &'a str,
    pub toggle_id: &'a str,
    pub grad_id: &'a str,
    pub queue_id: &'a str,
    pub prev_id: &'a str,
    pub ind_id: &'a str,
    pub next_id: &'a str,
}

pub(super) fn parse_iso_unix(raw: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.timestamp())
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S")
                .ok()
                .map(|dt| dt.and_utc().timestamp())
        })
}

pub(super) fn render_newmembers_card<'a>(
    all_members: &[NewMemberEntry],
    threshold: i64,
    ready_only: bool,
    sort: NewMemberSort,
    page: usize,
    newcomer_role_label: &str,
    controls: Option<NewMembersControls<'_>>,
) -> (Vec<CreateComponent<'a>>, usize, usize, Vec<NewMemberEntry>) {
    let total_all = all_members.len();
    let ready_count = all_members.iter().filter(|m| m.is_ready(threshold)).count();
    let filtered: Vec<&NewMemberEntry> = all_members
        .iter()
        .filter(|m| !ready_only || m.is_ready(threshold))
        .collect();

    let total_pages = filtered.len().div_ceil(NEW_MEMBERS_PER_PAGE).max(1);
    let current_page = page.clamp(1, total_pages);
    let start = (current_page - 1) * NEW_MEMBERS_PER_PAGE;
    let slice = &filtered[start.min(filtered.len())..];
    let page_items: Vec<NewMemberEntry> = slice
        .iter()
        .take(NEW_MEMBERS_PER_PAGE)
        .map(|m| (*m).clone())
        .collect();

    let body = if page_items.is_empty() {
        if ready_only {
            let msg_word = if threshold == 1 {
                "message"
            } else {
                "messages"
            };
            format!(
                "Nobody with the **{newcomer_role_label}** role is ready to graduate right now. It takes **{threshold} {msg_word}**."
            )
        } else {
            format!("Nobody has the **{newcomer_role_label}** role right now.")
        }
    } else {
        let joined = page_items
            .iter()
            .map(|m| {
                let badge = if m.is_ready(threshold) { "✅ " } else { "" };
                let queue_tag = match m.queue_status.as_str() {
                    "escalated" => " · 🚨 Escalated".to_string(),
                    "engaged" => " · 💚 Engaged".to_string(),
                    "claimed" => match m.claimed_by {
                        Some(cid) => format!(" · 🙋 Claimed by <@{cid}>"),
                        None => " · 🙋 Claimed".to_string(),
                    },
                    _ => String::new(),
                };
                let quiet_tag = if m.falling_off { " · 🧭 Falling Off" } else { "" };
                let graduating_tag = if m.graduating { " · 🎓 Graduation Queued" } else { "" };
                let joined_str = m
                    .joined
                    .map(|ts| format!(" · joined <t:{ts}:R>"))
                    .unwrap_or_default();
                let active_str = m
                    .last_active
                    .map(|ts| format!(" · last active <t:{ts}:R>"))
                    .unwrap_or_default();
                format!(
                    "{badge}**{}** (<@{}>) · **{}/{threshold}** msgs{queue_tag}{quiet_tag}{graduating_tag}{joined_str}{active_str}",
                    m.name, m.uid, m.msg_count
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        safe_v2_text(&joined, 3_200)
    };

    let mode_tag = if ready_only {
        "Ready for Graduation"
    } else {
        "All New Members"
    };
    let mut children = vec![
        text(format!(
            "## 🌱 {newcomer_role_label}: {mode_tag}\n**{ready_count} / {total_all}** ready · Goal: **{threshold} msgs** · Sort: **{}**",
            sort.label()
        )),
        divider(),
        text(body),
    ];

    if let Some(ctrl) = controls {
        let cur_sort = sort.key();
        children.push(divider());
        children.push(select_row(
            CreateSelectMenu::new(
                ctrl.sort_id.to_string(),
                CreateSelectMenuKind::String {
                    options: vec![
                        CreateSelectMenuOption::new("🔥 Most Active", "most_active")
                            .default_selection(cur_sort == "most_active"),
                        CreateSelectMenuOption::new("🆕 Newest Joins", "newest")
                            .default_selection(cur_sort == "newest"),
                        CreateSelectMenuOption::new("⏳ Longest Waiting", "oldest")
                            .default_selection(cur_sort == "oldest"),
                    ]
                    .into(),
                },
            )
            .placeholder("Sort members..."),
        ));
        let mut row = vec![
            CreateButton::new(ctrl.toggle_id.to_string())
                .label(if ready_only { "Show All" } else { "Ready Only" })
                .style(if ready_only {
                    ButtonStyle::Primary
                } else {
                    ButtonStyle::Secondary
                }),
        ];
        if !page_items.is_empty() {
            row.push(
                CreateButton::new(ctrl.grad_id.to_string())
                    .label("Quick Graduate")
                    .emoji(unicode_emoji("🎓"))
                    .style(ButtonStyle::Success),
            );
            row.push(
                CreateButton::new(ctrl.queue_id.to_string())
                    .label("Queue Action")
                    .emoji(unicode_emoji("📋"))
                    .style(ButtonStyle::Primary),
            );
        }
        children.push(button_row(row));
        if total_pages > 1 {
            children.push(pagination_row(
                ctrl.prev_id,
                ctrl.ind_id,
                ctrl.next_id,
                current_page as i64,
                total_pages as i64,
            ));
        }
        children.push(text(
            "-# Tap Quick Graduate or run `/graduate @member` · Controls expire after 2m.",
        ));
    } else {
        children.push(text(format!(
            "-# Page {current_page} of {total_pages} · Run `/newmembers` again for Quick Graduate."
        )));
    }

    (
        vec![container(Color::DARK_GREEN, children)],
        current_page,
        total_pages,
        page_items,
    )
}

/// `list` is the `/newmembers` list the form is opened from, if it is opened from one.
pub(super) fn build_quick_graduate_modal(
    list: Option<&OpenList>,
    candidates: &[NewMemberEntry],
    threshold: i64,
    default_celebration_channel: Option<u64>,
    newcomer_role_label: &str,
) -> CreateModal<'static> {
    let options: Vec<CreateSelectMenuOption<'static>> = candidates
        .iter()
        .take(25)
        .map(|m| {
            let progress = format!("{}/{threshold} msgs", m.msg_count);
            let desc = if m.graduating {
                format!("Graduation queued ({progress})")
            } else if m.is_ready(threshold) {
                format!("Ready ({progress})")
            } else {
                format!("{progress} so far")
            };
            CreateSelectMenuOption::new(truncate_chars(&m.name, 95), m.uid.to_string())
                .description(desc)
        })
        .collect();
    let max_pick = (options.len().min(10)) as u8;
    let announce_desc = match default_celebration_channel {
        Some(_) => "Post one grouped congrats card in your celebration channel.",
        None => "Post one grouped congrats card in this channel.",
    };
    let note_text = if candidates.len() > 25 {
        format!(
            "Pick who you'd like to graduate from **{newcomer_role_label}** (showing top 25 of {} — use `/newmembers` for the rest).",
            candidates.len()
        )
    } else {
        format!("Pick who you'd like to graduate from **{newcomer_role_label}**.")
    };
    CreateModal::new(Form::Graduate.id(list), "Quick Graduate").components(vec![
        modal_note(note_text),
        modal_select_menu(
            "Members to Graduate",
            "Choose one or more members (up to 10 at once).",
            CreateSelectMenu::new(
                FIELD_GRAD_USERS,
                CreateSelectMenuKind::String {
                    options: options.into(),
                },
            )
            .placeholder("Select members...")
            .min_values(1)
            .max_values(max_pick.max(1))
            .required(true),
        ),
        modal_checkbox(
            "Celebrate in Chat",
            announce_desc,
            FIELD_GRAD_ANNOUNCE,
            true,
        ),
        modal_checkbox(
            "Send Congrats DM",
            "Send each graduate a warm congratulations DM.",
            FIELD_GRAD_DM,
            false,
        ),
        modal_text_input(
            "Personal Welcome Note (optional)",
            "Added to the celebration card and congrats DM if included.",
            FIELD_GRAD_NOTE,
            InputTextStyle::Short,
            Some("e.g. Loved having you in craft chat this week!".into()),
            None,
            false,
            250,
        ),
    ])
}

pub(super) fn build_welcome_queue_action_modal(
    list: Option<&OpenList>,
    candidates: &[NewMemberEntry],
) -> CreateModal<'static> {
    let user_options: Vec<CreateSelectMenuOption<'static>> = candidates
        .iter()
        .take(25)
        .map(|m| {
            let status_desc = match m.queue_status.as_str() {
                "claimed" => "Claimed",
                "engaged" => "Engaged",
                "escalated" => "Escalated",
                _ => "Unclaimed",
            };
            CreateSelectMenuOption::new(truncate_chars(&m.name, 95), m.uid.to_string())
                .description(format!("{status_desc} · {} msgs", m.msg_count))
        })
        .collect();

    let action_options = vec![
        CreateSelectMenuOption::new("🙋 Claim for Welcoming", "claim")
            .description("Reserve this newcomer so volunteers don't double-welcome")
            .default_selection(true),
        CreateSelectMenuOption::new("↩️ Release Claim (Unclaim)", "unclaim")
            .description("Put this newcomer back into the unclaimed queue"),
        CreateSelectMenuOption::new("💚 Mark Engaged", "engage")
            .description("Record that this newcomer is settled and chatting"),
        CreateSelectMenuOption::new("🔄 Revert Engaged", "revert")
            .description("Undo Engaged status back to Claimed/Pending"),
        CreateSelectMenuOption::new("📝 Save Volunteer Note", "note")
            .description("Update handoff notes without changing queue status"),
    ];

    CreateModal::new(Form::WelcomeQueue.id(list), "Welcome Queue Action").components(vec![
        modal_select_menu(
            "Select Newcomer",
            "Choose which newcomer from this page to update.",
            CreateSelectMenu::new(
                FIELD_QUEUE_USER,
                CreateSelectMenuKind::String {
                    options: user_options.into(),
                },
            )
            .placeholder("Choose a member...")
            .min_values(1)
            .max_values(1)
            .required(true),
        ),
        modal_select_menu(
            "Queue Action",
            "Pick what Welcome Queue update to apply.",
            CreateSelectMenu::new(
                FIELD_QUEUE_ACTION,
                CreateSelectMenuKind::String {
                    options: action_options.into(),
                },
            )
            .min_values(1)
            .max_values(1)
            .required(true),
        ),
        modal_text_input(
            "Volunteer Note (optional)",
            "Optional handoff note for other Welcome Wagon volunteers.",
            FIELD_QUEUE_NOTE,
            InputTextStyle::Paragraph,
            Some("e.g. Sent a warm hello in #introductions, interested in astronomy".into()),
            None,
            false,
            500,
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn newcomer(uid: u64, name: &str, msg_count: i64, graduating: bool) -> NewMemberEntry {
        NewMemberEntry {
            uid,
            name: name.to_string(),
            msg_count,
            joined: None,
            last_active: None,
            queue_status: "engaged".to_string(),
            claimed_by: None,
            falling_off: false,
            graduating,
        }
    }

    fn shown(everyone: &[NewMemberEntry], ready_only: bool) -> String {
        let sort = NewMemberSort::MostActive;
        let (card, ..) =
            render_newmembers_card(everyone, 10, ready_only, sort, 1, "New In Town", None);
        serde_json::to_string(&card).unwrap()
    }

    #[test]
    fn someone_who_is_already_graduating_does_not_count_as_ready() {
        let everyone = [
            newcomer(1, "Nia", 10, false),
            newcomer(2, "Ola", 50, true),
            newcomer(3, "Pim", 9, false),
        ];
        let all = shown(&everyone, false);
        assert!(all.contains("**1 / 3** ready"), "{all}");
        assert!(all.contains("✅ **Nia**"), "{all}");
        assert!(!all.contains("✅ **Ola**"), "{all}");
        assert_eq!(all.matches("Graduation Queued").count(), 1, "{all}");

        let ready = shown(&everyone, true);
        assert!(ready.contains("Nia"), "{ready}");
        assert!(!ready.contains("Ola") && !ready.contains("Pim"), "{ready}");

        // "Nobody has written enough" would be wrong here.
        let nobody = shown(&everyone[1..], true);
        assert!(nobody.contains("ready to graduate right now"), "{nobody}");

        let form = build_quick_graduate_modal(None, &everyone, 10, None, "New In Town");
        let form = serde_json::to_string(&form).unwrap();
        for words in [
            "Ready (10/10 msgs)",
            "Graduation queued (50/10 msgs)",
            "9/10 msgs so far",
        ] {
            assert!(form.contains(words), "{words}: {form}");
        }
    }
}

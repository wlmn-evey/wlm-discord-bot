//! Lists and cards that stay open while someone fills in a form.
//!
//! A list opens a form and carries on. When the form has done its work, the list is told, and it
//! draws itself again from what is saved now. The list and the form never wait for each other: a
//! form still works after its list has closed, and a list still works if its form is never sent.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use dashmap::DashMap;
use futures_util::{Stream, StreamExt};
use poise::serenity_prelude as serenity;
use serenity::{ComponentInteraction, UserId};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::bot::BotContext;
use crate::state::AppState;

/// Every list that is open right now, with a way to tell it that one of its forms is done.
///
/// The key is the command that opened the list and the person who ran it. Both are checked, so a
/// form can only ever reach a list that belongs to whoever sent it.
pub type OpenLists = DashMap<(u64, u64), mpsc::UnboundedSender<Vec<UserId>>>;

/// What a list has to react to next.
#[expect(
    clippy::large_enum_variant,
    reason = "there is only one at a time, and it is used right away"
)]
pub(crate) enum ListEvent {
    /// Someone used one of the list's buttons or menus.
    Click(ComponentInteraction),
    /// A form opened from this list is done, so what the list shows may be out of date.
    ///
    /// `dealt_with` is anyone the form took off the list. See [`TakenOff`] for what to do with
    /// them.
    FormDone { dealt_with: Vec<UserId> },
    /// Nobody used the list for a while, or the bot is shutting down.
    Stop,
}

/// A list that is on screen. It closes by itself once nobody has used it for `idle`.
pub(crate) struct OpenList {
    key: (u64, u64),
    registry: Arc<OpenLists>,
    forms_done: mpsc::UnboundedReceiver<Vec<UserId>>,
    shutdown: CancellationToken,
    idle: Duration,
    closes_at: Instant,
}

impl OpenList {
    pub(crate) fn new(ctx: BotContext<'_>, idle: Duration) -> Self {
        Self::register(&ctx.data(), ctx.id(), ctx.author().id, idle)
    }

    fn register(state: &AppState, command_id: u64, owner: UserId, idle: Duration) -> Self {
        let key = (command_id, owner.get());
        let registry = Arc::clone(&state.open_lists);
        let (tell_list, forms_done) = mpsc::unbounded_channel();
        registry.insert(key, tell_list);
        Self {
            key,
            registry,
            forms_done,
            shutdown: state.shutdown.clone(),
            idle,
            closes_at: Instant::now() + idle,
        }
    }

    pub(super) fn id(&self) -> u64 {
        self.key.0
    }

    /// The person who opened the list just used it, so start its idle time again.
    pub(crate) fn keep_open(&mut self) {
        self.closes_at = Instant::now() + self.idle;
    }

    /// Waits for the next thing to happen to this list.
    ///
    /// Clicks don't keep the list open by themselves, because other people can click it too. Call
    /// [`keep_open`](Self::keep_open) once the click is known to be from the person who opened it.
    ///
    /// After [`ListEvent::Stop`] the list hears no more about its forms, and has only its last view
    /// left to draw.
    pub(crate) async fn next<S>(&mut self, clicks: &mut S) -> ListEvent
    where
        S: Stream<Item = ComponentInteraction> + Unpin,
    {
        let event = tokio::select! {
            biased;
            () = self.shutdown.cancelled() => ListEvent::Stop,
            Some(dealt_with) = self.forms_done.recv() => {
                self.keep_open();
                ListEvent::FormDone { dealt_with }
            }
            click = tokio::time::timeout_at(self.closes_at, clicks.next()) => {
                click.ok().flatten().map_or(ListEvent::Stop, ListEvent::Click)
            }
        };
        if matches!(event, ListEvent::Stop) {
            self.close();
        }
        event
    }

    fn close(&self) {
        self.registry.remove(&self.key);
    }
}

impl Drop for OpenList {
    fn drop(&mut self) {
        self.close();
    }
}

/// Tells the list a form came from that the form is done. Returns whether the list is still on
/// screen, and so will show it.
pub(super) fn form_done(
    state: &AppState,
    list: u64,
    owner: UserId,
    dealt_with: Vec<UserId>,
) -> bool {
    state
        .open_lists
        .get(&(list, owner.get()))
        .is_some_and(|tell_list| tell_list.send(dealt_with).is_ok())
}

/// People that forms have taken off a list.
///
/// Discord's own update about someone's new roles can arrive after the form is done. Until then
/// the bot still thinks they belong on the list, so they have to be left out by name.
#[derive(Default)]
pub(crate) struct TakenOff(HashSet<UserId>);

impl TakenOff {
    pub(crate) fn add(&mut self, people: Vec<UserId>) {
        self.0.extend(people);
    }

    /// Leaves them out of a list that was loaded just now.
    ///
    /// Anyone who isn't on it doesn't have to be remembered anymore. If they are ever on it again,
    /// it is because they really are back.
    pub(crate) fn leave_out<T>(&mut self, loaded: &mut Vec<T>, id: impl Fn(&T) -> UserId) {
        self.0
            .retain(|person| loaded.iter().any(|entry| id(entry) == *person));
        loaded.retain(|entry| !self.0.contains(&id(entry)));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use futures_util::stream;

    use super::*;
    use crate::config::AppConfig;

    const COMMAND: u64 = 1;
    const OWNER: UserId = UserId::new(7);
    const SOMEONE_ELSE: UserId = UserId::new(8);

    /// Lists never use the database, so this one is never connected to.
    fn state() -> AppState {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://unused@127.0.0.1:1/unused")
            .unwrap();
        let config = AppConfig::from_map(&HashMap::new());
        AppState::new(pool, config, vec![], CancellationToken::new())
    }

    fn open(state: &AppState) -> OpenList {
        OpenList::register(state, COMMAND, OWNER, Duration::from_secs(60))
    }

    #[tokio::test]
    async fn a_list_only_hears_about_its_own_forms() {
        let state = state();
        let mut list = open(&state);
        let done = |list, owner, person| form_done(&state, list, owner, vec![UserId::new(person)]);
        assert!(!done(COMMAND, SOMEONE_ELSE, 1));
        assert!(!done(COMMAND + 1, OWNER, 2));
        assert!(done(COMMAND, OWNER, 3));

        let event = list.next(&mut stream::pending()).await;
        let ListEvent::FormDone { dealt_with } = event else {
            panic!("the list should have heard about its form");
        };
        assert_eq!(dealt_with, [UserId::new(3)]);
    }

    #[tokio::test]
    async fn a_form_can_be_done_after_its_list_has_closed() {
        let state = state();
        drop(open(&state));
        assert!(!form_done(&state, COMMAND, OWNER, vec![]));
        assert!(state.open_lists.is_empty());
    }

    #[tokio::test]
    async fn a_finished_form_gives_its_list_more_time() {
        let state = state();
        let mut list = open(&state);
        list.closes_at = Instant::now();
        assert!(form_done(&state, COMMAND, OWNER, vec![]));

        let event = list.next(&mut stream::pending()).await;
        assert!(matches!(event, ListEvent::FormDone { .. }));
        assert!(list.closes_at > Instant::now() + Duration::from_secs(30));
    }

    #[tokio::test]
    async fn only_the_person_who_opened_a_list_keeps_it_open() {
        let state = state();
        let mut list = open(&state);
        list.closes_at = Instant::now() + Duration::from_secs(5);
        let closes_at = list.closes_at;

        let click = serde_json::json!({
            "id": "1",
            "application_id": "1",
            "type": 3,
            "data": { "custom_id": "next", "component_type": 2 },
            "channel": { "id": "1", "type": 1, "recipients": [] },
            "channel_id": "1",
            "user": { "id": "8", "username": "someone", "discriminator": "0" },
            "token": "token",
            "version": 1,
            "message": {
                "id": "1",
                "channel_id": "1",
                "author": { "id": "1", "username": "bot", "discriminator": "0" },
                "content": "",
                "timestamp": "2026-12-07T12:00:00Z",
                "tts": false,
                "mention_everyone": false,
                "mentions": [],
                "mention_roles": [],
                "attachments": [],
                "embeds": [],
                "pinned": false,
                "type": 0
            },
            "app_permissions": "0",
            "locale": "en-US",
            "entitlements": [],
            "attachment_size_limit": 0
        });
        let click: ComponentInteraction =
            serde_json::from_str(&click.to_string()).expect("a click as Discord sends it");
        let event = list.next(&mut stream::iter([click])).await;
        assert!(matches!(event, ListEvent::Click(_)));
        assert_eq!(list.closes_at, closes_at);

        list.keep_open();
        assert!(list.closes_at > closes_at);
    }

    /// From the moment it stops, nobody may be told that it is up to date.
    #[tokio::test]
    async fn a_list_stops_when_nobody_uses_it_or_the_bot_shuts_down() {
        let state = state();
        let mut unused = open(&state);
        unused.closes_at = Instant::now();
        let event = unused.next(&mut stream::pending()).await;
        assert!(matches!(event, ListEvent::Stop));
        assert!(!form_done(&state, COMMAND, OWNER, vec![]));

        let mut list = open(&state);
        state.shutdown.cancel();
        let mut nobody = stream::pending();
        let event = tokio::time::timeout(Duration::from_secs(5), list.next(&mut nobody));
        assert!(matches!(event.await, Ok(ListEvent::Stop)));
        assert!(!form_done(&state, COMMAND, OWNER, vec![]));
    }

    #[test]
    fn people_stay_off_a_list_only_until_discord_catches_up() {
        let mut taken_off = TakenOff::default();
        taken_off.add(vec![OWNER]);
        let mut load = |people: &[UserId]| {
            let mut loaded = people.to_vec();
            taken_off.leave_out(&mut loaded, |person| *person);
            loaded
        };
        assert_eq!(load(&[OWNER, SOMEONE_ELSE]), [SOMEONE_ELSE]);
        assert_eq!(load(&[SOMEONE_ELSE]), [SOMEONE_ELSE]);
        assert_eq!(load(&[OWNER, SOMEONE_ELSE]), [OWNER, SOMEONE_ELSE]);
    }
}

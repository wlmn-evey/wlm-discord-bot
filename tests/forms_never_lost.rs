//! Discord forms still work on a bot that has no memory of opening them, which is what happens
//! after a restart or when someone takes a long time to write.
//!
//! Every test here starts a new bot and sends it a form it has never seen, the way Discord would.
//! The form IDs are written out in full on purpose: a form can be open while the bot is updated, so
//! changing how an ID is written would lose whatever people are typing at that moment.

mod common;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::ModalInteraction;
use serenity::cache::Cache;
use serenity::http::{Http, HttpBuilder};
use serenity::model::channel::{ChannelType, GuildChannel, GuildThread};
use serenity::model::event::{GuildCreateEvent, UserUpdateEvent};
use serenity::model::guild::{Guild, GuildMemberFlags, Member, Role};
use serenity::model::id::{ApplicationId, ChannelId, GuildId, RoleId, ThreadId, UserId};
use serenity::model::permissions::Permissions;
use serenity::model::user::User;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use common::{AbortOnDrop, test_pool};
use wlm_discord_bot::bot::forms::{answer_unrecognized_form, submit_form};
use wlm_discord_bot::bot::moderation::handle_resolve_flag_modal;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::profiles::UpsertProfileModalInput;
use wlm_discord_bot::db::settings::UpdateGuildSettings;
use wlm_discord_bot::db::warnings::FlagType;
use wlm_discord_bot::state::{AppState, DiscordHandle};

const GUILD: u64 = 1_382_491_029_384_759_100;
const OTHER_GUILD: u64 = 1_382_491_029_384_759_200;
const APP: u64 = 1_410_000_000_000_000_000;

const BOT: u64 = 1_410_000_000_000_000_001;
const OWNER: u64 = 1_410_000_000_000_000_002;
const ADMIN: u64 = 1_410_000_000_000_000_003;
/// Has Discord's own Timeout, Kick and Ban permissions.
const MODERATOR: u64 = 1_410_000_000_000_000_004;
/// A moderator to this bot only. Discord itself doesn't let them time out, kick or ban anyone.
const HELPER: u64 = 1_410_000_000_000_000_005;
const HOST: u64 = 1_410_000_000_000_000_006;
const MEMBER: u64 = 1_410_000_000_000_000_007;
const NEWCOMER: u64 = 1_410_000_000_000_000_008;
const WAITING: u64 = 1_410_000_000_000_000_009;
const TIMED_OUT: u64 = 1_410_000_000_000_000_010;
const SECOND_NEWCOMER: u64 = 1_410_000_000_000_000_011;
/// In the waiting room, with a role that keeps them from talking.
const MUTED: u64 = 1_410_000_000_000_000_012;
/// Hasn't accepted the server's rules in Discord yet.
const SCREENING: u64 = 1_410_000_000_000_000_013;
/// Has temporary access only.
const GUEST: u64 = 1_410_000_000_000_000_014;
/// Not in the server.
const STRANGER: u64 = 1_410_000_000_000_000_099;

const ROLE_BOT: u64 = 1_510_000_000_000_000_090;
const ROLE_ADMIN: u64 = 1_510_000_000_000_000_080;
const ROLE_MODERATOR: u64 = 1_510_000_000_000_000_070;
const ROLE_HELPER: u64 = 1_510_000_000_000_000_060;
const ROLE_HOST: u64 = 1_510_000_000_000_000_050;
const ROLE_MEMBER: u64 = 1_510_000_000_000_000_040;
const ROLE_NEWCOMER: u64 = 1_510_000_000_000_000_030;
const ROLE_UNAPPROVED: u64 = 1_510_000_000_000_000_020;
const ROLE_MUTED: u64 = 1_510_000_000_000_000_010;

const GENERAL: u64 = 1_610_000_000_000_000_001;
const MOD_LOG: u64 = 1_610_000_000_000_000_002;
const WAITING_ROOM: u64 = 1_610_000_000_000_000_003;
const DIRECT_MESSAGE: u64 = 1_610_000_000_000_000_004;
/// In the server, but the bot can't see it.
const HIDDEN: u64 = 1_610_000_000_000_000_005;
/// A private thread in `GENERAL` that only `MEMBER` is in.
const THREAD: u64 = 1_610_000_000_000_000_006;
/// A channel in another server.
const ELSEWHERE: u64 = 1_610_000_000_000_000_007;

/// Written by `MEMBER`.
const MESSAGE: u64 = 1_710_000_000_000_000_001;
const DELETED_MESSAGE: u64 = 1_710_000_000_000_000_002;

/// What happens when the bot tells Discord that it has received a form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Accepting {
    Works,
    /// It took too long, so the form is still open on the person's screen.
    TooLate,
    /// Discord accepts the form, but its answer never reaches the bot.
    AnswerLost,
    /// Discord never hears about it, and the bot can't tell that apart from the one above.
    NeverArrives,
}

/// Something the bot asked Discord for.
struct Request {
    /// Such as `POST channels/1/messages`.
    line: String,
    sent: Value,
    worked: bool,
}

/// Requests that start with `request` go wrong, this many times.
struct Trouble {
    request: String,
    answer: StatusCode,
    times: usize,
}

/// Plays Discord's part. It remembers everything the bot asked for.
struct FakeDiscord {
    accepting: Accepting,
    accepted: Mutex<HashSet<String>>,
    asked: Mutex<Vec<Request>>,
    trouble: Mutex<Vec<Trouble>>,
    members: Vec<Member>,
}

impl FakeDiscord {
    fn trouble_with(&self, line: &str) -> Option<StatusCode> {
        let mut trouble = self.trouble.lock().unwrap();
        let next = trouble
            .iter_mut()
            .find(|trouble| trouble.times > 0 && line.starts_with(&trouble.request))?;
        next.times -= 1;
        Some(next.answer)
    }

    fn answer(&self, method: &Method, path: &str, body: &Value) -> (StatusCode, Value) {
        let parts: Vec<&str> = path.split('/').collect();
        let id = |id: u64| id.to_string();
        let not_found = || {
            (
                StatusCode::NOT_FOUND,
                json!({"code": 0, "message": "Unknown"}),
            )
        };
        match (method.as_str(), parts.as_slice()) {
            ("POST", ["interactions", id, _, "callback"]) => self.accept(id),
            (_, ["webhooks", _, token, "messages", "@original"]) => {
                if self.accepted.lock().unwrap().contains(*token) {
                    (StatusCode::OK, message(GENERAL, body))
                } else {
                    not_found()
                }
            }
            ("POST", ["webhooks", _, _]) => (StatusCode::OK, message(GENERAL, body)),
            ("GET" | "PATCH", ["guilds", _, "members", user]) => self
                .members
                .iter()
                .find(|member| member.user.id.to_string() == *user)
                .map_or_else(not_found, |member| {
                    (StatusCode::OK, serde_json::to_value(member).unwrap())
                }),
            ("POST", ["users", "@me", "channels"]) => (
                StatusCode::OK,
                json!({
                    "id": id(DIRECT_MESSAGE),
                    "type": 1,
                    "recipients": [{
                        "id": body["recipient_id"],
                        "username": "someone",
                        "discriminator": "0"
                    }]
                }),
            ),
            ("GET", ["channels", channel]) if *channel == id(ELSEWHERE) => (
                StatusCode::OK,
                serde_json::to_value(text_channel(OTHER_GUILD, ELSEWHERE, "elsewhere")).unwrap(),
            ),
            (_, ["channels", channel, ..]) if *channel == id(HIDDEN) => (
                StatusCode::FORBIDDEN,
                json!({"code": 50001, "message": "Missing Access"}),
            ),
            ("GET", ["channels", thread, "thread-members", user])
                if *thread == id(THREAD) && *user == id(MEMBER) =>
            {
                (
                    StatusCode::OK,
                    json!({
                        "id": thread,
                        "user_id": user,
                        "join_timestamp": "2026-12-07T12:00:00Z",
                        "flags": 0
                    }),
                )
            }
            ("POST", ["channels", channel, "messages"]) => {
                (StatusCode::OK, message(channel.parse().unwrap(), body))
            }
            ("GET", ["channels", channel, "messages", message_id])
                if *message_id == id(MESSAGE) =>
            {
                (
                    StatusCode::OK,
                    message(
                        channel.parse().unwrap(),
                        &json!({"content": "Buy followers at my site", "author": MEMBER}),
                    ),
                )
            }
            ("PUT" | "DELETE", _) => (StatusCode::NO_CONTENT, Value::Null),
            _ => not_found(),
        }
    }

    /// The interaction's ID and token are the same text in these tests.
    fn accept(&self, id: &str) -> (StatusCode, Value) {
        let lost = (StatusCode::BAD_GATEWAY, json!({"message": "Bad gateway"}));
        match self.accepting {
            Accepting::TooLate => (
                StatusCode::NOT_FOUND,
                json!({"code": 10062, "message": "Unknown interaction"}),
            ),
            Accepting::NeverArrives => lost,
            _ if !self.accepted.lock().unwrap().insert(id.to_string()) => (
                StatusCode::BAD_REQUEST,
                json!({"code": 40060, "message": "Interaction has already been acknowledged."}),
            ),
            Accepting::AnswerLost => lost,
            Accepting::Works => (StatusCode::NO_CONTENT, Value::Null),
        }
    }
}

fn message(channel: u64, sent: &Value) -> Value {
    let author = sent["author"].as_u64().unwrap_or(BOT);
    json!({
        "id": MESSAGE.to_string(),
        "channel_id": channel.to_string(),
        "author": {
            "id": author.to_string(),
            "username": "someone",
            "discriminator": "0",
            "bot": author == BOT
        },
        "content": sent["content"].as_str().unwrap_or(""),
        "timestamp": "2026-12-07T12:00:00Z",
        "tts": false,
        "mention_everyone": false,
        "mentions": [],
        "mention_roles": [],
        "attachments": [],
        "embeds": [],
        "pinned": false,
        "type": 0
    })
}

async fn serve(
    State(discord): State<Arc<FakeDiscord>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> (StatusCode, String) {
    let path = uri.path().trim_start_matches("/api/v10/");
    let line = match uri.query() {
        Some(query) => format!("{method} {path}?{query}"),
        None => format!("{method} {path}"),
    };
    let sent: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let (status, answer) = match discord.trouble_with(&line) {
        Some(status) => (status, json!({"code": 0, "message": "Trouble"})),
        None => discord.answer(&method, path, &sent),
    };
    let worked = status.is_success();
    discord
        .asked
        .lock()
        .unwrap()
        .push(Request { line, sent, worked });
    let answer = if status == StatusCode::NO_CONTENT {
        String::new()
    } else {
        answer.to_string()
    };
    (status, answer)
}

/// A bot that has just started, connected to a pretend Discord.
struct Bot {
    state: AppState,
    http: Arc<Http>,
    cache: Arc<Cache>,
    discord: Arc<FakeDiscord>,
    _listening: AbortOnDrop,
}

impl Bot {
    async fn start() -> Self {
        Self::start_with(Accepting::Works, &[]).await
    }

    async fn start_with(accepting: Accepting, settings: &[(&str, String)]) -> Self {
        let members = members();
        let discord = Arc::new(FakeDiscord {
            accepting,
            accepted: Mutex::default(),
            asked: Mutex::default(),
            trouble: Mutex::default(),
            members: members.clone(),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new().fallback(serve).with_state(discord.clone());
        let listening = AbortOnDrop(tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        }));

        let http = Arc::new(
            HttpBuilder::new("Bot.test-token.placeholder".parse().unwrap())
                .application_id(ApplicationId::new(APP))
                .client(reqwest::Client::builder().no_proxy().build().unwrap())
                .proxy(format!("http://{address}"))
                .ratelimiter_disabled(true)
                .build(),
        );
        let cache = Arc::new(empty_cache());
        cache.update(&mut server(&members, Permissions::ADMINISTRATOR));

        let mut env = [
            ("GUILD_ID", GUILD),
            ("FLAG_MODERATOR_ROLE_IDS", ROLE_HELPER),
            ("MOD_LOG_CHANNEL_ID", MOD_LOG),
            ("APPROVAL_WAITING_ROOM_CHANNEL_ID", WAITING_ROOM),
            ("APPROVAL_UNAPPROVED_ROLE_ID", ROLE_UNAPPROVED),
            ("APPROVAL_MEMBER_ROLE_ID", ROLE_MEMBER),
            ("WELCOME_WAGON_ROLE_ID", ROLE_HOST),
            ("WELCOME_NEW_IN_TOWN_ROLE_ID", ROLE_NEWCOMER),
        ]
        .map(|(name, id)| (name.to_string(), id.to_string()))
        .into_iter()
        .collect::<HashMap<_, _>>();
        env.extend(
            settings
                .iter()
                .map(|(name, value)| ((*name).to_string(), value.clone())),
        );
        let state = AppState::new(
            test_pool().await,
            AppConfig::from_map(&env),
            vec![],
            CancellationToken::new(),
        );
        let handle = DiscordHandle {
            http: http.clone(),
            cache: cache.clone(),
        };
        state
            .mark_bot_ready("wlm-test-bot".to_string(), BOT, handle)
            .await;
        Self {
            state,
            http,
            cache,
            discord,
            _listening: listening,
        }
    }

    /// Sends a form as a member of the server, and returns everything they are shown afterwards.
    async fn send(&self, sender: u64, id: &str, answers: &[Value]) -> String {
        self.send_as(&person(sender), id, answers).await
    }

    async fn send_as(&self, sender: &Member, id: &str, answers: &[Value]) -> String {
        self.receive(&form(sender, id, answers)).await
    }

    async fn receive(&self, form: &ModalInteraction) -> String {
        self.shown_by(submit_form(&self.http, &self.cache, &self.state, form))
            .await
    }

    /// Everything that whoever sent a form is shown while the bot does this.
    async fn shown_by(&self, work: impl Future<Output = ()>) -> String {
        let already_asked = self.discord.asked.lock().unwrap().len();
        work.await;
        let asked = self.discord.asked.lock().unwrap();
        asked[already_asked..]
            .iter()
            .filter(|request| request.worked && is_reply(&request.line))
            .map(|request| request.sent["content"].as_str().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The next requests that start like this go wrong.
    fn trouble(&self, request: &str, answer: StatusCode, times: usize) {
        self.discord.trouble.lock().unwrap().push(Trouble {
            request: request.to_string(),
            answer,
            times,
        });
    }

    /// What the bot sent along with each request that starts like this.
    fn asked(&self, request: &str) -> Vec<Value> {
        let asked = self.discord.asked.lock().unwrap();
        asked
            .iter()
            .filter(|asked| asked.line.starts_with(request))
            .map(|asked| asked.sent.clone())
            .collect()
    }

    /// Everything the bot changed on Discord, apart from answering whoever sent the form.
    fn changed_on_discord(&self) -> Vec<String> {
        let asked = self.discord.asked.lock().unwrap();
        asked
            .iter()
            .map(|request| request.line.clone())
            .filter(|line| {
                !line.starts_with("GET ")
                    && !line.starts_with("POST interactions/")
                    && !is_reply(line)
            })
            .collect()
    }

    /// The cards that moderators see in `#mod-log`.
    fn mod_log(&self) -> Vec<Value> {
        self.asked(&format!("POST channels/{MOD_LOG}/messages"))
    }

    /// The member's history: what was done, and by whom.
    async fn history(&self) -> Vec<(String, i64)> {
        sqlx::query_as("SELECT action, moderator_id FROM moderation_logs ORDER BY id")
            .fetch_all(&self.state.pool)
            .await
            .unwrap()
    }

    /// The Audit Log on the website: what was done, by whom, and to whom.
    async fn audit_log(&self) -> Vec<(String, Option<i64>, Option<i64>)> {
        sqlx::query_as("SELECT action, actor_id, target_user_id FROM admin_audit_logs ORDER BY id")
            .fetch_all(&self.state.pool)
            .await
            .unwrap()
    }

    async fn count(&self, table: &str) -> i64 {
        let query = format!("SELECT COUNT(*) FROM {table}");
        sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_one(&self.state.pool)
            .await
            .unwrap()
    }

    /// Nothing was saved, and nobody else on Discord noticed anything.
    async fn assert_nothing_happened(&self, what: &str) {
        for table in [
            "warnings",
            "member_notes",
            "moderation_logs",
            "temp_bans",
            "admin_audit_logs",
            "welcome_queue_items",
        ] {
            assert_eq!(
                self.count(table).await,
                0,
                "{what} saved something in {table}"
            );
        }
        assert_eq!(self.changed_on_discord(), Vec::<String>::new(), "{what}");
    }
}

/// Whether a request showed something to whoever sent a form.
fn is_reply(line: &str) -> bool {
    line.starts_with("PATCH webhooks/") || line.starts_with("POST webhooks/")
}

fn person(id: u64) -> Member {
    members()
        .into_iter()
        .find(|member| member.user.id.get() == id)
        .expect("someone in the server")
}

fn members() -> Vec<Member> {
    let in_an_hour = serenity::Timestamp::now().unix_timestamp() + 3_600;
    let people: [(u64, &str, &[u64]); 14] = [
        (BOT, "wlm-test-bot", &[ROLE_BOT]),
        (OWNER, "owner", &[ROLE_MEMBER]),
        (ADMIN, "admin", &[ROLE_ADMIN]),
        (MODERATOR, "moderator", &[ROLE_MODERATOR]),
        (HELPER, "helper", &[ROLE_HELPER]),
        (HOST, "host", &[ROLE_HOST]),
        (MEMBER, "member", &[ROLE_MEMBER]),
        (NEWCOMER, "newcomer", &[ROLE_NEWCOMER]),
        (WAITING, "waiting", &[ROLE_UNAPPROVED]),
        (TIMED_OUT, "timedout", &[ROLE_MEMBER]),
        (SECOND_NEWCOMER, "second", &[ROLE_NEWCOMER]),
        (MUTED, "muted", &[ROLE_UNAPPROVED, ROLE_MUTED]),
        (SCREENING, "screening", &[ROLE_UNAPPROVED]),
        (GUEST, "guest", &[]),
    ];
    people
        .into_iter()
        .map(|(id, name, roles)| {
            let mut user = User::default();
            user.id = UserId::new(id);
            user.name = name.parse().unwrap();
            user.set_bot(id == BOT);
            let mut member = Member::default();
            member.guild_id = GuildId::new(GUILD);
            member.user = user;
            member.roles = role_ids(roles);
            match id {
                TIMED_OUT => {
                    member.communication_disabled_until =
                        Some(serenity::Timestamp::from_unix_timestamp(in_an_hour).unwrap());
                }
                SCREENING => member.set_pending(true),
                GUEST => member.flags = GuildMemberFlags::IS_GUEST,
                _ => {}
            }
            member
        })
        .collect()
}

fn role_ids(roles: &[u64]) -> serenity::small_fixed_array::FixedArray<RoleId> {
    let roles: Vec<RoleId> = roles.iter().map(|&role| RoleId::new(role)).collect();
    roles.try_into().unwrap()
}

fn text_channel(guild: u64, id: u64, name: &str) -> GuildChannel {
    let mut channel = GuildChannel::default();
    channel.id = ChannelId::new(id);
    channel.base.guild_id = GuildId::new(guild);
    channel.base.kind = ChannelType::Text;
    channel.base.name = name.parse().unwrap();
    channel
}

/// What the bot knows before Discord has told it about any server.
fn empty_cache() -> Cache {
    let cache = Cache::default();
    let mut this_bot: UserUpdateEvent = serde_json::from_value(json!({
        "id": BOT.to_string(),
        "username": "wlm-test-bot",
        "discriminator": "0",
        "bot": true
    }))
    .unwrap();
    cache.update(&mut this_bot);
    cache
}

/// How Discord tells the bot about the server.
fn server(members: &[Member], bot_permissions: Permissions) -> GuildCreateEvent {
    let mut guild = Guild::default();
    guild.id = GuildId::new(GUILD);
    guild.name = "Test Server".parse().unwrap();
    guild.owner_id = UserId::new(OWNER);
    let nothing = Permissions::empty();
    for (id, name, position, permissions) in [
        (
            GUILD,
            "@everyone",
            0,
            Permissions::VIEW_CHANNEL
                | Permissions::SEND_MESSAGES
                | Permissions::SEND_MESSAGES_IN_THREADS,
        ),
        (ROLE_UNAPPROVED, "Unapproved", 1, nothing),
        (ROLE_NEWCOMER, "New In Town", 2, nothing),
        (ROLE_MEMBER, "Member", 3, nothing),
        (ROLE_MUTED, "Muted", 4, nothing),
        (ROLE_HOST, "Welcome Wagon", 5, nothing),
        (ROLE_HELPER, "Helper", 6, nothing),
        (
            ROLE_MODERATOR,
            "Moderator",
            7,
            Permissions::MODERATE_MEMBERS
                | Permissions::KICK_MEMBERS
                | Permissions::BAN_MEMBERS
                | Permissions::MANAGE_MESSAGES,
        ),
        (ROLE_ADMIN, "Admin", 8, Permissions::ADMINISTRATOR),
        (ROLE_BOT, "WLM Bot", 9, bot_permissions),
    ] {
        let mut role = Role::default();
        role.id = RoleId::new(id);
        role.guild_id = GuildId::new(GUILD);
        role.name = name.parse().unwrap();
        role.position = position;
        role.permissions = permissions;
        guild.roles.insert(role);
    }
    for member in members {
        guild.members.insert(member.clone());
    }

    let channels = [
        text_channel(GUILD, GENERAL, "general"),
        text_channel(GUILD, MOD_LOG, "mod-log"),
        text_channel(GUILD, WAITING_ROOM, "waiting-room"),
    ];
    let mut thread = GuildThread::default();
    thread.id = ThreadId::new(THREAD);
    thread.parent_id = ChannelId::new(GENERAL);
    thread.base.guild_id = GuildId::new(GUILD);
    thread.base.kind = ChannelType::PrivateThread;
    thread.base.name = "a private thread".parse().unwrap();

    let mut guild = serde_json::to_value(&guild).unwrap();
    guild["channels"] = serde_json::to_value(&channels).unwrap();
    guild["threads"] = serde_json::to_value([thread]).unwrap();
    guild["guild_scheduled_events"] = json!([]);
    serde_json::from_value(guild).unwrap()
}

/// A form as Discord sends it, with an ID of its own.
fn form(sender: &Member, id: &str, answers: &[Value]) -> ModalInteraction {
    read_form(&form_json(sender, id, answers))
}

/// The same, but sent from a private message, which isn't in any server.
fn private_form(sender: &Member, id: &str, answers: &[Value]) -> ModalInteraction {
    let mut form = form_json(sender, id, answers);
    let form = form.as_object_mut().unwrap();
    form.insert("user".into(), serde_json::to_value(&sender.user).unwrap());
    form.remove("member");
    form.remove("guild_id");
    read_form(&json!(form))
}

fn read_form(form: &Value) -> ModalInteraction {
    serde_json::from_str(&form.to_string()).expect("a form as Discord sends it")
}

fn form_json(sender: &Member, id: &str, answers: &[Value]) -> Value {
    static NEXT: AtomicU64 = AtomicU64::new(1_800_000_000_000_000_000);
    let interaction = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut member = serde_json::to_value(sender).unwrap();
    member["permissions"] = json!("0");
    let channel = |id: u64, name: &str| {
        json!({
            "id": id.to_string(),
            "type": 0,
            "guild_id": GUILD.to_string(),
            "name": name,
            "permissions": "0"
        })
    };
    json!({
        "id": interaction.to_string(),
        "application_id": APP.to_string(),
        "type": 5,
        "data": {
            "custom_id": id,
            "components": answers,
            "resolved": {
                "channels": { HIDDEN.to_string(): channel(HIDDEN, "staff-only") }
            }
        },
        "guild_id": GUILD.to_string(),
        "channel": channel(GENERAL, "general"),
        "channel_id": GENERAL.to_string(),
        "member": member,
        "token": interaction.to_string(),
        "version": 1,
        "app_permissions": "8",
        "locale": "en-US",
        "guild_locale": "en-US",
        "entitlements": [],
        "attachment_size_limit": 10_485_760
    })
}

fn answer(kind: u8, id: &str, given: (&str, Value)) -> Value {
    let mut component = json!({"type": kind, "custom_id": id});
    component[given.0] = given.1;
    json!({"type": 18, "label": "A question", "component": component})
}

fn text(id: &str, value: &str) -> Value {
    answer(4, id, ("value", json!(value)))
}

fn choice(id: &str, value: &str) -> Value {
    answer(21, id, ("value", json!(value)))
}

fn tick(id: &str, ticked: bool) -> Value {
    answer(23, id, ("value", json!(ticked)))
}

fn picked(id: &str, values: &[u64]) -> Value {
    let values: Vec<String> = values.iter().map(u64::to_string).collect();
    answer(3, id, ("values", json!(values)))
}

fn picked_text(id: &str, value: &str) -> Value {
    answer(3, id, ("values", json!([value])))
}

const TYPED: &str = "Here's what you typed, so you don't have to write it again:";

/// Looks for the exact words, in a block that is easy to copy.
fn assert_gives_back(shown: &str, words: &str) {
    assert!(shown.contains(TYPED), "{shown}");
    assert!(shown.contains(&format!("```\n{words}\n```")), "{shown}");
}

// ------------------------------------------------------------------------------ Moderation

#[tokio::test]
async fn a_warning_is_saved() {
    let bot = Bot::start().await;
    let shown = bot
        .send(
            HELPER,
            &format!("form:warn:{MEMBER}"),
            &[
                choice("dossier_warn_severity", "red"),
                tick("dossier_warn_dm", true),
                text("dossier_warn_reason", "Posted the same ad in six channels"),
            ],
        )
        .await;

    assert!(shown.contains("Logged **red** warning"), "{shown}");
    assert!(shown.contains("DM sent"), "{shown}");
    let saved: (i64, i64, String, String) =
        sqlx::query_as("SELECT user_id, moderator_id, warning_type, reason FROM warnings")
            .fetch_one(&bot.state.pool)
            .await
            .unwrap();
    assert_eq!(
        saved,
        (
            MEMBER as i64,
            HELPER as i64,
            "red".to_string(),
            "Posted the same ad in six channels".to_string()
        )
    );
    let private_message = format!("POST channels/{DIRECT_MESSAGE}/messages");
    assert_eq!(bot.asked(&private_message).len(), 1);
    assert_recorded_and_posted(&bot, HELPER, MEMBER, "warn_red", "warning_created").await;
}

/// Everything staff do about a member can be looked up later, in the member's history and in the
/// Audit Log.
async fn assert_recorded(bot: &Bot, by: u64, member: u64, history: &str, audit: &str) {
    assert_eq!(
        bot.history().await,
        [(history.to_string(), by as i64)],
        "history"
    );
    assert_eq!(
        bot.audit_log().await,
        [(
            format!("moderation.{audit}"),
            Some(by as i64),
            Some(member as i64)
        )],
        "Audit Log"
    );
}

/// Most of it is also posted in `#mod-log`, where the other moderators see it.
async fn assert_recorded_and_posted(bot: &Bot, by: u64, member: u64, history: &str, audit: &str) {
    assert_recorded(bot, by, member, history, audit).await;
    assert_eq!(bot.mod_log().len(), 1, "#mod-log");
}

#[tokio::test]
async fn a_warned_message_is_quoted_and_deleted() {
    let bot = Bot::start().await;
    let shown = bot
        .send(
            MODERATOR,
            &format!("form:warn-msg:{MEMBER}:{GENERAL}:{MESSAGE}:0"),
            &[
                choice("msg_warn_severity", "yellow"),
                text("msg_warn_reason", "No ads here"),
                text("msg_warn_quote", "Buy followers at my site"),
                tick("msg_warn_delete", true),
                tick("msg_warn_dm", false),
            ],
        )
        .await;

    assert!(shown.contains("Message: Deleted"), "{shown}");
    let reason: String = sqlx::query_scalar("SELECT reason FROM warnings")
        .fetch_one(&bot.state.pool)
        .await
        .unwrap();
    assert_eq!(
        reason,
        "No ads here [Message: \"Buy followers at my site\"]"
    );
    let deleted = format!("DELETE channels/{GENERAL}/messages/{MESSAGE}");
    assert_eq!(bot.asked(&deleted).len(), 1);
    assert_recorded_and_posted(&bot, MODERATOR, MEMBER, "warn_yellow", "warning_created").await;
}

/// The quote is what the moderator saw. If the bot can't find those words in the channel anymore,
/// the warning says so instead of vouching for them.
#[tokio::test]
async fn a_quote_that_can_not_be_confirmed_is_marked() {
    let long_quote = "Buy followers! ".repeat(13).trim_end().to_string();
    for (channel, message, why) in [
        (GENERAL, MESSAGE, "reads differently now"),
        (GENERAL, DELETED_MESSAGE, "isn't in the channel anymore"),
        (HIDDEN, MESSAGE, "couldn't be checked"),
    ] {
        let bot = Bot::start().await;
        let shown = bot
            .send(
                HELPER,
                &format!("form:warn-msg:{MEMBER}:{channel}:{message}:0"),
                &[
                    text("msg_warn_reason", "No ads here"),
                    text("msg_warn_quote", &long_quote),
                    tick("msg_warn_delete", false),
                    tick("msg_warn_dm", false),
                ],
            )
            .await;

        assert!(shown.contains(why), "{shown}");
        let reason: String = sqlx::query_scalar("SELECT reason FROM warnings")
            .fetch_one(&bot.state.pool)
            .await
            .unwrap();
        assert_eq!(
            reason,
            format!("No ads here [Unconfirmed quote: \"{long_quote}\"]")
        );
        let card = bot.mod_log()[0].to_string();
        assert!(card.contains(why), "{card}");
    }
}

#[tokio::test]
async fn a_message_that_was_already_deleted_does_not_get_in_the_way() {
    let bot = Bot::start().await;
    let shown = bot
        .send(
            MODERATOR,
            &format!("form:warn-msg:{MEMBER}:{GENERAL}:{DELETED_MESSAGE}:0"),
            &[
                text("msg_warn_reason", "No ads here"),
                tick("msg_warn_delete", true),
                tick("msg_warn_dm", false),
            ],
        )
        .await;

    assert!(shown.contains("Message: Already deleted"), "{shown}");
    assert_eq!(bot.count("warnings").await, 1);
}

/// The IDs come from outside, so they may not belong together.
#[tokio::test]
async fn nobody_is_warned_for_a_message_they_did_not_write_here() {
    let bot = Bot::start().await;
    for (author, channel, why) in [
        (NEWCOMER, GENERAL, "Someone else wrote that message"),
        (MEMBER, ELSEWHERE, "isn't in this server"),
    ] {
        let shown = bot
            .send(
                MODERATOR,
                &format!("form:warn-msg:{author}:{channel}:{MESSAGE}:0"),
                &[
                    text("msg_warn_reason", "Words worth keeping"),
                    tick("msg_warn_delete", true),
                ],
            )
            .await;
        assert!(shown.contains(why), "{shown}");
        assert_gives_back(&shown, "Words worth keeping");
        bot.assert_nothing_happened(why).await;
    }
}

/// The person who gave the warning can't delete messages themselves, so the bot doesn't do it for
/// them.
#[tokio::test]
async fn a_warned_message_stays_when_its_moderator_may_not_delete_it() {
    let bot = Bot::start().await;
    let shown = bot
        .send(
            HELPER,
            &format!("form:warn-msg:{MEMBER}:{GENERAL}:{MESSAGE}:0"),
            &[
                text("msg_warn_reason", "No ads here"),
                tick("msg_warn_delete", true),
                tick("msg_warn_dm", false),
            ],
        )
        .await;

    assert!(shown.contains("needs Manage Messages"), "{shown}");
    assert_eq!(bot.count("warnings").await, 1);
    assert_eq!(bot.asked("DELETE").len(), 0);
}

#[tokio::test]
async fn a_staff_note_is_saved() {
    let bot = Bot::start().await;
    let shown = bot
        .send(
            HELPER,
            &format!("form:note:{MEMBER}"),
            &[text("dossier_note_body", "Asked for a quieter channel")],
        )
        .await;

    assert!(shown.contains("Added staff note"), "{shown}");
    let saved: (i64, i64, String) =
        sqlx::query_as("SELECT user_id, author_id, content FROM member_notes")
            .fetch_one(&bot.state.pool)
            .await
            .unwrap();
    assert_eq!(
        saved,
        (
            MEMBER as i64,
            HELPER as i64,
            "Asked for a quieter channel".to_string()
        )
    );
    assert_recorded(&bot, HELPER, MEMBER, "note", "note_added").await;
}

#[tokio::test]
async fn a_timeout_is_given_and_lifted() {
    let bot = Bot::start().await;
    let shown = bot
        .send(
            MODERATOR,
            &format!("form:timeout:{MEMBER}"),
            &[
                choice("dossier_timeout_dur", "21600"),
                tick("dossier_timeout_dm", false),
                text("dossier_timeout_reason", "Cooling off"),
            ],
        )
        .await;
    assert!(shown.contains("for **6 hours**"), "{shown}");
    let edits = bot.asked(&format!("PATCH guilds/{GUILD}/members/{MEMBER}"));
    assert!(edits[0]["communication_disabled_until"].is_string());

    let shown = bot
        .send(
            MODERATOR,
            &format!("form:untimeout:{TIMED_OUT}"),
            &[text("dossier_untimeout_reason", "Talked it through")],
        )
        .await;
    assert!(shown.contains("Removed timeout"), "{shown}");
    let edits = bot.asked(&format!("PATCH guilds/{GUILD}/members/{TIMED_OUT}"));
    assert_eq!(edits[0]["communication_disabled_until"], Value::Null);

    let by = MODERATOR as i64;
    assert_eq!(
        bot.history().await,
        [("timeout".to_string(), by), ("untimeout".to_string(), by)]
    );
    let entry = |action: &str, member: u64| (action.to_string(), Some(by), Some(member as i64));
    assert_eq!(
        bot.audit_log().await,
        [
            entry("moderation.member_timed_out", MEMBER),
            entry("moderation.member_untimed_out", TIMED_OUT)
        ]
    );
    assert_eq!(bot.mod_log().len(), 2);
}

#[tokio::test]
async fn a_member_is_kicked() {
    let bot = Bot::start().await;
    let shown = bot
        .send(
            MODERATOR,
            &format!("form:kick:{MEMBER}"),
            &[
                tick("kick_modal_dm", true),
                text("kick_modal_reason", "Kept posting ads"),
            ],
        )
        .await;

    assert!(shown.contains("Kicked"), "{shown}");
    // The bot can't write to someone once they have left the only server they share.
    let changed = bot.changed_on_discord();
    let position = |request: &str| changed.iter().position(|line| line.starts_with(request));
    let told = position(&format!("POST channels/{DIRECT_MESSAGE}/messages"));
    let kicked = position(&format!("DELETE guilds/{GUILD}/members/{MEMBER}"));
    assert!(told.is_some() && told < kicked, "{changed:?}");
    assert_recorded_and_posted(&bot, MODERATOR, MEMBER, "kick", "member_kicked").await;
}

#[tokio::test]
async fn a_ban_keeps_its_length() {
    let bot = Bot::start().await;
    let shown = bot
        .send(
            MODERATOR,
            &format!("form:ban:{MEMBER}:1440"),
            &[
                choice("ban_modal_purge", "3600"),
                tick("ban_modal_dm", false),
                text("ban_modal_reason", "Threats"),
            ],
        )
        .await;

    assert!(shown.contains("anned"), "{shown}");
    let ban = format!("PUT guilds/{GUILD}/bans/{MEMBER}?delete_message_seconds=3600");
    assert_eq!(bot.asked(&ban).len(), 1, "{:?}", bot.changed_on_discord());
    let (user, reason, ends): (i64, String, String) =
        sqlx::query_as("SELECT user_id, reason, expires_at FROM temp_bans")
            .fetch_one(&bot.state.pool)
            .await
            .unwrap();
    assert_eq!((user, reason.as_str()), (MEMBER as i64, "Threats"));
    let ends = chrono::DateTime::parse_from_rfc3339(&ends).unwrap();
    let minutes_left = (ends.to_utc() - chrono::Utc::now()).num_minutes();
    assert!((1_438..=1_440).contains(&minutes_left), "{minutes_left}");
    assert_recorded_and_posted(&bot, MODERATOR, MEMBER, "tempban", "member_tempbanned").await;
}

/// Otherwise the member reads that they were kicked or banned, and is still there.
#[tokio::test]
async fn nobody_is_told_they_were_removed_when_the_bot_may_not_do_it() {
    let bot = Bot::start().await;
    bot.cache
        .update(&mut server(&members(), Permissions::MODERATE_MEMBERS));
    for (id, reason, dm, permission) in [
        ("kick", "kick_modal_reason", "kick_modal_dm", "Kick Members"),
        ("ban", "ban_modal_reason", "ban_modal_dm", "Ban Members"),
    ] {
        let shown = bot
            .send(
                MODERATOR,
                &format!("form:{id}:{MEMBER}"),
                &[text(reason, "Words worth keeping"), tick(dm, true)],
            )
            .await;
        assert!(shown.contains(permission), "{shown}");
        assert_gives_back(&shown, "Words worth keeping");
        bot.assert_nothing_happened(id).await;
    }
}

async fn add_warning(bot: &Bot, about: u64, by: u64) -> i64 {
    db::warnings::add_user_warning(
        &bot.state.pool,
        GUILD,
        about,
        None,
        by,
        "Posted an ad",
        FlagType::Yellow,
    )
    .await
    .unwrap()
}

async fn is_resolved(bot: &Bot) -> bool {
    sqlx::query_scalar("SELECT NOT is_active FROM warnings")
        .fetch_one(&bot.state.pool)
        .await
        .unwrap()
}

fn resolving() -> [Value; 2] {
    [
        choice("resolve_outcome", "false_alarm"),
        text("resolve_note", "It was a school fundraiser"),
    ]
}

#[tokio::test]
async fn a_warning_is_resolved_with_its_note() {
    let bot = Bot::start().await;
    let warning = add_warning(&bot, MEMBER, MODERATOR).await;
    let shown = bot
        .send(MODERATOR, &format!("form:resolve:{warning}"), &resolving())
        .await;

    assert!(!shown.contains(TYPED), "{shown}");
    let saved: (bool, Option<i64>, Option<String>) =
        sqlx::query_as("SELECT is_active, resolved_by, resolution_note FROM warnings")
            .fetch_one(&bot.state.pool)
            .await
            .unwrap();
    assert_eq!(
        saved,
        (
            false,
            Some(MODERATOR as i64),
            Some("[False Alarm] It was a school fundraiser".to_string())
        )
    );
    assert_recorded_and_posted(&bot, MODERATOR, MEMBER, "flag_resolved", "flag_resolved").await;
}

#[tokio::test]
async fn a_warning_about_someone_higher_up_stays_open() {
    let bot = Bot::start().await;
    let warning = add_warning(&bot, ADMIN, OWNER).await;
    let shown = bot
        .send(MODERATOR, &format!("form:resolve:{warning}"), &resolving())
        .await;

    assert_gives_back(&shown, "It was a school fundraiser");
    assert!(!is_resolved(&bot).await);
}

/// The Resolve button on a `#mod-log` card, or on an alert in a private message, opens a form with
/// an ID of its own. Older ones don't say which server they are about.
#[tokio::test]
async fn a_warning_is_resolved_from_a_card() {
    let helper = person(HELPER);
    for in_private in [false, true] {
        for names_server in [true, false] {
            let bot = Bot::start().await;
            let warning = add_warning(&bot, MEMBER, HELPER).await;
            let id = if names_server {
                format!("resolve_flag_modal_{GUILD}_{warning}")
            } else {
                format!("resolve_flag_modal_{warning}")
            };
            let form = if in_private {
                private_form(&helper, &id, &resolving())
            } else {
                form(&helper, &id, &resolving())
            };
            let shown = resolve_from_card(&bot, &form).await;

            assert!(shown.contains("as resolved"), "{id}: {shown}");
            assert!(is_resolved(&bot).await, "{id}");
        }
    }
}

async fn resolve_from_card(bot: &Bot, form: &ModalInteraction) -> String {
    bot.shown_by(handle_resolve_flag_modal(
        &bot.http, &bot.cache, &bot.state, form,
    ))
    .await
}

#[tokio::test]
async fn a_card_form_that_does_not_go_through_gives_the_note_back() {
    let bot = Bot::start().await;
    let warning = add_warning(&bot, MEMBER, HELPER).await;
    let here = format!("resolve_flag_modal_{GUILD}_{warning}");
    for (sender, id, why) in [
        (HOST, here.clone(), "Only moderators"),
        (
            HELPER,
            format!("resolve_flag_modal_{OTHER_GUILD}_{warning}"),
            "another server",
        ),
        (
            HELPER,
            format!("resolve_flag_modal_{GUILD}_{}", warning + 1),
            "Couldn't find",
        ),
        (
            HELPER,
            "resolve_flag_modal_nonsense".to_string(),
            "isn't valid",
        ),
    ] {
        let shown = resolve_from_card(&bot, &form(&person(sender), &id, &resolving())).await;
        assert!(shown.contains(why), "{id}: {shown}");
        assert_gives_back(&shown, "It was a school fundraiser");
        assert!(!is_resolved(&bot).await, "{id}");
    }

    // Someone else was faster.
    for note_comes_back in [false, true] {
        let form = form(&person(HELPER), &here, &resolving());
        let shown = resolve_from_card(&bot, &form).await;
        assert_eq!(shown.contains(TYPED), note_comes_back, "{shown}");
    }
}

// -------------------------------------------------------------------------------- Members

#[tokio::test]
async fn a_flag_reaches_the_channel_and_the_moderators() {
    let bot = Bot::start().await;
    let shown = bot
        .send(
            MEMBER,
            &format!("form:flag:yellow:{GENERAL}"),
            &[text("flag_modal_reason", "This is getting heated")],
        )
        .await;

    assert!(!shown.contains(TYPED), "{shown}");
    let saved: (Option<i64>, i64, String) =
        sqlx::query_as("SELECT user_id, moderator_id, warning_type FROM warnings")
            .fetch_one(&bot.state.pool)
            .await
            .unwrap();
    assert_eq!(saved, (None, MEMBER as i64, "yellow".to_string()));
    let notice = format!("POST channels/{GENERAL}/messages");
    assert_eq!(bot.asked(&notice).len(), 1);
    let private_note = bot.asked(&format!("POST channels/{MOD_LOG}/messages"));
    assert!(
        private_note[0]
            .to_string()
            .contains("This is getting heated"),
        "{private_note:?}"
    );
}

/// Nobody on staff can be reached, so the private note would otherwise be gone.
#[tokio::test]
async fn a_flag_that_no_moderator_heard_about_gives_the_note_back() {
    let settings = [("MOD_LOG_CHANNEL_ID", HIDDEN.to_string())];
    let bot = Bot::start_with(Accepting::Works, &settings).await;
    let shown = bot
        .send(
            MEMBER,
            &format!("form:flag:yellow:{GENERAL}"),
            &[text("flag_modal_reason", "This is getting heated")],
        )
        .await;

    assert_gives_back(&shown, "This is getting heated");
}

/// Being allowed in the channel around a private thread doesn't mean being allowed in the thread.
#[tokio::test]
async fn only_people_in_a_private_thread_can_flag_it() {
    let bot = Bot::start().await;
    let answers = [text("flag_modal_reason", "This is getting heated")];
    let id = format!("form:flag:yellow:{THREAD}");
    let shown = bot.send(NEWCOMER, &id, &answers).await;
    assert!(shown.contains("not in that private thread"), "{shown}");
    assert_gives_back(&shown, "This is getting heated");
    bot.assert_nothing_happened("a flag from outside").await;

    let shown = bot.send(MEMBER, &id, &answers).await;
    assert!(!shown.contains(TYPED), "{shown}");
    assert_eq!(bot.count("warnings").await, 1);
}

fn profile(bio: &str) -> UpsertProfileModalInput {
    UpsertProfileModalInput {
        display_name: "Robin".to_string(),
        pronouns: None,
        bio: Some(bio.to_string()),
        location: None,
        birthday_month: None,
        birthday_day: None,
    }
}

async fn save_profile(bot: &Bot, bio: &str) {
    db::profiles::upsert_profile_modal_checked(&bot.state.pool, GUILD, MEMBER, &profile(bio), None)
        .await
        .unwrap();
}

async fn profile_version(bot: &Bot) -> String {
    db::profiles::get_owner_profile(&bot.state.pool, GUILD, MEMBER)
        .await
        .unwrap()
        .edit_version
}

async fn saved_bio(bot: &Bot) -> Option<String> {
    sqlx::query_scalar("SELECT bio FROM member_profiles")
        .fetch_optional(&bot.state.pool)
        .await
        .unwrap()
        .flatten()
}

#[tokio::test]
async fn a_profile_is_saved_unless_it_changed_meanwhile() {
    let bot = Bot::start().await;
    save_profile(&bot, "Old bio").await;
    let version = profile_version(&bot).await;
    let answers = |bio: &str| {
        [
            text("prof_display_name", "Robin"),
            text("prof_pronouns", ""),
            text("prof_bio", bio),
            text("prof_location", ""),
            text("prof_birthday", ""),
        ]
    };

    let id = format!("form:profile-edit:{version}");
    let shown = bot.send(MEMBER, &id, &answers("I grow tomatoes")).await;
    assert!(shown.contains("Saved your profile"), "{shown}");
    assert_eq!(saved_bio(&bot).await.as_deref(), Some("I grow tomatoes"));

    // The same version again: it is out of date now, so it must not undo the newer profile.
    let shown = bot.send(MEMBER, &id, &answers("I grow basil")).await;
    assert_gives_back(&shown, "I grow basil");
    assert_eq!(saved_bio(&bot).await.as_deref(), Some("I grow tomatoes"));
}

#[tokio::test]
async fn a_profile_is_only_cleared_when_the_box_is_ticked() {
    let bot = Bot::start().await;
    save_profile(&bot, "Old bio").await;
    let id = format!("form:profile-clear:{}", profile_version(&bot).await);

    let shown = bot
        .send(MEMBER, &id, &[tick("prof_clear_confirm", false)])
        .await;
    assert!(shown.contains("was not changed"), "{shown}");
    assert_eq!(bot.count("member_profiles").await, 1);

    let shown = bot
        .send(MEMBER, &id, &[tick("prof_clear_confirm", true)])
        .await;
    assert!(shown.contains("has been removed"), "{shown}");
    assert_eq!(saved_bio(&bot).await, None);
}

// ------------------------------------------------------------------------------ Welcoming

#[tokio::test]
async fn someone_in_the_waiting_room_is_approved() {
    let bot = Bot::start().await;
    let shown = bot
        .send(
            HELPER,
            &format!("form:approve:{WAITING}"),
            &[
                text("wr_approve_pronouns", "they/them"),
                text("wr_approve_pref_name", "Sky"),
            ],
        )
        .await;

    assert!(shown.contains("Approved"), "{shown}");
    let edits = bot.asked(&format!("PATCH guilds/{GUILD}/members/{WAITING}"));
    let nickname = edits[0]["nick"].as_str().unwrap();
    assert!(
        nickname.contains("Sky") && nickname.contains("they/them"),
        "{nickname}"
    );
    let role = |change: &str, role: u64| {
        let request = format!("{change} guilds/{GUILD}/members/{WAITING}/roles/{role}");
        bot.asked(&request).len()
    };
    assert_eq!(role("PUT", ROLE_MEMBER), 1);
    assert_eq!(role("PUT", ROLE_NEWCOMER), 1);
    assert_eq!(role("DELETE", ROLE_UNAPPROVED), 1);
    assert_eq!(
        bot.audit_log().await,
        [(
            "onboarding.member_approved".to_string(),
            Some(HELPER as i64),
            Some(WAITING as i64)
        )]
    );
}

/// A lot can happen between opening the form and sending it.
#[tokio::test]
async fn only_someone_who_is_still_waiting_is_approved() {
    let bot = Bot::start().await;
    for (person, why) in [
        (STRANGER, "isn't in the server anymore"),
        (BOT, "Bots don't need approval"),
        (OWNER, "owner doesn't need approval"),
        (SCREENING, "hasn't accepted the server's rules"),
        (GUEST, "temporary access"),
        (MEMBER, "already approved"),
        (MUTED, "has a restricted role now"),
        (HOST, "isn't in the waiting room anymore"),
    ] {
        let id = format!("form:approve:{person}");
        let answers = [text("wr_approve_pronouns", "they/them")];
        let shown = bot.send(HELPER, &id, &answers).await;
        assert!(shown.contains(why), "{shown}");
        assert_gives_back(&shown, "they/them");
        bot.assert_nothing_happened(why).await;
    }
}

/// The role or channel may have been removed from the settings while the form was open. Then not
/// even the nickname may change.
#[tokio::test]
async fn nobody_is_approved_while_approval_is_not_fully_set_up() {
    for missing in [
        "approval_member_role_id",
        "approval_unapproved_role_id",
        "approval_waiting_room_channel_id",
    ] {
        let bot = Bot::start().await;
        db::guilds::upsert_guild(&bot.state.pool, GUILD, "Northwind", None, true)
            .await
            .unwrap();
        let settings = UpdateGuildSettings {
            approval_enabled: Some(true),
            cleared_fields: vec![missing.to_string()],
            ..Default::default()
        };
        db::settings::upsert_guild_settings(&bot.state.pool, GUILD, &settings)
            .await
            .unwrap();
        bot.state.invalidate_guild_config(GUILD);

        let id = format!("form:approve:{WAITING}");
        let answers = [text("wr_approve_pronouns", "they/them")];
        let shown = bot.send(HELPER, &id, &answers).await;
        assert!(shown.contains("not fully set up"), "{missing}: {shown}");
        assert_gives_back(&shown, "they/them");
        bot.assert_nothing_happened(missing).await;
    }
}

#[tokio::test]
async fn a_nickname_that_can_not_be_set_is_given_back() {
    let bot = Bot::start().await;
    let nickname = format!("PATCH guilds/{GUILD}/members/{WAITING}");
    bot.trouble(&nickname, StatusCode::FORBIDDEN, 1);
    let shown = bot
        .send(
            HELPER,
            &format!("form:approve:{WAITING}"),
            &[
                text("wr_approve_pronouns", "they/them"),
                text("wr_approve_pref_name", "Sky"),
            ],
        )
        .await;

    assert!(shown.contains("Approved"), "{shown}");
    assert!(shown.contains("nickname wasn't changed"), "{shown}");
    assert_gives_back(&shown, "Sky");
    let given = format!("PUT guilds/{GUILD}/members/{WAITING}/roles/{ROLE_MEMBER}");
    assert_eq!(bot.asked(&given).len(), 1);
}

/// A name without pronouns used to be ignored without a word.
#[tokio::test]
async fn a_preferred_name_without_pronouns_is_given_back() {
    let bot = Bot::start().await;
    let shown = bot
        .send(
            HELPER,
            &format!("form:approve:{WAITING}"),
            &[
                text("wr_approve_pronouns", ""),
                text("wr_approve_pref_name", "Sky"),
            ],
        )
        .await;

    assert_gives_back(&shown, "Sky");
    bot.assert_nothing_happened("a name without pronouns").await;
}

fn graduating(people: &[u64], announce: bool, dm: bool, note: &str) -> [Value; 4] {
    [
        picked("ww_grad_users", people),
        tick("ww_grad_announce", announce),
        tick("ww_grad_dm", dm),
        text("ww_grad_note", note),
    ]
}

fn newcomer_role_of(person: u64) -> String {
    format!("DELETE guilds/{GUILD}/members/{person}/roles/{ROLE_NEWCOMER}")
}

#[tokio::test]
async fn a_newcomer_graduates() {
    let bot = Bot::start().await;
    let note = "Thanks for all the playlists";
    let answers = graduating(&[NEWCOMER], true, true, note);
    let shown = bot.send(HOST, "form:graduate", &answers).await;

    assert!(shown.contains("Graduated **newcomer**"), "{shown}");
    assert!(shown.contains("DMed 1/1"), "{shown}");
    assert!(!shown.contains(TYPED), "{shown}");
    assert_eq!(bot.asked(&newcomer_role_of(NEWCOMER)).len(), 1);
    for channel in [GENERAL, DIRECT_MESSAGE] {
        let sent = bot.asked(&format!("POST channels/{channel}/messages"));
        assert_eq!(sent.len(), 1);
        assert!(sent[0].to_string().contains(note), "{sent:?}");
    }
    assert_eq!(bot.history().await, [("graduate".to_string(), HOST as i64)]);
    assert_eq!(
        bot.audit_log().await,
        [(
            "onboarding.member_graduated".to_string(),
            Some(HOST as i64),
            Some(NEWCOMER as i64)
        )]
    );
}

/// Everyone who was picked is accounted for, and only those who are off the list leave it.
#[tokio::test]
async fn one_newcomer_who_can_not_graduate_does_not_hold_up_the_rest() {
    let bot = Bot::start().await;
    let mut list = open_list(&bot, HOST);
    bot.trouble(&newcomer_role_of(SECOND_NEWCOMER), StatusCode::FORBIDDEN, 1);
    let people = [SECOND_NEWCOMER, NEWCOMER, MEMBER, STRANGER];
    let answers = graduating(&people, true, false, "Well done");
    let id = format!("form:graduate~{LIST}");
    let shown = bot.send(HOST, &id, &answers).await;

    assert!(shown.contains("Graduated **newcomer** ·"), "{shown}");
    let refused = format!("Still a newcomer: <@{SECOND_NEWCOMER}>. The role couldn't be removed");
    assert!(shown.contains(&refused), "{shown}");
    let others = format!("Not a newcomer anymore: <@{MEMBER}>, <@{STRANGER}>");
    assert!(shown.contains(&others), "{shown}");
    assert_gives_back(&shown, "Well done");
    let off_the_list = [NEWCOMER, MEMBER, STRANGER].map(UserId::new);
    assert_eq!(list.try_recv().unwrap(), off_the_list);
}

#[tokio::test]
async fn a_graduation_note_that_reached_nobody_is_given_back() {
    for (channel, problem) in [
        (GENERAL, "couldn't post celebration card"),
        (DIRECT_MESSAGE, "DMed 0/1"),
    ] {
        let bot = Bot::start().await;
        let request = format!("POST channels/{channel}/messages");
        bot.trouble(&request, StatusCode::FORBIDDEN, 9);
        let answers = graduating(&[NEWCOMER], true, true, "Well done");
        let shown = bot.send(HOST, "form:graduate", &answers).await;

        assert!(shown.contains("Graduated **newcomer**"), "{shown}");
        assert!(shown.contains(problem), "{shown}");
        assert_gives_back(&shown, "Well done");
    }
}

/// With both boxes unticked, nobody would ever see the note.
#[tokio::test]
async fn a_graduation_note_with_nowhere_to_go_stops_the_graduation() {
    let bot = Bot::start().await;
    let answers = graduating(&[NEWCOMER], false, false, "Well done");
    let shown = bot.send(HOST, "form:graduate", &answers).await;
    assert!(shown.contains("Nobody was graduated yet"), "{shown}");
    assert_gives_back(&shown, "Well done");
    bot.assert_nothing_happened("a note with nowhere to go")
        .await;

    let answers = graduating(&[NEWCOMER], false, false, "");
    let shown = bot.send(HOST, "form:graduate", &answers).await;
    assert_eq!(shown, "🎓 Graduated **newcomer**!");
}

#[tokio::test]
async fn nobody_graduates_twice() {
    let bot = Bot::start().await;
    let answers = graduating(&[MEMBER, STRANGER], true, true, "Well done");
    let shown = bot.send(HOST, "form:graduate", &answers).await;
    assert!(shown.contains("there was nothing to do"), "{shown}");
    assert_gives_back(&shown, "Well done");
    bot.assert_nothing_happened("graduating nobody").await;
}

fn queue_action(person: u64, action: &str, note: &str) -> [Value; 3] {
    [
        picked("ww_queue_user", &[person]),
        picked_text("ww_queue_action", action),
        text("ww_queue_note", note),
    ]
}

async fn saved_note(bot: &Bot) -> String {
    sqlx::query_scalar("SELECT notes FROM welcome_queue_items")
        .fetch_one(&bot.state.pool)
        .await
        .unwrap()
}

/// Two hosts can write about the same newcomer without knowing it.
#[tokio::test]
async fn a_handoff_note_is_never_replaced_unseen() {
    let bot = Bot::start().await;
    let send = async |action: &str, note: &str| {
        let answers = queue_action(NEWCOMER, action, note);
        bot.send(HOST, "form:welcome-queue", &answers).await
    };
    let shown = send("note", "Plays bass").await;
    assert!(shown.contains("Saved the handoff note"), "{shown}");
    assert!(!shown.contains("was there before"), "{shown}");

    // Saying nothing about the note leaves it alone.
    let shown = send("claim", "").await;
    assert!(shown.contains("Claimed"), "{shown}");
    assert_eq!(saved_note(&bot).await, "Plays bass");

    let shown = send("note", "Plays drums").await;
    assert!(shown.contains("was there before"), "{shown}");
    assert!(shown.contains("```\nPlays bass\n```"), "{shown}");
    assert_eq!(saved_note(&bot).await, "Plays drums");

    let shown = send("note", "").await;
    assert!(shown.contains("Cleared the handoff note"), "{shown}");
    assert!(shown.contains("```\nPlays drums\n```"), "{shown}");
    assert_eq!(saved_note(&bot).await, "");
}

#[tokio::test]
async fn a_note_comes_back_when_the_newcomer_can_not_be_claimed() {
    let bot = Bot::start().await;
    let answers = queue_action(NEWCOMER, "claim", "");
    bot.send(ADMIN, "form:welcome-queue", &answers).await;

    let answers = queue_action(NEWCOMER, "claim", "Plays bass");
    let shown = bot.send(HOST, "form:welcome-queue", &answers).await;
    let taken = format!("already claimed by <@{ADMIN}>");
    assert!(shown.contains(&taken), "{shown}");
    assert_gives_back(&shown, "Plays bass");
}

#[tokio::test]
async fn someone_who_is_no_longer_a_newcomer_is_not_put_in_the_queue() {
    let bot = Bot::start().await;
    let answers = queue_action(MEMBER, "claim", "Plays bass");
    let shown = bot.send(HOST, "form:welcome-queue", &answers).await;
    assert!(shown.contains("isn't a newcomer anymore"), "{shown}");
    assert_gives_back(&shown, "Plays bass");
    bot.assert_nothing_happened("claiming a member").await;
}

#[tokio::test]
async fn a_newcomer_is_claimed_and_the_note_is_kept() {
    let bot = Bot::start().await;
    db::onboarding::welcome_queue::enqueue_welcome_item(&bot.state.pool, GUILD, NEWCOMER, None)
        .await
        .unwrap();
    let shown = bot
        .send(
            HOST,
            "form:welcome-queue",
            &[
                picked("ww_queue_user", &[NEWCOMER]),
                picked_text("ww_queue_action", "claim"),
                text("ww_queue_note", "Plays bass, looking for a band"),
            ],
        )
        .await;

    assert!(shown.contains("Claimed"), "{shown}");
    let saved: (String, Option<i64>, String) =
        sqlx::query_as("SELECT status, claimed_by, notes FROM welcome_queue_items")
            .fetch_one(&bot.state.pool)
            .await
            .unwrap();
    assert_eq!(
        saved,
        (
            "claimed".to_string(),
            Some(HOST as i64),
            "Plays bass, looking for a band".to_string()
        )
    );
}

// -------------------------------------------------------------------------- Administration

#[tokio::test]
async fn xp_is_only_reset_when_the_box_is_ticked() {
    let bot = Bot::start().await;
    sqlx::query("INSERT INTO users (user_id, guild_id, xp, level) VALUES ($1, $2, 5000, 7)")
        .bind(MEMBER as i64)
        .bind(GUILD as i64)
        .execute(&bot.state.pool)
        .await
        .unwrap();
    let xp = async || -> i64 {
        sqlx::query_scalar("SELECT xp FROM users WHERE user_id = $1")
            .bind(MEMBER as i64)
            .fetch_one(&bot.state.pool)
            .await
            .unwrap()
    };

    let shown = bot
        .send(
            ADMIN,
            &format!("form:xp-reset:{MEMBER}"),
            &[
                text("xp_reset_reason", "Earned with a script"),
                tick("xp_reset_confirm", false),
            ],
        )
        .await;
    assert_gives_back(&shown, "Earned with a script");
    assert_eq!(xp().await, 5000);

    let shown = bot
        .send(
            ADMIN,
            &format!("form:xp-reset:{MEMBER}"),
            &[
                text("xp_reset_reason", "Earned with a script"),
                tick("xp_reset_confirm", true),
            ],
        )
        .await;
    assert!(shown.contains("Reset **member**"), "{shown}");
    assert_eq!(xp().await, 0);
    let audited: (i64, i64, String) =
        sqlx::query_as("SELECT actor_id, target_user_id, details::text FROM admin_audit_logs")
            .fetch_one(&bot.state.pool)
            .await
            .unwrap();
    assert_eq!((audited.0, audited.1), (ADMIN as i64, MEMBER as i64));
    assert!(audited.2.contains("Earned with a script"), "{audited:?}");
}

async fn excluded(bot: &Bot, column: &str) -> String {
    let query = format!("SELECT {column} FROM guild_settings");
    sqlx::query_scalar::<_, Option<String>>(sqlx::AssertSqlSafe(query))
        .fetch_one(&bot.state.pool)
        .await
        .unwrap()
        .unwrap_or_default()
}

#[tokio::test]
async fn a_channel_stops_giving_xp() {
    let bot = Bot::start().await;
    let shown = bot
        .send(
            ADMIN,
            "form:xp-exclusions",
            &[
                choice("xp_excl_action", "add"),
                picked("xp_excl_target", &[GENERAL]),
            ],
        )
        .await;

    assert!(shown.contains("to the no-XP list"), "{shown}");
    let saved = excluded(&bot, "xp_excluded_channel_ids").await;
    assert!(saved.contains(&GENERAL.to_string()), "{saved}");
}

#[tokio::test]
async fn a_list_of_channels_only_takes_channels_from_this_server() {
    let bot = Bot::start().await;
    for (id, field, channels, why) in [
        (
            "form:xp-exclusions",
            "xp_excl_target",
            vec![ELSEWHERE],
            "couldn't find that channel",
        ),
        (
            "form:skip-list",
            "sam_skip_channels",
            vec![ELSEWHERE],
            "Couldn't find **1** item",
        ),
        (
            "form:skip-list",
            "sam_skip_channels",
            vec![],
            "at least one channel",
        ),
    ] {
        let shown = bot.send(ADMIN, id, &[picked(field, &channels)]).await;
        assert!(shown.contains(why), "{shown}");
        bot.assert_nothing_happened(id).await;
    }
}

/// The second channel is one the bot can't see. Discord describes it along with the form.
#[tokio::test]
async fn channels_are_added_to_the_skip_list() {
    let bot = Bot::start().await;
    let shown = bot
        .send(
            ADMIN,
            "form:skip-list",
            &[
                choice("sam_skip_action", "add"),
                picked("sam_skip_channels", &[GENERAL, HIDDEN]),
            ],
        )
        .await;

    assert!(shown.contains("Added **2** items"), "{shown}");
    let saved = excluded(&bot, "sam_excluded_channel_ids").await;
    assert!(
        saved.contains(&GENERAL.to_string()) && saved.contains(&HIDDEN.to_string()),
        "{saved}"
    );
}

// ------------------------------------------------------------------- Who may send which form

/// Every form for staff, filled in well enough that only the sender's role stands in the way.
fn staff_forms() -> Vec<(String, Vec<Value>)> {
    let words = "Words worth keeping";
    vec![
        (
            format!("form:warn:{NEWCOMER}"),
            vec![text("dossier_warn_reason", words)],
        ),
        (
            format!("form:warn-msg:{NEWCOMER}:{GENERAL}:{MESSAGE}:0"),
            vec![
                text("msg_warn_reason", words),
                tick("msg_warn_delete", true),
            ],
        ),
        (
            format!("form:note:{NEWCOMER}"),
            vec![text("dossier_note_body", words)],
        ),
        (
            format!("form:timeout:{NEWCOMER}"),
            vec![text("dossier_timeout_reason", words)],
        ),
        (
            format!("form:untimeout:{TIMED_OUT}"),
            vec![text("dossier_untimeout_reason", words)],
        ),
        (
            format!("form:kick:{NEWCOMER}"),
            vec![text("kick_modal_reason", words)],
        ),
        (
            format!("form:ban:{NEWCOMER}"),
            vec![text("ban_modal_reason", words)],
        ),
        (
            format!("form:xp-reset:{NEWCOMER}"),
            vec![
                text("xp_reset_reason", words),
                tick("xp_reset_confirm", true),
            ],
        ),
        (
            "form:xp-exclusions".to_string(),
            vec![picked("xp_excl_target", &[GENERAL]), text("words", words)],
        ),
        (
            "form:skip-list".to_string(),
            vec![
                picked("sam_skip_channels", &[GENERAL]),
                text("words", words),
            ],
        ),
        (
            format!("form:approve:{WAITING}"),
            vec![text("wr_approve_pronouns", words)],
        ),
        (
            "form:graduate".to_string(),
            vec![
                picked("ww_grad_users", &[NEWCOMER]),
                text("ww_grad_note", words),
            ],
        ),
        (
            "form:welcome-queue".to_string(),
            vec![
                picked("ww_queue_user", &[NEWCOMER]),
                picked_text("ww_queue_action", "note"),
                text("ww_queue_note", words),
            ],
        ),
        (
            "form:resolve:1".to_string(),
            vec![text("resolve_note", words)],
        ),
    ]
}

/// Whoever sends the form is checked at that moment. Discord says which roles they have now, and
/// that counts even when the bot still remembers the roles they had before.
#[tokio::test]
async fn someone_who_lost_their_role_can_no_longer_send_a_staff_form() {
    let bot = Bot::start().await;
    let mut demoted = members()
        .into_iter()
        .find(|member| member.user.id.get() == ADMIN)
        .unwrap();
    demoted.roles = serde_json::from_value(json!([ROLE_MEMBER.to_string()])).unwrap();

    for (id, answers) in staff_forms() {
        let shown = bot.send_as(&demoted, &id, &answers).await;
        assert!(
            shown.contains("changed, so nothing was saved"),
            "{id}: {shown}"
        );
        assert_gives_back(&shown, "Words worth keeping");
        bot.assert_nothing_happened(&id).await;
    }
}

/// Being a moderator to the bot isn't enough for what Discord has its own permission for, and
/// nobody gets around that by writing an ID themselves.
#[tokio::test]
async fn everyone_can_only_send_the_forms_that_go_with_their_role() {
    let bot = Bot::start().await;
    let moderating = ["warn", "warn-msg", "note", "approve", "resolve"];
    let removing = ["timeout", "untimeout", "kick", "ban"];
    let welcoming = ["graduate", "welcome-queue"];
    for (sender, allowed) in [
        (MEMBER, vec![]),
        (HOST, welcoming.to_vec()),
        (HELPER, moderating.to_vec()),
        (MODERATOR, [&moderating[..], &removing[..]].concat()),
    ] {
        for (id, answers) in staff_forms() {
            let kind = id.split(':').nth(1).unwrap();
            if allowed.contains(&kind) {
                continue;
            }
            let shown = bot.send(sender, &id, &answers).await;
            let what = format!("{id} from {sender}");
            assert!(
                shown.contains("changed, so nothing was saved"),
                "{what}: {shown}"
            );
            assert_gives_back(&shown, "Words worth keeping");
            bot.assert_nothing_happened(&what).await;
        }
    }
}

/// The ID comes from outside, so someone could write one themselves.
#[tokio::test]
async fn a_moderator_can_not_act_on_someone_above_them() {
    let bot = Bot::start().await;
    for (id, field) in [
        (format!("form:warn:{ADMIN}"), "dossier_warn_reason"),
        (format!("form:warn:{BOT}"), "dossier_warn_reason"),
        (
            format!("form:warn-msg:{ADMIN}:{GENERAL}:{MESSAGE}:0"),
            "msg_warn_reason",
        ),
        (format!("form:timeout:{ADMIN}"), "dossier_timeout_reason"),
        (
            format!("form:timeout:{MODERATOR}"),
            "dossier_timeout_reason",
        ),
        (
            format!("form:untimeout:{ADMIN}"),
            "dossier_untimeout_reason",
        ),
        (format!("form:kick:{ADMIN}"), "kick_modal_reason"),
        (format!("form:ban:{ADMIN}"), "ban_modal_reason"),
        (format!("form:ban:{MODERATOR}"), "ban_modal_reason"),
        (format!("form:ban:{BOT}"), "ban_modal_reason"),
        (format!("form:note:{ADMIN}"), "dossier_note_body"),
    ] {
        let answers = [text(field, "Words worth keeping")];
        let shown = bot.send(MODERATOR, &id, &answers).await;
        assert_gives_back(&shown, "Words worth keeping");
        bot.assert_nothing_happened(&id).await;
    }
}

// -------------------------------------------------------------------- When things go wrong

fn warning() -> (String, [Value; 1]) {
    (
        format!("form:warn:{MEMBER}"),
        [text("dossier_warn_reason", "Posted an ad")],
    )
}

#[tokio::test]
async fn a_form_that_arrives_twice_is_only_handled_once() {
    for accepting in [Accepting::Works, Accepting::AnswerLost] {
        let bot = Bot::start_with(accepting, &[]).await;
        let (id, answers) = warning();
        let form = form(&person(HELPER), &id, &answers);
        let shown = bot.receive(&form).await;
        assert!(shown.contains("Logged"), "{shown}");
        let shown = bot.receive(&form).await;
        assert_eq!(shown, "", "{accepting:?}");
        assert_eq!(bot.count("warnings").await, 1, "{accepting:?}");
    }
}

/// The form is still on the person's screen with their words in it, and they can send it again. If
/// the bot carried on anyway, they would do it twice.
#[tokio::test]
async fn nothing_happens_when_discord_did_not_accept_the_form() {
    for accepting in [Accepting::TooLate, Accepting::NeverArrives] {
        let bot = Bot::start_with(accepting, &[]).await;
        let (id, answers) = warning();
        let shown = bot.send(HELPER, &id, &answers).await;

        assert_eq!(shown, "", "{accepting:?}");
        bot.assert_nothing_happened(&format!("{accepting:?}")).await;
    }
}

/// The form has closed on the person's screen, so by now the bot is the only one with their words.
#[tokio::test]
async fn a_form_is_handled_when_only_discords_answer_got_lost() {
    let bot = Bot::start_with(Accepting::AnswerLost, &[]).await;
    bot.trouble("GET webhooks/", StatusCode::BAD_GATEWAY, 1);
    let (id, answers) = warning();
    let shown = bot.send(HELPER, &id, &answers).await;

    assert!(shown.contains("Logged"), "{shown}");
    assert_eq!(bot.count("warnings").await, 1);
}

/// By then it's too late to send the form again, so the bot has to keep trying.
#[tokio::test]
async fn a_bad_connection_does_not_lose_the_answer() {
    let bot = Bot::start().await;
    let member = format!("GET guilds/{GUILD}/members/{MEMBER}");
    bot.trouble(&member, StatusCode::BAD_GATEWAY, 1);
    bot.trouble("PATCH webhooks/", StatusCode::SERVICE_UNAVAILABLE, 2);
    let (id, answers) = warning();
    let shown = bot.send(HELPER, &id, &answers).await;

    assert_eq!(shown.matches("Logged").count(), 1, "{shown}");
    assert_eq!(bot.count("warnings").await, 1);
}

/// "They left" would be a guess, and a moderator may act on it.
#[tokio::test]
async fn a_failed_lookup_is_not_mistaken_for_someone_who_left() {
    let bot = Bot::start().await;
    let member = format!("GET guilds/{GUILD}/members/{MEMBER}");
    bot.trouble(&member, StatusCode::FORBIDDEN, 1);
    let (id, answers) = warning();
    let shown = bot.send(HELPER, &id, &answers).await;

    assert!(shown.contains("Couldn't look that person up"), "{shown}");
    assert_gives_back(&shown, "Posted an ad");
    bot.assert_nothing_happened("a failed lookup").await;
}

/// Just after a restart, Discord hasn't told the bot about its servers yet.
#[tokio::test]
async fn a_form_waits_until_the_bot_has_finished_starting() {
    let mut bot = Bot::start().await;
    bot.cache = Arc::new(empty_cache());
    let cache = Arc::clone(&bot.cache);
    let discord = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        cache.update(&mut server(&members(), Permissions::ADMINISTRATOR));
    });
    let (id, answers) = warning();
    let shown = bot.send(HELPER, &id, &answers).await;

    assert!(discord.is_finished());
    assert!(shown.contains("Logged"), "{shown}");
}

const LIST: u64 = 1_810_000_000_000_000_001;

/// A list this person has open on their screen, and what it hears from its forms.
fn open_list(bot: &Bot, owner: u64) -> mpsc::UnboundedReceiver<Vec<UserId>> {
    let (tell_list, forms_done) = mpsc::unbounded_channel();
    bot.state.open_lists.insert((LIST, owner), tell_list);
    forms_done
}

/// The list may still be open, or have closed while someone was typing. The form works either way.
#[tokio::test]
async fn the_list_a_form_came_from_is_told_when_it_is_still_open() {
    const UP_TO_DATE: &str = "The view above is up to date";
    let bot = Bot::start().await;
    let mut list = open_list(&bot, HELPER);
    let answers = [text("wr_approve_pronouns", "they/them")];
    let shown = bot
        .send(HELPER, &format!("form:approve:{WAITING}~{LIST}"), &answers)
        .await;
    assert!(shown.contains(UP_TO_DATE), "{shown}");
    assert_eq!(list.try_recv().unwrap(), [UserId::new(WAITING)]);

    drop(list);
    let (id, answers) = warning();
    let shown = bot.send(HELPER, &format!("{id}~{LIST}"), &answers).await;
    assert!(shown.contains("Logged"), "{shown}");
    assert!(!shown.contains(UP_TO_DATE), "{shown}");
}

/// Such as one from before an update. It used to close without a word.
#[tokio::test]
async fn a_form_that_nothing_recognizes_gives_the_words_back() {
    let bot = Bot::start().await;
    let answers = [text("ww_grad_note", "Words worth keeping")];
    let form = form(&person(HOST), "ww_suggest_grad_modal", &answers);
    let shown = bot
        .shown_by(answer_unrecognized_form(&bot.http, &bot.state, &form))
        .await;
    assert!(shown.contains("before the bot was updated"), "{shown}");
    assert_gives_back(&shown, "Words worth keeping");
    bot.assert_nothing_happened("an old form").await;
}

#[tokio::test]
async fn the_words_come_back_when_the_person_has_left() {
    let bot = Bot::start().await;
    let words = "First line\nSecond line with ```code``` in it";
    let shown = bot
        .send(
            MODERATOR,
            &format!("form:warn:{STRANGER}"),
            &[text("dossier_warn_reason", words)],
        )
        .await;

    assert!(shown.contains("isn't in the server anymore"), "{shown}");
    assert!(shown.contains(TYPED), "{shown}");
    let without_invisible = shown.replace('\u{200B}', "");
    assert!(without_invisible.contains(words), "{shown}");
    bot.assert_nothing_happened("a warning for someone who left")
        .await;
}

#[tokio::test]
async fn an_id_that_can_not_be_read_gives_the_words_back() {
    let bot = Bot::start().await;
    for id in [
        "form:warn".to_string(),
        "form:from-an-older-version:1".to_string(),
        format!("form:ban:{MEMBER}:0"),
        format!("form:kick:{MEMBER}:extra"),
    ] {
        let answers = [text("reason", "Words worth keeping")];
        let shown = bot.send(OWNER, &id, &answers).await;
        assert!(
            shown.contains("before the bot was updated"),
            "{id}: {shown}"
        );
        assert_gives_back(&shown, "Words worth keeping");
        bot.assert_nothing_happened(&id).await;
    }
}

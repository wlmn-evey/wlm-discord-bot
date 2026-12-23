//! Everything that is waiting for someone on the team (`GET /api/waiting`), and the pages that have
//! to agree with it.

mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::{ChannelType, GuildMemberRemoveEvent, Member, Permissions, Timestamp};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::ask_mod::NewAskModMessage;
use wlm_discord_bot::db::onboarding::welcome_queue;
use wlm_discord_bot::db::settings::UpdateGuildSettings;
use wlm_discord_bot::state::AppState;

use common::{
    MockDiscordGuildSpec, MockDiscordServer, create_signed_session_cookie, mock_discord_channel,
    mock_discord_member, mock_discord_role, test_pool,
};

const GUILD: u64 = 1_420_000_000_000_000_001;
const OTHER_GUILD: u64 = 1_420_000_000_000_000_002;

const BOT: u64 = 1_420_000_000_000_000_100;
const OWNER: u64 = 1_420_000_000_000_000_101;
const ADMIN: u64 = 1_420_000_000_000_000_102;
const MODERATOR: u64 = 1_420_000_000_000_000_103;
const OTHER_MODERATOR: u64 = 1_420_000_000_000_000_104;
const HOST: u64 = 1_420_000_000_000_000_105;
const OTHER_HOST: u64 = 1_420_000_000_000_000_106;
const MEMBER: u64 = 1_420_000_000_000_000_107;
const NEWCOMER: u64 = 1_420_000_000_000_000_108;
const WAITING: u64 = 1_420_000_000_000_000_109;
/// Someone who isn't in the server anymore.
const LEFT: u64 = 1_420_000_000_000_000_199;
/// The bot itself is behind this one.
const AUTOMOD: u64 = 0;

const ROLE_BOT: u64 = 1_520_000_000_000_000_090;
const ROLE_ADMIN: u64 = 1_520_000_000_000_000_080;
const ROLE_MODERATOR: u64 = 1_520_000_000_000_000_070;
const ROLE_HOST: u64 = 1_520_000_000_000_000_060;
const ROLE_MEMBER: u64 = 1_520_000_000_000_000_050;
const ROLE_NEWCOMER: u64 = 1_520_000_000_000_000_040;
const ROLE_UNAPPROVED: u64 = 1_520_000_000_000_000_030;
const ROLE_MUTED: u64 = 1_520_000_000_000_000_020;

const GENERAL: u64 = 1_620_000_000_000_000_001;
const WAITING_ROOM: u64 = 1_620_000_000_000_000_002;

const EVERY_KIND: [&str; 14] = [
    "flag",
    "ask_mod",
    "appeal",
    "welcome_help",
    "announcement",
    "privacy_request",
    "waiting_room",
    "newcomer",
    "question",
    "answer",
    "suggestion",
    "automod_suggestion",
    "graduation",
    "lock",
];

/// The kinds that can only be checked with Discord's help.
const FROM_DISCORD: [&str; 3] = ["waiting_room", "newcomer", "graduation"];

/// Everything was checked.
const NO_GAPS: [(&str, &str); 0] = [];

struct Server {
    state: AppState,
    website: Router,
    discord: Option<MockDiscordServer>,
}

impl Server {
    /// With the whole team in it, everything switched on, and nothing to do.
    async fn start() -> Self {
        Self::with_people(vec![]).await
    }

    async fn with_people(people: Vec<Member>) -> Self {
        let server = Self::without_discord().await;
        let mut members = vec![
            member(BOT, "wlm-test-bot", &[ROLE_BOT]),
            member(OWNER, "Olive", &[]),
            member(ADMIN, "Ada", &[ROLE_ADMIN]),
            member(MODERATOR, "Mo", &[ROLE_MODERATOR, ROLE_MEMBER]),
            member(OTHER_MODERATOR, "Max", &[ROLE_MODERATOR, ROLE_MEMBER]),
            member(HOST, "Hana", &[ROLE_HOST, ROLE_MEMBER]),
            member(OTHER_HOST, "Hugo", &[ROLE_HOST, ROLE_MEMBER]),
            member(MEMBER, "Robin (they/them)", &[ROLE_MEMBER]),
        ];
        members[0].user.set_bot(true);
        members.extend(people);

        let role = |id, name, position, permissions| {
            mock_discord_role(GUILD, id, name, position, permissions, false)
        };
        let none = Permissions::empty();
        let guild = MockDiscordGuildSpec {
            guild_id: GUILD,
            name: "Northwind".to_string(),
            owner_id: OWNER,
            features: vec![],
            rules_channel_id: None,
            roles: vec![
                role(GUILD, "@everyone", 0, Permissions::VIEW_CHANNEL),
                role(ROLE_MUTED, "Muted", 1, none),
                role(ROLE_UNAPPROVED, "Unapproved", 2, none),
                role(ROLE_NEWCOMER, "New In Town", 3, none),
                role(ROLE_MEMBER, "Member", 4, none),
                role(ROLE_HOST, "Welcome Wagon", 5, none),
                role(
                    ROLE_MODERATOR,
                    "Moderator",
                    6,
                    Permissions::MODERATE_MEMBERS,
                ),
                role(ROLE_ADMIN, "Admin", 7, Permissions::ADMINISTRATOR),
                role(ROLE_BOT, "Bot", 8, Permissions::ADMINISTRATOR),
            ],
            members,
            channels: [(GENERAL, "general"), (WAITING_ROOM, "waiting-room")]
                .map(|(id, name)| {
                    mock_discord_channel(GUILD, id, ChannelType::Text, name, None, 0, vec![])
                })
                .to_vec(),
        };
        let discord = MockDiscordServer::spawn(BOT, vec![guild]).await;
        discord.attach_to(&server.state).await;
        server.state.set_whole_member_list(GUILD, true);
        Self {
            discord: Some(discord),
            ..server
        }
    }

    /// The website works, but the bot isn't connected.
    async fn without_discord() -> Self {
        let pool = test_pool().await;
        let env = HashMap::from([
            ("GUILD_ID".to_string(), GUILD.to_string()),
            ("ALLOWED_GUILD_IDS".to_string(), GUILD.to_string()),
            ("SESSION_SECRET".to_string(), "waiting-list-".repeat(8)),
        ]);
        db::guilds::upsert_guild(&pool, GUILD, "Northwind", None, true)
            .await
            .unwrap();
        let state = AppState::new(
            pool,
            AppConfig::from_map(&env),
            vec![],
            CancellationToken::new(),
        );
        let server = Self {
            website: api::build_router(state.clone()),
            state,
            discord: None,
        };
        server
            .change_settings(UpdateGuildSettings {
                approval_enabled: Some(true),
                approval_waiting_room_channel_id: Some(WAITING_ROOM),
                approval_unapproved_role_id: Some(ROLE_UNAPPROVED),
                approval_member_role_id: Some(ROLE_MEMBER),
                approval_existing_member_policy: Some("new_joins_only".to_string()),
                approval_grandfathered_before: Some(Some(ago(Duration::days(100)))),
                restricted_role_ids: Some(vec![ROLE_MUTED.to_string()]),
                welcome_wagon_enabled: Some(true),
                welcome_wagon_role_id: Some(ROLE_HOST),
                welcome_new_in_town_role_id: Some(ROLE_NEWCOMER),
                welcome_graduation_threshold: Some(10),
                flag_moderator_role_ids: Some(vec![ROLE_MODERATOR.to_string()]),
                ..Default::default()
            })
            .await;
        server
    }

    async fn change_settings(&self, settings: UpdateGuildSettings) {
        db::settings::upsert_guild_settings(self.pool(), GUILD, &settings)
            .await
            .unwrap();
        self.state.invalidate_guild_config(GUILD);
    }

    /// Someone deleted the role or channel, or never chose one.
    async fn unset(&self, setting: &str) {
        self.set(setting, "NULL").await;
    }

    /// Changes one setting and keeps the others.
    async fn set(&self, setting: &str, value: impl std::fmt::Display) {
        self.run(&format!("UPDATE guild_settings SET {setting} = {value}"))
            .await;
        self.state.invalidate_guild_config(GUILD);
    }

    fn pool(&self) -> &PgPool {
        &self.state.pool
    }

    fn discord(&self) -> &MockDiscordServer {
        self.discord.as_ref().expect("the bot is connected")
    }

    async fn leaves(&self, id: u64) {
        let mut event: GuildMemberRemoveEvent = serde_json::from_value(json!({
            "guild_id": GUILD.to_string(),
            "user": member(id, "gone", &[]).user,
        }))
        .unwrap();
        let discord = self.state.discord_handle().await.unwrap();
        discord.cache.update(&mut event);
    }

    async fn send(
        &self,
        who: u64,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        static SESSION: AtomicU64 = AtomicU64::new(1);
        let session = format!("session-{}", SESSION.fetch_add(1, Ordering::Relaxed));
        // Only used while the bot isn't connected. Otherwise their roles decide.
        let is_admin = who == ADMIN;
        let is_moderator = is_admin || [MODERATOR, OTHER_MODERATOR].contains(&who);
        let is_host = is_admin || [HOST, OTHER_HOST].contains(&who);
        let cookie = create_signed_session_cookie(
            &self.state,
            &session,
            who,
            is_admin,
            is_moderator,
            is_host,
        )
        .await;
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::COOKIE, cookie)
            .header("x-wlm-guild-id", GUILD.to_string())
            .header("x-requested-with", "fetch")
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .unwrap();
        let answer = self.website.clone().oneshot(request).await.unwrap();
        let status = answer.status();
        let bytes = answer.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn page(&self, who: u64, path: &str) -> Value {
        let (status, body) = self.send(who, Method::GET, path, None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        body
    }

    /// Checks that someone who isn't on the team gets nothing to see.
    async fn turns_away(&self, who: u64, path: &str) {
        let (status, answer) = self.send(who, Method::GET, path, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}: {answer}");
        assert_eq!(answer["code"], "staff_access_revoked", "{path}");
    }

    async fn list(&self, who: u64) -> List {
        let answer = self.page(who, "/api/waiting").await;
        assert_eq!(answer["guild_id"], GUILD.to_string());
        List(answer)
    }

    /// Runs a statement that adds a row, and gives back its number.
    async fn add(&self, statement: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(statement))
            .fetch_one(self.pool())
            .await
            .unwrap_or_else(|err| panic!("{statement}: {err}"))
    }

    async fn run(&self, statement: &str) {
        sqlx::raw_sql(sqlx::AssertSqlSafe(statement))
            .execute(self.pool())
            .await
            .unwrap_or_else(|err| panic!("{statement}: {err}"));
    }

    async fn flag(&self, severity: &str, when: &str) -> i64 {
        self.add(&format!(
            "INSERT INTO warnings (guild_id, channel_id, moderator_id, reason, warning_type, created_at)
             VALUES ({GUILD}, {GENERAL}, {MEMBER}, 'Slow down', '{severity}', '{when}') RETURNING id"
        ))
        .await
    }

    async fn inquiry(&self, when: &str) -> i64 {
        static THREAD: AtomicU64 = AtomicU64::new(1_720_000_000_000_000_001);
        let thread = THREAD.fetch_add(1, Ordering::Relaxed);
        let id = self
            .add(&format!(
                "INSERT INTO ask_mod_threads (guild_id, author_id, subject, initial_message,
                     parent_channel_id, thread_id, created_at, last_message_at, last_message_by)
                 VALUES ({GUILD}, {MEMBER}, 'Help', 'Can you help?', {GENERAL}, {thread}, '{when}',
                     '{when}', {MEMBER}) RETURNING id"
            ))
            .await;
        self.message(id, MEMBER, when).await;
        id
    }

    /// Someone writes in a private question, at this moment.
    async fn message(&self, inquiry: i64, who: u64, when: &str) {
        let is_staff = who != MEMBER;
        self.run(&format!(
            "INSERT INTO ask_mod_messages (inquiry_id, guild_id, author_id, author_name, is_staff,
                 content, created_at)
             VALUES ({inquiry}, {GUILD}, {who}, 'someone', {is_staff}, 'Hello', '{when}');
             UPDATE ask_mod_threads
             SET last_message_at = '{when}', last_message_by = {who},
                 last_staff_reply_at = CASE WHEN {is_staff} THEN '{when}' ELSE last_staff_reply_at END
             WHERE id = {inquiry}"
        ))
        .await;
    }

    async fn appeal(&self, target: u64, punished_by: u64, decide_by: &str) -> i64 {
        let case = self
            .add(&format!(
                "INSERT INTO moderation_logs (guild_id, action, target_user_id, moderator_id, reason)
                 VALUES ({GUILD}, 'warn', {target}, {punished_by}, 'Shouting') RETURNING id"
            ))
            .await;
        self.add(&format!(
            "INSERT INTO moderation_appeals (guild_id, case_id, appellant_id, original_moderator_id,
                 action, reason, timeout_at)
             VALUES ({GUILD}, {case}, {target}, {punished_by}, 'warn', 'I was not shouting',
                 '{decide_by}') RETURNING id"
        ))
        .await
    }

    async fn announcement(&self) -> i64 {
        let when = ago(Duration::hours(1));
        self.add(&format!(
            "INSERT INTO scheduled_messages (guild_id, channel_id, content, scheduled_at, created_by,
                 failed_at, failure_reason)
             VALUES ({GUILD}, {GENERAL}, 'Movie night starts at eight', '{when}', {ADMIN}, '{when}',
                 'Missing access') RETURNING id"
        ))
        .await
    }

    async fn privacy_request(&self, who: u64, when: &str) -> i64 {
        self.add(&format!(
            "INSERT INTO data_subject_requests (guild_id, discord_user_id, discord_username,
                 request_type, created_at)
             VALUES ({GUILD}, {who}, 'someone.example', 'access', '{when}') RETURNING id"
        ))
        .await
    }

    async fn queue(&self, who: u64, status: &str) {
        let when = ago(Duration::days(1));
        self.run(&format!(
            "INSERT INTO welcome_queue_items (guild_id, user_id, status, approved_at, escalated_by,
                 escalated_at, escalation_reason)
             VALUES ({GUILD}, {who}, '{status}', '{when}', {HOST}, '{when}', 'They need a moderator')"
        ))
        .await;
    }

    /// A question, with an answer that is waiting too.
    async fn question(&self, show_name: bool) -> i64 {
        let category = self
            .add(&format!(
                "INSERT INTO qa_categories (guild_id, name, slug, created_by)
                 VALUES ({GUILD}, 'Rules', 'rules', {ADMIN})
                 ON CONFLICT (guild_id, slug) DO UPDATE SET name = 'Rules' RETURNING id"
            ))
            .await;
        let question = self
            .add(&format!(
                "INSERT INTO qa_questions (guild_id, category_id, author_id, show_author_name, title,
                     body)
                 VALUES ({GUILD}, {category}, {MEMBER}, {show_name}, 'Are pets allowed?', 'On the trip')
                 RETURNING id"
            ))
            .await;
        self.run(&format!(
            "INSERT INTO qa_answers (question_id, guild_id, author_id, show_author_name, body)
             VALUES ({question}, {GUILD}, {MEMBER}, {show_name}, 'Yes')"
        ))
        .await;
        question
    }

    async fn suggestion(&self, show_name: bool) -> i64 {
        self.add(&format!(
            "INSERT INTO suggestions (guild_id, author_id, show_author_name, title, body)
             VALUES ({GUILD}, {MEMBER}, {show_name}, 'A book club', 'Every month') RETURNING id"
        ))
        .await
    }

    async fn automod_suggestions(&self, how_many: usize) {
        self.run(&format!(
            "INSERT INTO automod_rule_proposals (guild_id, proposal_kind, proposed_tier,
                 rule_payload_json, rationale, proposed_by, proposed_by_name, proposed_by_role)
             SELECT {GUILD}, 'create_rule', 'shadow', '{{}}', 'Spam', {MODERATOR}, 'Mo', 'moderator'
             FROM generate_series(1, {how_many})"
        ))
        .await;
    }

    async fn lock(&self, channel: u64, opens_at: Option<&str>) {
        let opens_at = opens_at.map_or("NULL".to_string(), |time| format!("'{time}'"));
        self.run(&format!(
            "INSERT INTO channel_locks (guild_id, channel_id, role_id, locked_by, unlock_at)
             VALUES ({GUILD}, {channel}, {GUILD}, {MODERATOR}, {opens_at})"
        ))
        .await;
    }

    async fn has_written(&self, who: u64, messages: i64) {
        self.run(&format!(
            "INSERT INTO activity (guild_id, user_id, message_count)
             VALUES ({GUILD}, {who}, {messages})"
        ))
        .await;
    }

    /// One thing of every kind to do. `NEWCOMER` and `WAITING` have to be in the server for it.
    async fn one_of_each(&self) {
        let now = ago(Duration::zero());
        self.flag("red", &now).await;
        self.inquiry(&now).await;
        self.appeal(MEMBER, ADMIN, &ago(Duration::hours(-72))).await;
        self.queue(OTHER_HOST, "escalated").await;
        self.announcement().await;
        self.privacy_request(MEMBER, &now).await;
        self.question(true).await;
        self.suggestion(true).await;
        self.automod_suggestions(1).await;
        self.has_written(NEWCOMER, 10).await;
        self.lock(GENERAL, None).await;
    }
}

struct List(Value);

impl List {
    /// How much there is of each kind, leaving out the kinds with nothing to do.
    fn totals(&self) -> Vec<(&str, u64)> {
        self.summaries()
            .map(|kind| (text(&kind["kind"]), kind["total"].as_u64().unwrap()))
            .filter(|(_, total)| *total > 0)
            .collect()
    }

    fn summaries(&self) -> impl Iterator<Item = &Value> {
        self.0["kinds"].as_array().unwrap().iter()
    }

    fn summary(&self, kind: &str) -> &Value {
        self.summaries()
            .find(|summary| summary["kind"] == kind)
            .unwrap_or_else(|| panic!("no {kind} in {}", self.0))
    }

    fn kinds(&self) -> Vec<&str> {
        self.summaries().map(|kind| text(&kind["kind"])).collect()
    }

    fn items(&self, kind: &str) -> Vec<&Value> {
        let items = self.0["items"].as_array().unwrap();
        items.iter().filter(|item| item["kind"] == kind).collect()
    }

    fn ids(&self, kind: &str) -> Vec<&str> {
        self.items(kind)
            .into_iter()
            .map(|item| text(&item["id"]))
            .collect()
    }

    /// What may be missing from the list, and why.
    fn incomplete(&self) -> Vec<(&str, &str)> {
        let gaps = self.0["incomplete"].as_array().unwrap();
        gaps.iter()
            .map(|gap| (text(&gap["kind"]), text(&gap["why"])))
            .collect()
    }
}

/// The IDs in one of the lists on a page, sorted.
fn ids_on<'a>(page: &'a Value, list: &str) -> Vec<&'a str> {
    let rows = page[list].as_array().unwrap_or_else(|| panic!("{page}"));
    let mut ids: Vec<&str> = rows.iter().map(|row| text(&row["id"])).collect();
    ids.sort_unstable();
    ids
}

fn text(value: &Value) -> &str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("not text: {value}"))
}

fn moment(value: &Value) -> DateTime<Utc> {
    text(value).parse().unwrap()
}

fn member(id: u64, name: &str, roles: &[u64]) -> Member {
    let mut member = mock_discord_member(GUILD, id, "someone", roles);
    member.nick = Some(name.parse().unwrap());
    let yesterday = Utc::now() - Duration::days(1);
    member.joined_at = Some(Timestamp::from_unix_timestamp(yesterday.timestamp()).unwrap());
    member
}

/// Written the way the tables keep a time. A negative time ago is in the future.
fn ago(time: Duration) -> String {
    (Utc::now() - time).format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn minutes_ago(minutes: i64) -> String {
    ago(Duration::minutes(minutes))
}

fn newcomer_and_waiting() -> Vec<Member> {
    vec![
        member(NEWCOMER, "Nia", &[ROLE_NEWCOMER]),
        member(WAITING, "Wren", &[ROLE_UNAPPROVED]),
    ]
}

// ── Who sees what ───────────────────────────────────────────────────────────

#[tokio::test]
async fn everyone_sees_the_work_of_their_own_team() {
    let server = Server::with_people(newcomer_and_waiting()).await;
    server.one_of_each().await;

    let admin = server.list(ADMIN).await;
    assert_eq!(admin.totals(), EVERY_KIND.map(|kind| (kind, 1)));
    assert_eq!(server.list(OWNER).await.totals(), admin.totals());

    let moderator = server.list(MODERATOR).await;
    assert_eq!(
        moderator.totals(),
        [
            "flag",
            "ask_mod",
            "appeal",
            "welcome_help",
            "waiting_room",
            "question",
            "answer",
            "suggestion",
            "lock"
        ]
        .map(|kind| (kind, 1))
    );

    let host = server.list(HOST).await;
    assert_eq!(host.totals(), FROM_DISCORD.map(|kind| (kind, 1)));

    // Kinds of another team aren't even mentioned.
    assert_eq!(moderator.kinds().len(), 9);
    assert_eq!(host.kinds(), FROM_DISCORD);

    server.turns_away(MEMBER, "/api/waiting").await;
}

#[tokio::test]
async fn hosts_are_told_that_a_moderator_lets_people_in() {
    let server = Server::with_people(newcomer_and_waiting()).await;

    let host = server.list(HOST).await;
    assert_eq!(host.items("waiting_room")[0]["who_can"], "a_moderator");
    assert_eq!(host.summary("waiting_room")["who_can"], "a_moderator");
    assert_eq!(host.summary("newcomer")["who_can"], "you");

    let moderator = server.list(MODERATOR).await;
    assert_eq!(moderator.items("waiting_room")[0]["who_can"], "you");

    // What someone can do themself comes first.
    let order: Vec<&str> = host.0["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| text(&item["kind"]))
        .collect();
    assert_eq!(order, ["newcomer", "waiting_room"]);
}

// ── When it is done ─────────────────────────────────────────────────────────

#[tokio::test]
async fn work_is_gone_from_the_list_once_it_is_done() {
    let server = Server::with_people(newcomer_and_waiting()).await;
    server.one_of_each().await;

    server
        .run(
            "UPDATE warnings SET is_active = FALSE;
             UPDATE moderation_appeals SET status = 'upheld';
             UPDATE welcome_queue_items SET status = 'engaged';
             UPDATE scheduled_messages SET failed_at = NULL, posted_at = utc_now_iso();
             UPDATE data_subject_requests SET status = 'completed';
             UPDATE qa_questions SET status = 'approved';
             UPDATE qa_answers SET status = 'rejected';
             UPDATE suggestions SET status = 'open';
             UPDATE automod_rule_proposals SET status = 'withdrawn';
             DELETE FROM channel_locks;",
        )
        .await;
    let inquiry: i64 = server.add("SELECT id FROM ask_mod_threads").await;
    db::ask_mod::record_message(
        server.pool(),
        &NewAskModMessage {
            inquiry_id: inquiry,
            guild_id: GUILD,
            discord_message_id: None,
            author_id: MODERATOR,
            author_name: "Mo",
            is_staff: true,
            via_dashboard: true,
            content: "Yes, of course.",
            attachments: vec![],
        },
    )
    .await
    .unwrap();
    server.leaves(NEWCOMER).await;
    server.leaves(WAITING).await;

    let list = server.list(ADMIN).await;
    assert_eq!(list.totals(), []);
    assert_eq!(list.kinds(), EVERY_KIND);
    assert_eq!(list.0["items"], json!([]));
    assert_eq!(list.incomplete(), NO_GAPS);
}

#[tokio::test]
async fn a_question_waits_from_the_first_message_without_an_answer() {
    let server = Server::start().await;
    let inquiry = server.inquiry(&minutes_ago(90)).await;
    let waiting_since = async || {
        let list = server.list(MODERATOR).await;
        let item = list.items("ask_mod").into_iter().next().cloned();
        item.map(|item| (Utc::now() - moment(&item["since"])).num_minutes())
    };

    assert_eq!(waiting_since().await, Some(90));
    server.message(inquiry, MEMBER, &minutes_ago(80)).await;
    assert_eq!(waiting_since().await, Some(90));
    server.message(inquiry, MODERATOR, &minutes_ago(70)).await;
    assert_eq!(waiting_since().await, None);
    server.message(inquiry, MEMBER, &minutes_ago(60)).await;
    server.message(inquiry, MEMBER, &minutes_ago(50)).await;
    assert_eq!(waiting_since().await, Some(60));

    server
        .run("UPDATE ask_mod_threads SET status = 'closed'")
        .await;
    assert_eq!(waiting_since().await, None);
}

#[tokio::test]
async fn a_locked_channel_waits_only_if_it_does_not_open_by_itself() {
    let server = Server::start().await;
    server.lock(GENERAL, Some(&minutes_ago(-30))).await;
    assert_eq!(server.list(MODERATOR).await.totals(), []);

    server.lock(WAITING_ROOM, None).await;
    let list = server.list(MODERATOR).await;
    assert_eq!(list.ids("lock"), [WAITING_ROOM.to_string()]);
    let lock = list.items("lock")[0];
    assert_eq!(lock["channel"]["name"], "waiting-room");
    assert_eq!(lock["locked_by"]["name"], "Mo");
    assert_eq!(lock["now"], false);

    // The bot looks every minute, so this one is about to open.
    let opens_at = async |time: String| {
        server
            .run(&format!(
                "UPDATE channel_locks SET unlock_at = '{time}' WHERE channel_id = {GENERAL}"
            ))
            .await;
    };
    opens_at(minutes_ago(1)).await;
    assert_eq!(server.list(MODERATOR).await.totals(), [("lock", 1)]);
    // It should have opened half an hour ago, so something went wrong.
    opens_at(minutes_ago(30)).await;
    assert_eq!(server.list(MODERATOR).await.totals(), [("lock", 2)]);
}

#[tokio::test]
async fn someone_who_is_already_graduating_is_not_waiting() {
    let server = Server::with_people(newcomer_and_waiting()).await;
    server.has_written(NEWCOMER, 9).await;
    assert_eq!(server.list(HOST).await.ids("graduation"), [""; 0]);

    server.run("UPDATE activity SET message_count = 10").await;
    let list = server.list(HOST).await;
    assert_eq!(list.ids("graduation"), [NEWCOMER.to_string()]);
    assert_eq!(list.items("graduation")[0]["messages"], 10);

    db::graduations::enqueue_graduation(server.pool(), GUILD, NEWCOMER, Some(HOST))
        .await
        .unwrap();
    assert_eq!(server.list(HOST).await.ids("graduation"), [""; 0]);
}

// ── What comes first ────────────────────────────────────────────────────────

#[tokio::test]
async fn the_most_urgent_comes_first() {
    let server = Server::start().await;
    // A flag is about a conversation that is going on: red first, then the newest.
    let old_yellow = server.flag("yellow", &minutes_ago(50)).await;
    let new_yellow = server.flag("yellow", &minutes_ago(5)).await;
    let old_red = server.flag("red", &minutes_ago(60)).await;
    let new_red = server.flag("red", &minutes_ago(10)).await;
    // Whoever has waited longest gets the first answer.
    let short_wait = server.inquiry(&minutes_ago(3)).await;
    let long_wait = server.inquiry(&minutes_ago(300)).await;
    // The nearest deadline.
    let later = server.appeal(MEMBER, HOST, &minutes_ago(-600)).await;
    let sooner = server.appeal(MEMBER, HOST, &minutes_ago(-60)).await;
    server.suggestion(true).await;

    let list = server.list(MODERATOR).await;
    let ids = |ids: &[i64]| ids.iter().map(i64::to_string).collect::<Vec<_>>();
    assert_eq!(
        list.ids("flag"),
        ids(&[new_red, old_red, new_yellow, old_yellow])
    );
    assert_eq!(list.ids("ask_mod"), ids(&[long_wait, short_wait]));
    assert_eq!(list.ids("appeal"), ids(&[sooner, later]));
    let next = moment(&list.summary("appeal")["next_due"]);
    assert_eq!((next - Utc::now()).num_minutes(), 59);

    // A suggestion can wait, so it comes after everything that can't.
    let items = list.0["items"].as_array().unwrap();
    assert_eq!(items.last().unwrap()["kind"], "suggestion");
    assert_eq!(items.last().unwrap()["now"], false);
    assert!(
        items[..items.len() - 1]
            .iter()
            .all(|item| item["now"] == true)
    );
}

#[tokio::test]
async fn work_that_someone_else_took_on_can_wait_for_the_others() {
    let server = Server::with_people(newcomer_and_waiting()).await;
    let taken = server.inquiry(&minutes_ago(100)).await;
    let free = server.inquiry(&minutes_ago(1)).await;
    db::ask_mod::claim_inquiry(server.pool(), GUILD, taken, Some(OTHER_MODERATOR), None)
        .await
        .unwrap();
    server.queue(NEWCOMER, "claimed").await;
    server
        .run(&format!(
            "UPDATE welcome_queue_items SET claimed_by = {OTHER_HOST}"
        ))
        .await;

    let list = server.list(MODERATOR).await;
    assert_eq!(list.ids("ask_mod"), [free.to_string(), taken.to_string()]);
    let item = list.items("ask_mod")[1];
    assert_eq!(item["now"], false);
    assert_eq!(item["held_by"]["name"], "Max");
    assert_eq!(list.summary("ask_mod")["total"], 2);
    assert_eq!(list.summary("ask_mod")["now"], 1);

    let theirs = server.list(OTHER_MODERATOR).await;
    assert_eq!(theirs.ids("ask_mod"), [taken.to_string(), free.to_string()]);
    assert_eq!(theirs.items("ask_mod")[0]["now"], true);

    assert_eq!(server.list(HOST).await.items("newcomer")[0]["now"], false);
    let holder = server.list(OTHER_HOST).await;
    assert_eq!(holder.items("newcomer")[0]["now"], true);
}

#[tokio::test]
async fn long_lists_are_counted_in_full() {
    let server = Server::start().await;
    for minutes in 0..25 {
        server.flag("yellow", &minutes_ago(minutes)).await;
    }
    server.automod_suggestions(201).await;
    let list = server.list(ADMIN).await;
    assert_eq!(list.totals(), [("flag", 25), ("automod_suggestion", 201)]);
    for kind in ["flag", "automod_suggestion"] {
        assert_eq!(list.items(kind).len(), 20, "{kind}");
    }
}

// ── Appeals ─────────────────────────────────────────────────────────────────

/// If the list says that someone can decide, they can turn the appeal down as well as accept it.
/// Otherwise they are refused one or the other.
#[tokio::test]
async fn the_list_agrees_with_who_may_decide_an_appeal() {
    let server = Server::start().await;
    for (target, punished_by, me, who_can) in [
        // Their own penalty, or one they gave.
        (MODERATOR, OTHER_MODERATOR, MODERATOR, "another_moderator"),
        (MEMBER, MODERATOR, MODERATOR, "another_moderator"),
        (ADMIN, OWNER, OWNER, "another_moderator"),
        // Someone who ranks above them.
        (ADMIN, OWNER, MODERATOR, "another_moderator"),
        // Moderators can accept appeals about each other's penalties, but not about an admin's.
        (MEMBER, HOST, MODERATOR, "you"),
        (MEMBER, OTHER_MODERATOR, MODERATOR, "you"),
        (MEMBER, ADMIN, MODERATOR, "another_moderator"),
        (MEMBER, MODERATOR, ADMIN, "you"),
        (MEMBER, OWNER, ADMIN, "another_moderator"),
        (MEMBER, OWNER, MODERATOR, "another_moderator"),
        // An appeal isn't stuck if they have left.
        (MEMBER, LEFT, MODERATOR, "you"),
        (MEMBER, LEFT, ADMIN, "you"),
        (MEMBER, LEFT, OWNER, "you"),
        // What the bot did by itself is nobody's decision.
        (MEMBER, AUTOMOD, MODERATOR, "you"),
    ] {
        let appeal = server.appeal(target, punished_by, &minutes_ago(-60)).await;
        let list = server.list(me).await;
        let item = list.items("appeal")[0];
        assert_eq!(item["id"], appeal.to_string());
        let case = format!("{me} about {target}, punished by {punished_by}");
        assert_eq!(item["who_can"], who_can, "{case}");

        let mut refused = Vec::new();
        for decision in ["upheld", "reduced", "overturned"] {
            let (status, answer) = server
                .send(
                    me,
                    Method::POST,
                    &format!("/api/moderation/appeals/{appeal}/resolve"),
                    Some(json!({
                        "status": decision,
                        "reason": "The team looked at it together.",
                        "reverse_action": false,
                        "dm_user": false,
                    })),
                )
                .await;
            match status {
                StatusCode::OK => {}
                StatusCode::FORBIDDEN => refused.push(decision),
                _ => panic!("{case}, {decision}: {status} {answer}"),
            }
            server
                .run("UPDATE moderation_appeals SET status = 'pending', resolved_at = NULL")
                .await;
        }
        assert_eq!(refused.is_empty(), who_can == "you", "{case}: {refused:?}");
        server.run("DELETE FROM moderation_appeals").await;
    }
}

#[tokio::test]
async fn an_appeal_for_someone_else_comes_last() {
    let server = Server::start().await;
    let own = server
        .appeal(MEMBER, MODERATOR, &minutes_ago(-10))
        .await
        .to_string();
    let list = server.list(MODERATOR).await;
    assert_eq!(list.summary("appeal")["who_can"], "another_moderator");

    let other = server
        .appeal(MEMBER, HOST, &minutes_ago(-600))
        .await
        .to_string();
    let list = server.list(MODERATOR).await;
    assert_eq!(list.ids("appeal"), [other, own]);
    assert_eq!(list.summary("appeal")["who_can"], "you");
}

#[tokio::test]
async fn the_appeals_page_starts_with_the_nearest_deadline() {
    let server = Server::start().await;
    let later = server.appeal(MEMBER, ADMIN, &minutes_ago(-600)).await;
    let sooner = server.appeal(MEMBER, ADMIN, &minutes_ago(-60)).await;
    let decided = server.appeal(MEMBER, ADMIN, &minutes_ago(600)).await;
    server
        .run(&format!(
            "UPDATE moderation_appeals SET status = 'upheld' WHERE id = {decided}"
        ))
        .await;
    let page = server.page(MODERATOR, "/api/moderation/appeals").await;
    let ids: Vec<i64> = page["appeals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|appeal| appeal["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, [sooner, later, decided]);
}

// ── Privacy requests ────────────────────────────────────────────────────────

#[tokio::test]
async fn a_privacy_request_has_to_be_answered_within_30_days() {
    let server = Server::start().await;
    let new = server
        .privacy_request(MEMBER, &ago(Duration::days(1)))
        .await;
    let almost_due = server
        .privacy_request(NEWCOMER, &ago(Duration::days(28)))
        .await;
    let overdue = server
        .privacy_request(WAITING, &ago(Duration::days(31)))
        .await;
    let answered = server.privacy_request(HOST, &ago(Duration::days(40))).await;
    server
        .run(&format!(
            "UPDATE data_subject_requests SET status = 'completed' WHERE id = {answered}"
        ))
        .await;

    let list = server.list(ADMIN).await;
    let expected = [(overdue, true), (almost_due, true), (new, false)];
    let found: Vec<(i64, bool)> = list
        .items("privacy_request")
        .into_iter()
        .map(|item| (text(&item["id"]).parse().unwrap(), item["now"] == true))
        .collect();
    assert_eq!(found, expected);
    let next_due = moment(&list.summary("privacy_request")["next_due"]);
    assert_eq!((Utc::now() - next_due).num_days(), 1);

    let page = server.page(ADMIN, "/api/admin/privacy/dsrs").await;
    let requests = page["requests"].as_array().unwrap();
    let ids: Vec<i64> = requests
        .iter()
        .map(|request| request["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, [overdue, almost_due, new, answered]);
    assert_eq!(moment(&requests[0]["due_at"]), next_due);
    assert_eq!(requests[3]["due_at"], Value::Null);
}

// ── Names ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn people_are_shown_with_their_name_and_pronouns() {
    let server = Server::start().await;
    server.inquiry(&minutes_ago(1)).await;
    let list = server.list(MODERATOR).await;
    let person = &list.items("ask_mod")[0]["person"];
    assert_eq!(person["id"], MEMBER.to_string());
    assert_eq!(person["name"], "Robin");
    assert_eq!(person["pronouns"], "they/them");
}

#[tokio::test]
async fn names_that_should_stay_private_are_left_out() {
    let server = Server::start().await;
    server.question(false).await;
    server.suggestion(false).await;
    server.privacy_request(MEMBER, &minutes_ago(1)).await;

    let list = server.list(ADMIN).await;
    for kind in ["question", "answer", "suggestion"] {
        assert_eq!(list.items(kind)[0]["person"], Value::Null, "{kind}");
    }
    assert_eq!(list.items("privacy_request")[0]["request"], "access");
    let everything = list.0.to_string();
    for private in [&MEMBER.to_string(), "Robin", "robin.example"] {
        assert!(!everything.contains(private), "{private} in {everything}");
    }

    server
        .run("UPDATE suggestions SET show_author_name = TRUE")
        .await;
    let list = server.list(ADMIN).await;
    assert_eq!(list.items("suggestion")[0]["person"]["name"], "Robin");
}

// ── What couldn't be checked ────────────────────────────────────────────────

#[tokio::test]
async fn nobody_is_told_that_nothing_waits_while_the_member_list_is_coming_in() {
    let server = Server::with_people(newcomer_and_waiting()).await;
    server.state.set_whole_member_list(GUILD, false);
    let list = server.list(ADMIN).await;
    assert_eq!(
        list.incomplete(),
        FROM_DISCORD.map(|kind| (kind, "connecting"))
    );
    // Whoever is known already is there.
    assert_eq!(list.totals(), [("waiting_room", 1), ("newcomer", 1)]);

    server.state.set_whole_member_list(GUILD, true);
    assert_eq!(server.list(ADMIN).await.incomplete(), NO_GAPS);
}

#[tokio::test]
async fn nobody_is_told_that_nothing_waits_while_the_bot_is_offline() {
    let server = Server::without_discord().await;
    server.queue(NEWCOMER, "pending").await;
    server.flag("red", &minutes_ago(1)).await;
    let list = server.list(ADMIN).await;
    assert_eq!(
        list.incomplete(),
        FROM_DISCORD.map(|kind| (kind, "connecting"))
    );
    assert_eq!(list.totals(), [("flag", 1), ("newcomer", 1)]);
    assert_eq!(list.items("newcomer")[0]["person"]["name"], Value::Null);
}

#[tokio::test]
async fn one_failure_does_not_hide_the_rest() {
    let server = Server::start().await;
    server.inquiry(&minutes_ago(1)).await;
    server
        .run("ALTER TABLE warnings RENAME TO unreadable")
        .await;
    let list = server.list(MODERATOR).await;
    assert_eq!(list.incomplete(), [("flag", "failed")]);
    assert!(!list.kinds().contains(&"flag"));
    assert_eq!(list.totals(), [("ask_mod", 1)]);
}

/// Whoever is waiting is stuck without that role or channel, so they are the last people to hide.
#[tokio::test]
async fn people_still_wait_when_a_role_or_channel_is_not_set() {
    let server = Server::with_people(newcomer_and_waiting()).await;
    server.has_written(NEWCOMER, 10).await;
    let everyone = FROM_DISCORD.map(|kind| (kind, 1));
    let list = server.list(ADMIN).await;
    assert_eq!(
        (list.totals(), list.incomplete()),
        (everyone.to_vec(), vec![])
    );

    server.unset("approval_waiting_room_channel_id").await;
    let list = server.list(ADMIN).await;
    assert_eq!(list.totals(), everyone);
    assert_eq!(list.incomplete(), [("waiting_room", "not_set_up")]);

    // They are still waiting without the role that would let them in, but nobody can give it to them.
    server.unset("approval_member_role_id").await;
    let list = server.list(ADMIN).await;
    assert_eq!(list.ids("waiting_room"), [WAITING.to_string()]);
    let approve = format!("/api/members/{WAITING}/approve");
    let (status, answer) = server.send(MODERATOR, Method::POST, &approve, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");

    server.unset("welcome_wagon_role_id").await;
    let list = server.list(ADMIN).await;
    assert_eq!(list.totals(), everyone);
    assert_eq!(
        list.incomplete(),
        FROM_DISCORD.map(|kind| (kind, "not_set_up"))
    );

    // Without the newcomers' role, only the people in the table are known.
    server.queue(MEMBER, "pending").await;
    server.unset("welcome_new_in_town_role_id").await;
    let list = server.list(ADMIN).await;
    assert_eq!(list.ids("newcomer"), [MEMBER.to_string()]);
    assert!(!list.kinds().contains(&"graduation"));
    assert_eq!(
        list.incomplete(),
        FROM_DISCORD.map(|kind| (kind, "not_set_up"))
    );

    // Both reasons are given if there are two.
    server.state.set_whole_member_list(GUILD, false);
    let list = server.list(MODERATOR).await;
    assert_eq!(
        list.incomplete(),
        [
            ("waiting_room", "connecting"),
            ("waiting_room", "not_set_up")
        ]
    );
}

/// Settings that can't be read would mean that everything is switched off, and then nobody would be
/// waiting.
#[tokio::test]
async fn nobody_is_told_that_nothing_waits_when_the_settings_cannot_be_read() {
    let server = Server::with_people(newcomer_and_waiting()).await;
    server
        .run("ALTER TABLE guild_settings RENAME TO unreadable")
        .await;
    server.state.invalidate_guild_config(GUILD);
    let list = server.list(ADMIN).await;
    let by_settings = ["welcome_help", "waiting_room", "newcomer", "graduation"];
    assert_eq!(list.incomplete(), by_settings.map(|kind| (kind, "failed")));
    assert_eq!(list.totals(), []);

    for page in [
        "/api/welcome-wagon/waiting-room",
        "/api/welcome-wagon/queue",
        "/api/welcome-wagon/new-members",
        "/api/members/directory",
    ] {
        let (status, answer) = server.send(ADMIN, Method::GET, page, None).await;
        assert_eq!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{page}: {answer}"
        );
    }

    // There is more on the home page than these numbers, so it says that they are missing.
    let overview = server.page(ADMIN, "/api/overview").await;
    assert_eq!(overview["unavailable_sections"], json!(["onboarding"]));
}

#[tokio::test]
async fn parts_that_are_switched_off_have_nothing_waiting() {
    let server = Server::with_people(newcomer_and_waiting()).await;
    server.has_written(NEWCOMER, 50).await;
    // The roles stay chosen, and people still have them.
    server.set("approval_enabled", false).await;
    server.set("welcome_wagon_enabled", false).await;
    // Even though not everyone in the server is known.
    server.state.set_whole_member_list(GUILD, false);
    let list = server.list(ADMIN).await;
    assert_eq!(list.totals(), []);
    assert_eq!(list.incomplete(), NO_GAPS);

    // The other pages agree, and nobody is offered something that would be refused.
    let queue = server.page(ADMIN, "/api/welcome-wagon/queue").await;
    assert_eq!(queue["total"], 0);
    let overview = server.page(ADMIN, "/api/overview").await;
    for number in [
        "waiting_room_count",
        "new_in_town_count",
        "ready_for_graduation_count",
    ] {
        assert_eq!(overview[number], 0, "{number}");
    }
    let stats = server.page(ADMIN, "/api/members/stats").await;
    assert_eq!(stats["onboarding"]["ready_for_graduation"], 0);
    let newcomer = format!("/api/members/{NEWCOMER}");
    let person = server.page(ADMIN, &newcomer).await;
    assert_eq!(person["actor_permissions"]["can_graduate"], false);

    server.set("welcome_wagon_enabled", true).await;
    let person = server.page(ADMIN, &newcomer).await;
    assert_eq!(person["actor_permissions"]["can_graduate"], true);
}

/// Check-in messages have their own switch, and whoever asks for help in one is told that the hosts
/// know about it.
#[tokio::test]
async fn a_call_for_help_is_seen_while_the_welcome_team_is_switched_off() {
    let server = Server::with_people(newcomer_and_waiting()).await;
    server.set("welcome_wagon_enabled", false).await;
    welcome_queue::escalate_welcome_item(
        server.pool(),
        GUILD,
        MEMBER,
        None,
        "Member requested help via Check-In DM #1",
    )
    .await
    .unwrap();
    let expected = [MEMBER.to_string()];

    let list = server.list(MODERATOR).await;
    assert_eq!(list.ids("welcome_help"), expected);
    assert_eq!(list.items("welcome_help")[0]["asked_by"], Value::Null);
    // The page behind it lists the same people, and not the newcomer who only has the role.
    let queue = server.page(MODERATOR, "/api/welcome-wagon/queue").await;
    let people: Vec<&Value> = queue["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["user_id"])
        .collect();
    assert_eq!(people, expected.each_ref());
    assert_eq!(queue["counts"]["escalated"], 1);
}

/// Otherwise people who are already graduating would be offered for graduation once more.
#[tokio::test]
async fn nobody_is_ready_to_graduate_if_it_is_not_known_who_is_already_graduating() {
    let server = Server::with_people(newcomer_and_waiting()).await;
    server
        .run("ALTER TABLE graduation_queue RENAME TO unreadable")
        .await;
    assert_eq!(
        server.list(ADMIN).await.incomplete(),
        [("graduation", "failed")]
    );
    let members = "/api/members/directory";
    let (status, answer) = server.send(ADMIN, Method::GET, members, None).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
}

#[tokio::test]
async fn work_of_another_server_is_not_listed() {
    let server = Server::start().await;
    server.one_of_each().await;
    db::guilds::upsert_guild(server.pool(), OTHER_GUILD, "Southwind", None, true)
        .await
        .unwrap();
    for table in [
        "warnings",
        "ask_mod_threads",
        "ask_mod_messages",
        "moderation_logs",
        "moderation_appeals",
        "welcome_queue_items",
        "scheduled_messages",
        "data_subject_requests",
        "qa_categories",
        "qa_questions",
        "qa_answers",
        "suggestions",
        "automod_rule_proposals",
        "channel_locks",
    ] {
        server
            .run(&format!("UPDATE {table} SET guild_id = {OTHER_GUILD}"))
            .await;
    }
    let list = server.list(ADMIN).await;
    assert_eq!(list.totals(), []);
    assert_eq!(list.incomplete(), NO_GAPS);
}

// ── Pages that have to agree ────────────────────────────────────────────────

#[tokio::test]
async fn every_page_counts_the_same_people_in_the_waiting_room() {
    let someone = |id| WAITING + id;
    let mut bot = member(someone(3), "Another bot", &[ROLE_UNAPPROVED]);
    bot.user.set_bot(true);
    let mut screening = member(someone(4), "Still reading the rules", &[ROLE_UNAPPROVED]);
    screening.set_pending(true);
    let mut early = member(someone(5), "Here before approval", &[]);
    let long_ago = Utc::now() - Duration::days(200);
    early.joined_at = Some(Timestamp::from_unix_timestamp(long_ago.timestamp()).unwrap());
    let server = Server::with_people(vec![
        member(WAITING, "Wren", &[ROLE_UNAPPROVED]),
        member(someone(1), "Missed by the bot", &[]),
        member(someone(2), "Held back", &[ROLE_UNAPPROVED, ROLE_MUTED]),
        bot,
        screening,
        early,
        member(NEWCOMER, "Nia", &[ROLE_NEWCOMER, ROLE_MEMBER]),
    ])
    .await;
    let expected = [WAITING.to_string(), someone(1).to_string()];

    let list = server.list(MODERATOR).await;
    let mut ids = list.ids("waiting_room");
    ids.sort_unstable();
    assert_eq!(ids, expected);

    let overview = server.page(MODERATOR, "/api/overview").await;
    assert_eq!(overview["waiting_room_count"], 2);

    let page = server
        .page(MODERATOR, "/api/welcome-wagon/waiting-room")
        .await;
    assert_eq!(page["total"], 2);

    let directory = server
        .page(MODERATOR, "/api/members/directory?status=waiting_room")
        .await;
    assert_eq!(ids_on(&directory, "members"), expected);

    server
        .change_settings(UpdateGuildSettings {
            approval_enabled: Some(false),
            ..Default::default()
        })
        .await;
    let overview = server.page(MODERATOR, "/api/overview").await;
    assert_eq!(overview["waiting_room_count"], 0);
    let page = server
        .page(MODERATOR, "/api/welcome-wagon/waiting-room")
        .await;
    assert_eq!(page["total"], 0);
}

#[tokio::test]
async fn every_page_counts_the_same_people_who_are_ready_to_graduate() {
    let [on_their_way, still_quiet] = [NEWCOMER + 10, NEWCOMER + 11];
    let server = Server::with_people(vec![
        member(NEWCOMER, "Nia", &[ROLE_NEWCOMER]),
        member(on_their_way, "Ola", &[ROLE_NEWCOMER]),
        member(still_quiet, "Pim", &[ROLE_NEWCOMER]),
    ])
    .await;
    for (who, messages) in [(NEWCOMER, 10), (on_their_way, 50), (still_quiet, 9)] {
        server.has_written(who, messages).await;
    }
    db::graduations::enqueue_graduation(server.pool(), GUILD, on_their_way, Some(HOST))
        .await
        .unwrap();
    let expected = [NEWCOMER.to_string()];

    assert_eq!(server.list(ADMIN).await.ids("graduation"), expected);
    let overview = server.page(ADMIN, "/api/overview").await;
    assert_eq!(overview["ready_for_graduation_count"], 1);

    let page = server.page(ADMIN, "/api/welcome-wagon/new-members").await;
    assert_eq!(page["ready_count"], 1);
    let ready: Vec<&Value> = page["members"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|member| member["ready_for_graduation"] == true)
        .map(|member| &member["id"])
        .collect();
    assert_eq!(ready, expected.each_ref());

    let directory = server
        .page(ADMIN, "/api/members/directory?status=ready_to_graduate")
        .await;
    assert_eq!(ids_on(&directory, "members"), expected);
    let stats = server.page(ADMIN, "/api/members/stats").await;
    assert_eq!(stats["onboarding"]["ready_for_graduation"], 1);

    // The report in Discord, and what it would say in Rehearsal Mode.
    server.set("welcome_wagon_report_channel_id", GENERAL).await;
    let report = "/api/welcome-wagon/send-report";
    let (status, answer) = server.send(ADMIN, Method::POST, report, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["suggested_count"], 1);
    let posted = server.discord().recorded_requests();
    let message = posted.last().unwrap().body.to_string();
    assert!(
        message.contains("Nia") && !message.contains("Ola"),
        "{message}"
    );

    db::settings::set_rehearsal_mode(server.pool(), GUILD, true)
        .await
        .unwrap();
    server.state.invalidate_guild_config(GUILD);
    let (status, answer) = server.send(ADMIN, Method::POST, report, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["suggested_count"], 1);
}

#[tokio::test]
async fn newcomers_without_a_queue_entry_are_in_the_list_and_on_the_page() {
    let server = Server::with_people(newcomer_and_waiting()).await;
    let list = server.list(HOST).await;
    assert_eq!(list.ids("newcomer"), [NEWCOMER.to_string()]);
    let page = server.page(HOST, "/api/welcome-wagon/queue").await;
    assert_eq!(page["items"][0]["user_id"], NEWCOMER.to_string());
    assert_eq!(page["counts"]["pending"], 1);

    server.queue(NEWCOMER, "engaged").await;
    assert_eq!(server.list(HOST).await.ids("newcomer"), [""; 0]);
}

/// Hosts ask moderators for help, and moderators let people in. So they can see both pages, and
/// change nothing else there.
#[tokio::test]
async fn moderators_can_look_at_the_welcome_pages_but_not_take_over() {
    let server = Server::with_people(newcomer_and_waiting()).await;
    server.queue(NEWCOMER, "escalated").await;

    let queue = server
        .page(MODERATOR, "/api/welcome-wagon/queue?status=escalated")
        .await;
    assert_eq!(queue["items"][0]["user_id"], NEWCOMER.to_string());
    let waiting = server
        .page(MODERATOR, "/api/welcome-wagon/waiting-room")
        .await;
    assert_eq!(waiting["members"][0]["id"], WAITING.to_string());

    for (method, path) in [
        (Method::POST, format!("queue/{NEWCOMER}/claim")),
        (Method::POST, format!("queue/{NEWCOMER}/unclaim")),
        (Method::POST, format!("queue/{NEWCOMER}/engage")),
        (Method::POST, format!("queue/{NEWCOMER}/revert")),
        (Method::POST, format!("queue/{NEWCOMER}/escalate")),
        (Method::PUT, format!("queue/{NEWCOMER}/note")),
        (Method::POST, format!("graduate/{NEWCOMER}")),
        (Method::POST, "graduate/batch".to_string()),
        (Method::POST, format!("ungraduate/{NEWCOMER}")),
        (Method::DELETE, format!("queue/{NEWCOMER}")),
        (Method::GET, "new-members".to_string()),
        (Method::GET, "history".to_string()),
        (Method::POST, "send-report".to_string()),
    ] {
        let path = format!("/api/welcome-wagon/{path}");
        let (status, answer) = server
            .send(
                MODERATOR,
                method,
                &path,
                Some(json!({"notes": "", "reason": "Because"})),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {answer}");
    }

    server.turns_away(MEMBER, "/api/welcome-wagon/queue").await;
    server
        .turns_away(MEMBER, "/api/welcome-wagon/waiting-room")
        .await;
}

//! Appeals, from the message about a penalty to the answer. Whoever gets a penalty has a way to appeal
//! that works for them, the team hears about it and is reminded in time, and everyone is told the
//! same result.

mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::{ChannelType, GuildId, Permissions, Timestamp};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::bot::moderation::keep_appeal_deadlines;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::settings::UpdateGuildSettings;
use wlm_discord_bot::state::AppState;

use common::{
    MockDiscordGuildSpec, MockDiscordServer, RecordedDiscordRequest,
    create_signed_member_session_cookie, create_signed_session_cookie, mock_discord_channel,
    mock_discord_member, mock_discord_role, test_pool,
};

const GUILD: u64 = 1_430_000_000_000_000_001;
const MOD_LOG: u64 = 1_630_000_000_000_000_001;

const BOT: u64 = 1_430_000_000_000_000_100;
const OWNER: u64 = 1_430_000_000_000_000_101;
const ADMIN: u64 = 1_430_000_000_000_000_102;
const OTHER_ADMIN: u64 = 1_430_000_000_000_000_103;
const MODERATOR: u64 = 1_430_000_000_000_000_104;
const OTHER_MODERATOR: u64 = 1_430_000_000_000_000_105;
/// The bot itself is behind this one.
const AUTOMOD: u64 = 0;
const MEMBER: u64 = 1_430_000_000_000_000_200;
/// How many more members there are, with the numbers after `MEMBER`.
const OTHERS: u64 = 9;

const ROLE_BOT: u64 = 1_530_000_000_000_000_090;
/// The only role above the bot's own.
const ROLE_ABOVE_BOT: u64 = 1_530_000_000_000_000_091;
const ROLE_ADMIN: u64 = 1_530_000_000_000_000_080;
const ROLE_MODERATOR: u64 = 1_530_000_000_000_000_070;
const ROLE_MEMBER: u64 = 1_530_000_000_000_000_050;

const WEBSITE: &str = "https://bot.example.org";
const REASON: &str = "Spam in the lounge";
const APPEAL: &str = "That was my brother, he used my computer.";

const LIFT: bool = true;
const LEAVE_IT: bool = false;

struct Server {
    state: AppState,
    website: Router,
    discord: MockDiscordServer,
}

/// What everyone heard about a decision.
struct Decision {
    /// What became of the penalty, and the sentence about it for whoever decided.
    now: Value,
    note: Value,
    member_was_told: String,
    team_was_told: String,
}

impl Server {
    async fn start() -> Self {
        Self::start_with(ROLE_MEMBER).await
    }

    /// `role` is the one that the members have.
    async fn start_with(role_of_members: u64) -> Self {
        let pool = test_pool().await;
        let env = HashMap::from([
            ("GUILD_ID".to_string(), GUILD.to_string()),
            ("ALLOWED_GUILD_IDS".to_string(), GUILD.to_string()),
            ("SESSION_SECRET".to_string(), "appeals-".repeat(10)),
            ("DASHBOARD_ORIGIN".to_string(), WEBSITE.to_string()),
        ]);
        db::guilds::upsert_guild(&pool, GUILD, "Northwind", None, true)
            .await
            .unwrap();
        let settings = UpdateGuildSettings {
            mod_log_channel_id: Some(MOD_LOG),
            ..Default::default()
        };
        db::settings::upsert_guild_settings(&pool, GUILD, &settings)
            .await
            .unwrap();
        let config = AppConfig::from_map(&env);
        let state = AppState::new(pool, config, vec![], CancellationToken::new());

        let member = |id, name: &str, roles: &[u64]| mock_discord_member(GUILD, id, name, roles);
        let mut members = vec![
            member(BOT, "wlm-test-bot", &[ROLE_BOT]),
            member(OWNER, "Olive", &[]),
            member(ADMIN, "Ada", &[ROLE_ADMIN]),
            member(OTHER_ADMIN, "Ari", &[ROLE_ADMIN]),
            member(MODERATOR, "Mo", &[ROLE_MODERATOR]),
            member(OTHER_MODERATOR, "Max", &[ROLE_MODERATOR]),
        ];
        members[0].user.set_bot(true);
        members.extend((0..=OTHERS).map(|n| member(MEMBER + n, "Robin", &[role_of_members])));
        let role = |id, name, position, permissions| {
            mock_discord_role(GUILD, id, name, position, permissions, false)
        };
        let guild = MockDiscordGuildSpec {
            guild_id: GUILD,
            name: "Northwind".to_string(),
            owner_id: OWNER,
            features: vec![],
            rules_channel_id: None,
            roles: vec![
                role(GUILD, "@everyone", 0, Permissions::VIEW_CHANNEL),
                role(ROLE_MEMBER, "Member", 1, Permissions::empty()),
                role(
                    ROLE_MODERATOR,
                    "Moderator",
                    2,
                    Permissions::MODERATE_MEMBERS,
                ),
                role(ROLE_ADMIN, "Admin", 3, Permissions::ADMINISTRATOR),
                role(ROLE_BOT, "Bot", 4, Permissions::ADMINISTRATOR),
                role(ROLE_ABOVE_BOT, "Founder", 5, Permissions::empty()),
            ],
            members,
            channels: vec![mock_discord_channel(
                GUILD,
                MOD_LOG,
                ChannelType::Text,
                "mod-log",
                None,
                0,
                vec![],
            )],
        };
        let discord = MockDiscordServer::spawn(BOT, vec![guild]).await;
        discord.attach_to(&state).await;
        state.set_whole_member_list(GUILD, true);
        Self {
            website: api::build_router(state.clone()),
            state,
            discord,
        }
    }

    async fn send(
        &self,
        who: u64,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        static SESSION: AtomicU64 = AtomicU64::new(1);
        let session = format!("appeals-{}", SESSION.fetch_add(1, Ordering::Relaxed));
        let cookie = if who < MEMBER {
            // Their roles in the server decide what they may do.
            create_signed_session_cookie(&self.state, &session, who, false, true, false).await
        } else {
            let is_here = self.discord.is_member(GUILD, who);
            create_signed_member_session_cookie(&self.state, &session, who, is_here).await
        };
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
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, body)
    }

    async fn page(&self, who: u64, path: &str) -> Value {
        let (status, body) = self.send(who, Method::GET, path, None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        body
    }

    async fn post(&self, who: u64, path: &str, body: Value) -> Value {
        let (status, body) = self.send(who, Method::POST, path, Some(body)).await;
        assert!(status.is_success(), "{path}: {status} {body}");
        body
    }

    /// Someone on the team gives a member a penalty on the website. Gives back the case.
    async fn give(&self, who: u64, penalty: &str, member: u64) -> i64 {
        let (path, body) = match penalty {
            "warning" => (
                "warnings".to_string(),
                json!({"user_id": member.to_string(), "severity": "yellow"}),
            ),
            "red warning" => (
                "warnings".to_string(),
                json!({"user_id": member.to_string(), "severity": "red"}),
            ),
            "timeout" => (
                format!("members/{member}/timeout"),
                json!({"duration_minutes": 120}),
            ),
            "kick" => (format!("members/{member}/kick"), json!({})),
            "softban" => (
                format!("members/{member}/ban"),
                json!({"softban": true, "delete_message_seconds": 3600}),
            ),
            "ban" => (format!("members/{member}/ban"), json!({})),
            "temporary ban" => (
                format!("members/{member}/ban"),
                json!({"duration_minutes": 1440}),
            ),
            other => panic!("there is no {other}"),
        };
        let mut body = body;
        body["reason"] = json!(REASON);
        self.post(who, &format!("/api/{path}"), body).await;
        sqlx::query_scalar("SELECT MAX(id) FROM moderation_logs WHERE target_user_id = $1")
            .bind(member as i64)
            .fetch_one(&self.state.pool)
            .await
            .unwrap()
    }

    /// The member appeals on the website. Gives back the number of the appeal.
    async fn appeal(&self, member: u64, case_id: i64) -> i64 {
        let body = json!({"case_id": case_id, "reason": APPEAL});
        let answer = self.post(member, "/api/member/appeals", body).await;
        answer["id"].as_i64().unwrap()
    }

    /// The member got a penalty from an admin and appealed. Nobody has heard anything since.
    async fn appealed(&self, penalty: &str) -> i64 {
        let case_id = self.give(ADMIN, penalty, MEMBER).await;
        let appeal = self.appeal(MEMBER, case_id).await;
        self.discord.clear_requests();
        appeal
    }

    /// Makes their penalties as old as this.
    async fn began(&self, ago: &str) {
        let begin = format!(
            "UPDATE moderation_logs SET created_at = to_char((now() - interval '{ago}') AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')"
        );
        sqlx::query(sqlx::AssertSqlSafe(begin))
            .execute(&self.state.pool)
            .await
            .unwrap();
    }

    /// An appeal that has to be decided within some hours.
    async fn waiting(&self, issuer: u64, action: &str, hours: i64) -> i64 {
        let member = Some(MEMBER);
        let case_id = db::moderation::record_action(
            &self.state.pool,
            GUILD,
            action,
            member,
            None,
            issuer,
            REASON,
        )
        .await
        .unwrap();
        let time = |hours| (Utc::now() + Duration::hours(hours)).format("%Y-%m-%dT%H:%M:%SZ");
        sqlx::query_scalar(
            "INSERT INTO moderation_appeals (guild_id, case_id, appellant_id, original_moderator_id,
                 action, reason, timeout_at, created_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id",
        )
        .bind(GUILD as i64)
        .bind(case_id)
        .bind(MEMBER as i64)
        .bind(issuer as i64)
        .bind(action)
        .bind(APPEAL)
        .bind(time(hours).to_string())
        .bind(time(hours - 72).to_string())
        .fetch_one(&self.state.pool)
        .await
        .unwrap()
    }

    async fn decide(&self, who: u64, appeal: i64, status: &str, lift: bool) -> (StatusCode, Value) {
        let path = format!("/api/moderation/appeals/{appeal}/resolve");
        let body =
            json!({"status": status, "reason": "We talked about it.", "reverse_action": lift});
        self.send(who, Method::POST, &path, Some(body)).await
    }

    /// Another admin accepts the appeal.
    async fn accept(&self, appeal: i64, lift: bool) -> Decision {
        let (status, answer) = self.decide(OTHER_ADMIN, appeal, "overturned", lift).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["appeal"]["result"], "accepted");
        Decision {
            now: answer["penalty_now"].clone(),
            note: answer["reversal_status"].clone(),
            member_was_told: only(self.private_messages()),
            team_was_told: only(self.team_messages()),
        }
    }

    /// The appeal as someone on the team sees it in the list.
    async fn listed(&self, who: u64, appeal: i64) -> Value {
        let page = self.page(who, "/api/moderation/appeals?limit=100").await;
        find(&page["appeals"], appeal)
    }

    async fn keep_deadlines(&self) {
        keep_appeal_deadlines(&self.state, GuildId::new(GUILD))
            .await
            .unwrap();
    }

    fn requests(&self, matches: impl Fn(&RecordedDiscordRequest) -> bool) -> Vec<String> {
        let requests = self.discord.recorded_requests();
        let matching = requests.iter().filter(|request| matches(request));
        matching.map(|request| request.body.to_string()).collect()
    }

    fn team_messages(&self) -> Vec<String> {
        let channel = format!("/channels/{MOD_LOG}/messages");
        self.requests(|request| request.method == "POST" && request.path.ends_with(&channel))
    }

    fn private_messages(&self) -> Vec<String> {
        let team = format!("/channels/{MOD_LOG}/");
        self.requests(|request| {
            request.method == "POST"
                && request.path.ends_with("/messages")
                && !request.path.contains(&team)
        })
    }

    /// Whether the bot tried to change a member or a ban since the requests were cleared.
    fn left_discord_alone(&self) -> bool {
        self.requests(|request| request.method != "GET" && request.method != "POST")
            .is_empty()
    }

    fn is_timed_out(&self) -> bool {
        let until = self.discord.timed_out_until(GUILD, MEMBER);
        until.is_some_and(|until| until > Timestamp::now())
    }

    fn is_banned(&self) -> bool {
        self.discord.is_banned(GUILD, MEMBER)
    }
}

fn only(mut messages: Vec<String>) -> String {
    assert_eq!(messages.len(), 1, "{messages:#?}");
    messages.remove(0)
}

fn find(rows: &Value, id: i64) -> Value {
    let rows = rows.as_array().unwrap();
    let row = rows.iter().find(|row| row["id"] == id);
    row.unwrap_or_else(|| panic!("#{id} is not in {rows:#?}"))
        .clone()
}

#[track_caller]
fn assert_says(message: &str, words: &str) {
    assert!(message.contains(words), "{words:?} is not in {message}");
}

#[tokio::test]
async fn whoever_gets_a_penalty_is_led_to_a_page_where_they_can_appeal() {
    let server = Server::start().await;
    let penalties = [
        "warning",
        "red warning",
        "timeout",
        "kick",
        "softban",
        "ban",
        "temporary ban",
    ];
    for (penalty, member) in penalties.into_iter().zip(MEMBER..) {
        let case_id = server.give(ADMIN, penalty, member).await;
        let message = only(server.private_messages());
        assert_says(
            &message,
            &format!("{WEBSITE}/appeals?guild_id={GUILD}&case={case_id}"),
        );
        assert_says(&message, REASON);
        assert!(!message.contains("/appeal submit"), "{penalty}: {message}");

        // It works for them now, whether they are still in the server or not.
        let page = server.page(member, "/api/member/appeals").await;
        assert_eq!(find(&page["cases"], case_id)["already_appealed"], false);
        server.appeal(member, case_id).await;
        server.discord.clear_requests();
    }
}

#[tokio::test]
async fn the_team_hears_about_an_appeal_with_its_deadline_and_where_to_decide() {
    let server = Server::start().await;
    let appeal = server.appealed("timeout").await;
    // `appealed` clears what was sent, so another member appeals too.
    let case_id = server.give(ADMIN, "warning", MEMBER + 1).await;
    server.discord.clear_requests();
    let second = server.appeal(MEMBER + 1, case_id).await;
    assert_ne!(appeal, second);

    let message = only(server.team_messages());
    assert_says(&message, &format!("New Appeal #{second}"));
    assert_says(&message, &format!("Case #{case_id}"));
    assert_says(&message, APPEAL);
    let decide_by = server.listed(ADMIN, second).await["timeout_at"].clone();
    let decide_by = chrono::DateTime::parse_from_rfc3339(decide_by.as_str().unwrap()).unwrap();
    assert_says(&message, &format!("<t:{}:R>", decide_by.timestamp()));
    assert_says(
        &message,
        &format!("{WEBSITE}/g/{GUILD}/moderation?tab=appeals"),
    );
}

#[tokio::test]
async fn everyone_reads_the_same_result() {
    let server = Server::start().await;
    for (status, result, label) in [
        ("upheld", "turned_down", "Turned down"),
        ("reduced", "partly_accepted", "Partly accepted"),
        ("overturned", "accepted", "Accepted"),
    ] {
        let appeal = server.waiting(MODERATOR, "timeout", 48).await;
        let listed = server.listed(ADMIN, appeal).await;
        assert_eq!(listed["result"], "waiting");
        assert_eq!(listed["case_reason"], REASON);
        server.discord.clear_requests();
        let (code, answer) = server.decide(ADMIN, appeal, status, LIFT).await;
        assert_eq!(code, StatusCode::OK, "{answer}");

        assert_says(&only(server.private_messages()), &format!(": {label}"));
        let team = only(server.team_messages());
        assert_says(&team, &format!("Appeal #{appeal}: {label}"));
        assert_eq!(server.listed(MODERATOR, appeal).await["result"], result);
        let case_id = answer["appeal"]["case_id"].as_i64().unwrap();
        let case = server
            .page(ADMIN, &format!("/api/moderation/cases/{case_id}"))
            .await;
        assert_eq!(case["appeal"]["result"], result);
        assert_says(
            &case["comments"].to_string(),
            &format!("Appeal #{appeal}: {label}."),
        );
        let page = server.page(MEMBER, "/api/member/appeals").await;
        let mine = find(&page["appeals"], appeal);
        assert_eq!(mine["result"], result);
        assert_eq!(mine["reviewer_reason"], "We talked about it.");
        // An accepted appeal takes the case off their list.
        if result != "accepted" {
            assert_eq!(find(&page["cases"], case_id)["appeal_result"], result);
        }
        // It's too late for a second decision.
        let (code, answer) = server.decide(ADMIN, appeal, "upheld", LIFT).await;
        assert_eq!(code, StatusCode::CONFLICT);
        assert_says(&answer.to_string(), &format!("is already closed: {label}."));
    }
}

#[tokio::test]
async fn a_penalty_stands_unless_the_appeal_is_accepted() {
    let server = Server::start().await;
    for status in ["upheld", "reduced"] {
        let case_id = server.give(ADMIN, "timeout", MEMBER).await;
        let appeal = server.waiting(ADMIN, "timeout", 48).await;
        server.discord.clear_requests();
        let (code, answer) = server.decide(OTHER_ADMIN, appeal, status, LIFT).await;
        assert_eq!(code, StatusCode::OK, "{answer}");
        assert_eq!(answer["penalty_now"], Value::Null);
        assert!(server.left_discord_alone());
        assert!(server.is_timed_out());
        let case = server
            .page(ADMIN, &format!("/api/moderation/cases/{case_id}"))
            .await;
        assert_eq!(case["case"]["voided_at"], Value::Null);
    }
}

#[tokio::test]
async fn accepting_an_appeal_lifts_the_penalty() {
    for (penalty, name) in [
        ("timeout", "timeout"),
        ("ban", "ban"),
        ("temporary ban", "ban"),
    ] {
        let server = Server::start().await;
        let appeal = server.appealed(penalty).await;
        assert!(server.is_banned() || server.is_timed_out(), "{penalty}");
        let decision = server.accept(appeal, LIFT).await;
        assert_eq!(decision.now, "lifted", "{penalty}");
        assert_eq!(decision.note, format!("The {name} was lifted."));
        assert_says(&decision.member_was_told, "It was lifted");
        assert_says(&decision.team_was_told, &format!("The {name} was lifted."));
        if name == "ban" {
            assert!(!server.is_banned(), "{penalty}");
            assert_says(&decision.member_was_told, "you can join the server again");
        } else {
            assert!(!server.is_timed_out());
        }
        let timers: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM temp_bans WHERE lifted_at IS NULL")
                .fetch_one(&server.state.pool)
                .await
                .unwrap();
        assert_eq!(timers, 0, "{penalty}");
    }
}

#[tokio::test]
async fn a_penalty_that_had_already_ended_is_not_called_lifted() {
    for penalty in ["timeout", "ban", "temporary ban"] {
        for lift in [LIFT, LEAVE_IT] {
            let server = Server::start().await;
            let appeal = server.appealed(penalty).await;
            if penalty == "timeout" {
                server.discord.set_timeout(GUILD, MEMBER, None);
            } else {
                server.discord.lift_ban(GUILD, MEMBER);
            }
            let decision = server.accept(appeal, lift).await;
            assert_eq!(decision.now, "had_ended", "{penalty}");
            assert_says(&decision.member_was_told, "It had already ended.");
            assert!(server.left_discord_alone(), "{penalty}");
        }
    }
}

#[tokio::test]
async fn a_newer_penalty_stays_when_an_older_one_is_taken_back() {
    let server = Server::start().await;
    let appeal = server.appealed("timeout").await;
    let newer = server.give(ADMIN, "timeout", MEMBER).await;
    server.discord.clear_requests();
    let decision = server.accept(appeal, LIFT).await;
    assert_eq!(decision.now, "newer_penalty");
    assert_eq!(
        decision.note,
        format!(
            "They have another timeout now, which stays. The newest one on record is Case #{newer}."
        )
    );
    assert_says(&decision.member_was_told, "that one still applies");
    assert!(server.left_discord_alone());
    assert!(server.is_timed_out());
}

#[tokio::test]
async fn a_newer_penalty_that_is_over_is_not_said_to_apply() {
    for penalty in ["timeout", "ban", "temporary ban"] {
        for lift in [LIFT, LEAVE_IT] {
            let server = Server::start().await;
            let appeal = server.appealed(penalty).await;
            let action = if penalty == "timeout" { penalty } else { "ban" };
            db::moderation::record_action(
                &server.state.pool,
                GUILD,
                action,
                Some(MEMBER),
                None,
                ADMIN,
                REASON,
            )
            .await
            .unwrap();
            if penalty == "timeout" {
                server.discord.set_timeout(GUILD, MEMBER, None);
            } else {
                server.discord.lift_ban(GUILD, MEMBER);
            }
            let decision = server.accept(appeal, lift).await;
            assert_eq!(decision.now, "had_ended", "{penalty}: {}", decision.note);
            assert_says(&decision.member_was_told, "It had already ended.");
        }
    }
}

#[tokio::test]
async fn a_penalty_given_in_discord_itself_stays() {
    // The timeout they appealed is over. Someone gave them a longer one in Discord.
    let server = Server::start().await;
    let appeal = server.appealed("timeout").await;
    server.began("3 hours").await;
    let in_a_week = Timestamp::from_unix_timestamp(Utc::now().timestamp() + 604_800).unwrap();
    server.discord.set_timeout(GUILD, MEMBER, Some(in_a_week));
    let decision = server.accept(appeal, LIFT).await;
    assert_eq!(decision.now, "newer_penalty");
    assert_eq!(decision.note, "They have another timeout now, which stays.");
    assert_says(&decision.member_was_told, "that one still applies");
    assert!(server.is_timed_out());

    // The case is so old that it doesn't say how long the timeout was.
    let server = Server::start().await;
    let appeal = server.waiting(ADMIN, "timeout", 48).await;
    server.discord.set_timeout(GUILD, MEMBER, Some(in_a_week));
    assert_eq!(server.accept(appeal, LIFT).await.now, "newer_penalty");
    assert!(server.is_timed_out());

    // Their temporary ban is over, but they are banned again.
    let server = Server::start().await;
    let appeal = server.appealed("temporary ban").await;
    sqlx::query("UPDATE temp_bans SET lifted_at = utc_now_iso()")
        .execute(&server.state.pool)
        .await
        .unwrap();
    let decision = server.accept(appeal, LIFT).await;
    assert_eq!(decision.now, "newer_penalty");
    assert_says(&decision.member_was_told, "that one still applies");
    assert!(server.is_banned());
}

#[tokio::test]
async fn members_are_not_told_that_a_penalty_was_lifted_if_it_was_not() {
    // Discord doesn't let the bot do it.
    for (penalty, method, path) in [
        ("timeout", "PATCH", "/members/"),
        ("ban", "DELETE", "/bans/"),
    ] {
        let server = Server::start().await;
        let appeal = server.appealed(penalty).await;
        server
            .discord
            .add_failing_route(method, path, StatusCode::FORBIDDEN);
        let decision = server.accept(appeal, LIFT).await;
        assert_eq!(decision.now, "not_lifted", "{penalty}");
        assert_says(decision.note.as_str().unwrap(), "lift it in Discord");
        assert_says(&decision.team_was_told, "lift it in Discord");
        assert_says(
            &decision.member_was_told,
            "It hasn't been lifted on Discord",
        );
        assert!(server.is_banned() || server.is_timed_out(), "{penalty}");
    }

    // Whoever decided didn't want to.
    for penalty in ["timeout", "ban", "temporary ban"] {
        let server = Server::start().await;
        let appeal = server.appealed(penalty).await;
        let decision = server.accept(appeal, LEAVE_IT).await;
        assert_eq!(decision.now, "not_lifted", "{penalty}");
        assert_says(
            decision.note.as_str().unwrap(),
            "wasn't lifted and still applies",
        );
        assert_says(
            &decision.member_was_told,
            "It hasn't been lifted on Discord",
        );
        assert!(server.left_discord_alone(), "{penalty}");
    }
}

#[tokio::test]
async fn the_bot_says_so_if_it_could_not_check() {
    for (penalty, path) in [("ban", "/bans/"), ("temporary ban", "/bans/")] {
        let server = Server::start().await;
        let appeal = server.appealed(penalty).await;
        server
            .discord
            .add_failing_route("GET", path, StatusCode::FORBIDDEN);
        let decision = server.accept(appeal, LIFT).await;
        assert_eq!(decision.now, "unknown", "{penalty}");
        assert_says(decision.note.as_str().unwrap(), "couldn't be checked");
        assert_says(&decision.team_was_told, "couldn't be checked");
        assert_says(&decision.member_was_told, "We couldn't check whether");
        assert!(server.left_discord_alone(), "{penalty}");
    }
}

#[tokio::test]
async fn a_timeout_of_someone_who_left_is_judged_by_its_length() {
    for (began, now) in [("1 hour", "unknown"), ("3 hours", "had_ended")] {
        let server = Server::start().await;
        let appeal = server.appealed("timeout").await;
        server.began(began).await;
        server.discord.leave(GUILD, MEMBER);
        let decision = server.accept(appeal, LIFT).await;
        assert_eq!(decision.now, now, "{began}: {}", decision.note);
    }

    // Discord doesn't say whether a newer one still applies.
    let server = Server::start().await;
    let appeal = server.appealed("timeout").await;
    server.give(ADMIN, "timeout", MEMBER).await;
    server.discord.leave(GUILD, MEMBER);
    server.discord.clear_requests();
    assert_eq!(server.accept(appeal, LIFT).await.now, "unknown");
}

#[tokio::test]
async fn nothing_is_said_about_lifting_a_warning_or_a_kick() {
    for penalty in ["warning", "kick", "softban"] {
        let server = Server::start().await;
        let appeal = server.appealed(penalty).await;
        let decision = server.accept(appeal, LIFT).await;
        assert_eq!(decision.now, "not_on_discord", "{penalty}");
        assert_eq!(decision.note, Value::Null, "{penalty}");
        assert_says(
            &decision.member_was_told,
            "doesn't count against you anymore.",
        );
        assert!(!decision.member_was_told.contains("lifted"), "{penalty}");
        assert!(!decision.team_was_told.contains("On Discord"), "{penalty}");
        assert!(server.left_discord_alone(), "{penalty}");
    }
}

#[tokio::test]
async fn taking_a_penalty_back_accepts_the_appeal_that_was_waiting() {
    let server = Server::start().await;
    let appeal = server.appealed("timeout").await;
    let case_id = server.listed(ADMIN, appeal).await["case_id"].clone();
    let path = format!("/api/moderation/cases/{case_id}/void");
    let body = json!({"reason": "Wrong person", "reverse": true});
    let answer = server.post(OTHER_ADMIN, &path, body).await;
    assert_eq!(answer["penalty_now"], "lifted");
    assert_eq!(answer["reversal_status"], "The timeout was lifted.");
    assert!(!server.is_timed_out());

    let member = only(server.private_messages());
    assert_says(&member, ": Accepted");
    assert_says(&member, "It was lifted.");
    assert_says(
        &member,
        "The moderators took this penalty back: Wrong person",
    );
    assert_says(
        &only(server.team_messages()),
        &format!("Appeal #{appeal}: Accepted (DM sent)"),
    );
    assert_eq!(server.listed(ADMIN, appeal).await["result"], "accepted");
}

#[tokio::test]
async fn an_appeal_that_nobody_decides_about_runs_out() {
    let server = Server::start().await;
    let appeal = server.waiting(MODERATOR, "timeout", -1).await;
    let in_time = server.waiting(MODERATOR, "warn_yellow", 48).await;
    server.keep_deadlines().await;

    let member = only(server.private_messages());
    assert_says(&member, ": Not decided in time");
    assert_says(&member, "within 72 hours, so the timeout stands.");
    let team = only(server.team_messages());
    assert_says(&team, &format!("Appeal #{appeal}: Not decided in time"));

    let page = server.page(MEMBER, "/api/member/appeals").await;
    for shown in [
        find(&page["appeals"], appeal),
        server.listed(ADMIN, appeal).await,
    ] {
        assert_eq!(shown["result"], "ran_out");
        // Nobody decided, so nobody gave a reason.
        assert_eq!(shown["reviewer_reason"], Value::Null);
    }
    assert_eq!(server.listed(ADMIN, in_time).await["result"], "waiting");

    server.discord.clear_requests();
    server.keep_deadlines().await;
    assert!(server.discord.recorded_requests().is_empty());
}

#[tokio::test]
async fn the_team_is_reminded_once_before_an_appeal_runs_out() {
    let server = Server::start().await;
    let soon = server.waiting(MODERATOR, "timeout", 20).await;
    let sooner = server.waiting(MODERATOR, "warn_red", 5).await;
    let later = server.waiting(MODERATOR, "timeout", 30).await;
    let decided = server.waiting(MODERATOR, "timeout", 10).await;
    let (code, answer) = server.decide(ADMIN, decided, "upheld", LIFT).await;
    assert_eq!(code, StatusCode::OK, "{answer}");
    server.discord.clear_requests();

    server.keep_deadlines().await;
    let message = only(server.team_messages());
    assert_says(&message, "2 Appeals Run Out Soon");
    let place = |appeal| message.find(&format!("Appeal #{appeal}**"));
    assert!(place(sooner).unwrap() < place(soon).unwrap(), "{message}");
    assert_eq!((place(later), place(decided)), (None, None), "{message}");
    assert_says(
        &message,
        &format!("{WEBSITE}/g/{GUILD}/moderation?tab=appeals"),
    );
    assert!(server.private_messages().is_empty());

    server.discord.clear_requests();
    server.keep_deadlines().await;
    assert!(server.team_messages().is_empty());
}

#[tokio::test]
async fn a_reminder_that_did_not_arrive_is_sent_again() {
    let server = Server::start().await;
    let appeal = server.waiting(MODERATOR, "timeout", 20).await;
    server
        .discord
        .add_failing_route("POST", "/messages", StatusCode::FORBIDDEN);
    server.keep_deadlines().await;
    server.discord.clear_failing_routes();
    server.discord.clear_requests();
    server.keep_deadlines().await;
    assert_says(
        &only(server.team_messages()),
        &format!("Appeal #{appeal}**"),
    );
}

#[tokio::test]
async fn the_list_says_beforehand_what_someone_cannot_decide() {
    let server = Server::start().await;
    for issuer in [MODERATOR, ADMIN, AUTOMOD] {
        for action in ["warn_yellow", "timeout", "ban"] {
            for viewer in [MODERATOR, OTHER_MODERATOR, ADMIN, OWNER] {
                for (key, status, lift) in [
                    ("turn_down", "upheld", LEAVE_IT),
                    ("accept", "reduced", LEAVE_IT),
                    ("accept", "overturned", LEAVE_IT),
                    ("lift", "overturned", LIFT),
                ] {
                    let appeal = server.waiting(issuer, action, 48).await;
                    let why_not = server.listed(viewer, appeal).await["cannot"][key].clone();
                    let (code, answer) = server.decide(viewer, appeal, status, lift).await;
                    let expected = match why_not {
                        Value::Null => StatusCode::OK,
                        _ => StatusCode::FORBIDDEN,
                    };
                    assert_eq!(
                        code, expected,
                        "{viewer} {key} {action} by {issuer}: {why_not} but {answer}"
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn the_list_says_if_the_bot_cannot_lift_a_timeout() {
    let server = Server::start_with(ROLE_ABOVE_BOT).await;
    let appeal = server.waiting(ADMIN, "timeout", 48).await;
    let cannot = server.listed(OWNER, appeal).await["cannot"].clone();
    assert_eq!(
        (&cannot["turn_down"], &cannot["accept"]),
        (&Value::Null, &Value::Null)
    );
    assert_says(cannot["lift"].as_str().unwrap(), "bot's highest role");
    let (code, answer) = server.decide(OWNER, appeal, "overturned", LIFT).await;
    assert_eq!(code, StatusCode::FORBIDDEN, "{answer}");
    let (code, answer) = server.decide(OWNER, appeal, "overturned", LEAVE_IT).await;
    assert_eq!(code, StatusCode::OK, "{answer}");

    // A warning isn't lifted, so it doesn't matter there.
    let warning = server.waiting(ADMIN, "warn_yellow", 48).await;
    let cannot = server.listed(OWNER, warning).await["cannot"].clone();
    assert_eq!(cannot["lift"], Value::Null);
}

#[tokio::test]
async fn a_moderator_can_accept_an_appeal_about_a_colleague_but_not_void_the_case() {
    let server = Server::start().await;
    let case_id = server.give(MODERATOR, "timeout", MEMBER).await;
    let void = json!({"reason": "Wrong person", "reverse": true});
    let path = format!("/api/moderation/cases/{case_id}/void");
    let (code, answer) = server
        .send(OTHER_MODERATOR, Method::POST, &path, Some(void))
        .await;
    assert_eq!(code, StatusCode::FORBIDDEN, "{answer}");
    assert_says(&answer.to_string(), "higher role");
    assert!(server.is_timed_out());

    let appeal = server.appeal(MEMBER, case_id).await;
    let (code, answer) = server.decide(MODERATOR, appeal, "overturned", LIFT).await;
    assert_eq!(code, StatusCode::FORBIDDEN, "{answer}");
    let (code, answer) = server
        .decide(OTHER_MODERATOR, appeal, "overturned", LIFT)
        .await;
    assert_eq!(code, StatusCode::OK, "{answer}");
    assert_eq!(answer["penalty_now"], "lifted");
    assert!(!server.is_timed_out());

    // An admin's penalty stays out of reach.
    let by_admin = server.waiting(ADMIN, "timeout", 48).await;
    for decision in ["overturned", "reduced"] {
        let (code, answer) = server
            .decide(OTHER_MODERATOR, by_admin, decision, LEAVE_IT)
            .await;
        assert_eq!(code, StatusCode::FORBIDDEN, "{answer}");
        assert_says(&answer.to_string(), "only an admin can take it back");
    }
}

#[tokio::test]
async fn the_reason_why_someone_cannot_decide_fits() {
    let server = Server::start().await;
    let cannot = |appeal: i64, who: u64| {
        let server = &server;
        async move { server.listed(who, appeal).await["cannot"].clone() }
    };
    let everything = json!({"turn_down": null, "accept": null, "lift": null});

    let own = server.waiting(MODERATOR, "timeout", 48).await;
    let why = "You gave this penalty, so someone else has to decide.";
    assert_eq!(
        cannot(own, MODERATOR).await,
        json!({"turn_down": why, "accept": why, "lift": why})
    );
    assert_eq!(cannot(own, OTHER_MODERATOR).await, everything);
    assert_eq!(cannot(own, ADMIN).await, everything);

    // Moderators can turn down an appeal about an admin's penalty, but not accept it.
    let by_admin = server.waiting(ADMIN, "timeout", 48).await;
    let why = "An admin gave this penalty, so only an admin can take it back.";
    assert_eq!(
        cannot(by_admin, MODERATOR).await,
        json!({"turn_down": null, "accept": why, "lift": why})
    );
    assert_eq!(cannot(by_admin, OTHER_ADMIN).await, everything);

    // What automod did can be taken back by anyone, but not everyone may lift a ban.
    let automatic = server.waiting(AUTOMOD, "ban", 48).await;
    let moderator = cannot(automatic, MODERATOR).await;
    assert_eq!(
        (&moderator["turn_down"], &moderator["accept"]),
        (&Value::Null, &Value::Null)
    );
    assert_says(moderator["lift"].as_str().unwrap(), "Ban Members");
    assert_eq!(cannot(automatic, ADMIN).await, everything);

    // There is nothing to say anymore once it's decided.
    let (code, answer) = server.decide(ADMIN, own, "upheld", LIFT).await;
    assert_eq!(code, StatusCode::OK, "{answer}");
    assert_eq!(cannot(own, MODERATOR).await, Value::Null);
}

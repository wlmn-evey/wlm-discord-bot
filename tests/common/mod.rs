use std::collections::BTreeMap;
use std::ffi::c_int;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, Once, OnceLock};
use std::time::{Duration as StdDuration, Instant};

use axum::http::{StatusCode, header};
use axum_extra::extract::SignedCookieJar;
use axum_extra::extract::cookie::Cookie;
use chrono::{Duration, Utc};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, PgConnection, PgPool};
use tokio::sync::{Mutex as AsyncMutex, OnceCell};

use wlm_discord_bot::api::auth::SESSION_COOKIE_NAME;
use wlm_discord_bot::db;
use wlm_discord_bot::db::sessions::NewSession;
use wlm_discord_bot::state::AppState;

static TEST_DB_COUNTER: AtomicU64 = AtomicU64::new(0);
#[allow(dead_code)]
static TEST_SESSION_PUBLIC_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

#[allow(dead_code)]
struct TemplateDb {
    admin_url: String,
    db_name: String,
}

#[allow(dead_code)]
static TEMPLATE_DB: OnceCell<TemplateDb> = OnceCell::const_new();
#[allow(dead_code)]
static TEMPLATE_CLONE_LOCK: AsyncMutex<()> = AsyncMutex::const_new(());

/// RAII drop guard that cleans up a temporary file or directory (plus SQLite WAL/SHM sidecars
/// if present) even when a test panics mid-assertion.
#[allow(dead_code)]
pub struct TempPathGuard(pub PathBuf);

impl TempPathGuard {
    #[allow(dead_code)]
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempPathGuard {
    fn drop(&mut self) {
        if self.0.is_dir() {
            let _ = std::fs::remove_dir_all(&self.0);
        } else {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_file(format!("{}-wal", self.0.display()));
            let _ = std::fs::remove_file(format!("{}-shm", self.0.display()));
        }
    }
}

/// RAII drop guard that aborts a spawned background task (e.g. a local mock HTTP server)
/// automatically when the test exits or unwinds.
#[allow(dead_code)]
pub struct AbortOnDrop(pub tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[allow(dead_code)]
struct CleanupState {
    dbs: Vec<(String, String)>,
    shutdown: bool,
    done: bool,
}

#[allow(dead_code)]
struct CleanupCoordinator {
    state: Mutex<CleanupState>,
    wake_worker: Condvar,
    wake_exit: Condvar,
}

#[allow(dead_code)]
static CLEANUP_COORDINATOR: OnceLock<CleanupCoordinator> = OnceLock::new();
#[allow(dead_code)]
static CLEANUP_WORKER_STARTED: Once = Once::new();

unsafe extern "C" {
    #[allow(dead_code)]
    fn atexit(cb: extern "C" fn()) -> c_int;
}

#[allow(dead_code)]
fn cleanup_coordinator() -> &'static CleanupCoordinator {
    let coord = CLEANUP_COORDINATOR.get_or_init(|| CleanupCoordinator {
        state: Mutex::new(CleanupState {
            dbs: Vec::new(),
            shutdown: false,
            done: false,
        }),
        wake_worker: Condvar::new(),
        wake_exit: Condvar::new(),
    });
    CLEANUP_WORKER_STARTED.call_once(|| {
        // Spawn a dedicated OS thread with intact Rust TLS before `main()` exits.
        // At process exit, `atexit` runs after `std::rt::cleanup()` destroys the main
        // thread's TLS (making `tokio` unusable on the main thread), so `atexit` only
        // signals this worker thread via `Mutex`/`Condvar` and waits for completion.
        if std::thread::Builder::new()
            .name("wlm-test-db-reaper".to_string())
            .spawn(move || cleanup_worker_main(coord))
            .is_ok()
        {
            // SAFETY: `signal_test_db_cleanup` is a valid `extern "C" fn()` that never unwinds.
            unsafe {
                let _ = atexit(signal_test_db_cleanup);
            }
        }
    });
    coord
}

#[allow(dead_code)]
fn register_test_db_for_cleanup(admin_url: String, db_name: String) {
    let coord = cleanup_coordinator();
    let mut state = coord.state.lock().unwrap_or_else(|e| e.into_inner());
    state.dbs.push((admin_url, db_name));
}

#[allow(dead_code)]
extern "C" fn signal_test_db_cleanup() {
    let Some(coord) = CLEANUP_COORDINATOR.get() else {
        return;
    };
    let mut state = coord.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.dbs.is_empty() {
        state.shutdown = true;
        coord.wake_worker.notify_one();
        return;
    }
    state.shutdown = true;
    coord.wake_worker.notify_one();

    let deadline = Instant::now() + StdDuration::from_secs(20);
    while !state.done {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        if remaining.is_zero() {
            break;
        }
        let (next_state, timeout_res) = coord
            .wake_exit
            .wait_timeout(state, remaining)
            .unwrap_or_else(|e| e.into_inner());
        state = next_state;
        if timeout_res.timed_out() {
            break;
        }
    }
}

#[allow(dead_code)]
fn cleanup_worker_main(coord: &'static CleanupCoordinator) {
    struct NotifyDone<'a>(&'a CleanupCoordinator);
    impl Drop for NotifyDone<'_> {
        fn drop(&mut self) {
            let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
            state.done = true;
            self.0.wake_exit.notify_all();
        }
    }

    let entries = {
        let mut state = coord.state.lock().unwrap_or_else(|e| e.into_inner());
        while !state.shutdown {
            state = coord
                .wake_worker
                .wait(state)
                .unwrap_or_else(|e| e.into_inner());
        }
        std::mem::take(&mut state.dbs)
    };

    let _notify_done = NotifyDone(coord);
    if entries.is_empty() {
        return;
    }

    let _ = std::panic::catch_unwind(|| {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };

        rt.block_on(async move {
            let _ = tokio::time::timeout(
                StdDuration::from_secs(15),
                drop_registered_databases(entries),
            )
            .await;
        });
        rt.shutdown_timeout(StdDuration::from_secs(2));
    });
}

#[allow(dead_code)]
async fn drop_registered_databases(entries: Vec<(String, String)>) {
    let mut by_admin: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (admin_url, db_name) in entries {
        by_admin.entry(admin_url).or_default().push(db_name);
    }

    for (admin_url, db_names) in by_admin {
        let Ok(base_opts) = PgConnectOptions::from_str(&admin_url) else {
            continue;
        };
        let Ok(mut admin_conn) = PgConnection::connect_with(&base_opts).await else {
            continue;
        };

        // Drop in reverse registration order so cloned per-test DBs are removed before
        // the per-process template DB.
        for db_name in db_names.into_iter().rev() {
            if !db_name.starts_with("wlm_test_")
                || !db_name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                continue;
            }

            let _ = sqlx::query(
                "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
                 WHERE datname = $1 AND pid <> pg_backend_pid()",
            )
            .bind(&db_name)
            .execute(&mut admin_conn)
            .await;

            let drop_force_sql = format!("DROP DATABASE IF EXISTS \"{db_name}\" WITH (FORCE)");
            if sqlx::query(sqlx::AssertSqlSafe(drop_force_sql))
                .execute(&mut admin_conn)
                .await
                .is_err()
            {
                let drop_sql = format!("DROP DATABASE IF EXISTS \"{db_name}\"");
                let _ = sqlx::query(sqlx::AssertSqlSafe(drop_sql))
                    .execute(&mut admin_conn)
                    .await;
            }
        }

        let _ = admin_conn.close().await;
    }
}

#[allow(dead_code)]
pub fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    trimmed.eq_ignore_ascii_case("localhost")
        || trimmed.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Resolve the PostgreSQL admin URL for disposable test databases safely.
///
/// Prefers `TEST_DATABASE_URL`. When `TEST_DATABASE_URL` is unset, falls back to `DATABASE_URL`
/// **only** if its host is an explicit loopback address (`localhost`, `127.0.0.1`, `::1`);
/// otherwise panics so tests can never accidentally run `CREATE DATABASE` / `DROP DATABASE`
/// against a remote or production PostgreSQL server.
#[allow(dead_code)]
pub fn resolve_test_admin_url_from(
    test_database_url: Option<&str>,
    database_url: Option<&str>,
) -> String {
    if let Some(trimmed) = test_database_url.map(str::trim).filter(|s| !s.is_empty()) {
        return trimmed.to_string();
    }

    if let Some(trimmed) = database_url.map(str::trim).filter(|s| !s.is_empty()) {
        let parsed = url::Url::parse(trimmed).unwrap_or_else(|err| {
            panic!(
                "DATABASE_URL is not a valid PostgreSQL URL ({err}); \
                 set TEST_DATABASE_URL explicitly for integration tests"
            )
        });
        let host = parsed.host_str().unwrap_or("");
        assert!(
            is_loopback_host(host),
            "Refusing to run integration tests against non-local DATABASE_URL host `{host}`! \
             Set TEST_DATABASE_URL explicitly to a disposable local/test PostgreSQL instance."
        );
        return trimmed.to_string();
    }

    "postgres://wlm:wlm@127.0.0.1:5432/postgres".to_string()
}

#[allow(dead_code)]
fn resolve_test_admin_url() -> String {
    let test_url = std::env::var("TEST_DATABASE_URL").ok();
    let db_url = std::env::var("DATABASE_URL").ok();
    resolve_test_admin_url_from(test_url.as_deref(), db_url.as_deref())
}

#[allow(dead_code)]
async fn ensure_no_active_connections(admin_conn: &mut PgConnection, db_name: &str) {
    for _ in 0..20 {
        let _ = sqlx::query(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
             WHERE datname = $1 AND pid <> pg_backend_pid()",
        )
        .bind(db_name)
        .execute(&mut *admin_conn)
        .await;

        let active: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_stat_activity \
             WHERE datname = $1 AND pid <> pg_backend_pid()",
        )
        .bind(db_name)
        .fetch_one(&mut *admin_conn)
        .await
        .unwrap_or(0);
        if active == 0 {
            return;
        }
        tokio::time::sleep(StdDuration::from_millis(10)).await;
    }
}

#[allow(dead_code)]
async fn get_or_init_template_db(admin_url: &str) -> &'static TemplateDb {
    TEMPLATE_DB
        .get_or_init(|| async {
            let base_opts = PgConnectOptions::from_str(admin_url)
                .expect("TEST_DATABASE_URL / DATABASE_URL must be a valid PostgreSQL URL");
            let tpl_name = format!(
                "wlm_test_tpl_{}_{:08x}",
                std::process::id(),
                rand::random::<u32>()
            );

            let mut admin_conn = PgConnection::connect_with(&base_opts)
                .await
                .expect("connect to PostgreSQL admin database (set TEST_DATABASE_URL)");
            let create_sql = format!("CREATE DATABASE \"{tpl_name}\"");
            sqlx::query(sqlx::AssertSqlSafe(create_sql))
                .execute(&mut admin_conn)
                .await
                .expect("create per-process template test database");
            register_test_db_for_cleanup(admin_url.to_string(), tpl_name.clone());

            let tpl_pool = PgPoolOptions::new()
                .max_connections(1)
                .connect_with(base_opts.clone().database(&tpl_name))
                .await
                .expect("connect to template test database for migrations");
            sqlx::migrate!("./migrations")
                .run(&tpl_pool)
                .await
                .expect("run PostgreSQL migrations on template test database");
            tpl_pool.close().await;

            // Wait until PostgreSQL tears down the migration backend so subsequent
            // `CREATE DATABASE ... TEMPLATE` clones never race with a lingering session.
            ensure_no_active_connections(&mut admin_conn, &tpl_name).await;
            let _ = admin_conn.close().await;

            TemplateDb {
                admin_url: admin_url.to_string(),
                db_name: tpl_name,
            }
        })
        .await
}

#[allow(dead_code)]
pub async fn raw_test_pool() -> PgPool {
    let admin_url = resolve_test_admin_url();
    let base_opts = PgConnectOptions::from_str(&admin_url)
        .expect("TEST_DATABASE_URL / DATABASE_URL must be a valid PostgreSQL URL");
    let seq = TEST_DB_COUNTER.fetch_add(1, Ordering::Relaxed);
    let db_name = format!(
        "wlm_test_{}_{}_{:08x}",
        std::process::id(),
        seq,
        rand::random::<u32>()
    );

    let mut admin_conn = PgConnection::connect_with(&base_opts)
        .await
        .expect("connect to PostgreSQL admin database (set TEST_DATABASE_URL)");
    let create_sql = format!("CREATE DATABASE \"{db_name}\"");
    sqlx::query(sqlx::AssertSqlSafe(create_sql))
        .execute(&mut admin_conn)
        .await
        .expect("create isolated test database");
    register_test_db_for_cleanup(admin_url, db_name.clone());
    let _ = admin_conn.close().await;

    let test_opts = base_opts.database(&db_name);
    PgPoolOptions::new()
        .max_connections(4)
        .connect_with(test_opts)
        .await
        .expect("connect to isolated test database")
}

#[allow(dead_code)]
pub async fn test_pool() -> PgPool {
    let admin_url = resolve_test_admin_url();
    let tpl = get_or_init_template_db(&admin_url).await;
    if tpl.admin_url != admin_url {
        let pool = raw_test_pool().await;
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .expect("run PostgreSQL migrations on test database");
        return pool;
    }

    let base_opts = PgConnectOptions::from_str(&admin_url)
        .expect("TEST_DATABASE_URL / DATABASE_URL must be a valid PostgreSQL URL");
    let seq = TEST_DB_COUNTER.fetch_add(1, Ordering::Relaxed);
    let db_name = format!(
        "wlm_test_{}_{}_{:08x}",
        std::process::id(),
        seq,
        rand::random::<u32>()
    );

    {
        let _clone_guard = TEMPLATE_CLONE_LOCK.lock().await;
        let mut admin_conn = PgConnection::connect_with(&base_opts)
            .await
            .expect("connect to PostgreSQL admin database (set TEST_DATABASE_URL)");
        let create_sql = format!("CREATE DATABASE \"{db_name}\" TEMPLATE \"{}\"", tpl.db_name);
        let mut last_err = None;
        for attempt in 0..5 {
            match sqlx::query(sqlx::AssertSqlSafe(create_sql.clone()))
                .execute(&mut admin_conn)
                .await
            {
                Ok(_) => {
                    last_err = None;
                    break;
                }
                Err(err) if attempt < 4 => {
                    last_err = Some(err);
                    ensure_no_active_connections(&mut admin_conn, &tpl.db_name).await;
                    tokio::time::sleep(StdDuration::from_millis(25 * (attempt as u64 + 1))).await;
                }
                Err(err) => {
                    last_err = Some(err);
                    break;
                }
            }
        }
        if let Some(err) = last_err {
            panic!(
                "create isolated test database from template `{}`: {err}",
                tpl.db_name
            );
        }
        register_test_db_for_cleanup(admin_url, db_name.clone());
        let _ = admin_conn.close().await;
    }

    let test_opts = base_opts.database(&db_name);
    PgPoolOptions::new()
        .max_connections(4)
        .connect_with(test_opts)
        .await
        .expect("connect to isolated test database")
}

/// Helper: create a persisted server-side staff session and return the signed `Cookie` header value.
#[allow(dead_code)]
pub async fn create_signed_session_cookie(
    state: &AppState,
    session_id: &str,
    user_id: u64,
    is_admin: bool,
    is_moderator: bool,
    is_welcome_wagon: bool,
) -> String {
    create_signed_scoped_session_cookie(
        state,
        session_id,
        user_id,
        is_admin,
        is_moderator,
        is_welcome_wagon,
        true,
        "staff",
    )
    .await
}

/// Helper: create a persisted server-side member-scoped session and return the signed `Cookie` header value.
#[allow(dead_code)]
pub async fn create_signed_member_session_cookie(
    state: &AppState,
    session_id: &str,
    user_id: u64,
    is_guild_member: bool,
) -> String {
    create_signed_scoped_session_cookie(
        state,
        session_id,
        user_id,
        false,
        false,
        false,
        is_guild_member,
        "member",
    )
    .await
}

#[allow(dead_code, clippy::too_many_arguments)]
pub async fn create_signed_scoped_session_cookie(
    state: &AppState,
    session_id: &str,
    user_id: u64,
    is_admin: bool,
    is_moderator: bool,
    is_welcome_wagon: bool,
    is_guild_member: bool,
    session_scope: &str,
) -> String {
    let seq = TEST_SESSION_PUBLIC_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let public_id = format!("pub-slot-{user_id}-{seq}");
    db::sessions::create_session(
        &state.pool,
        &NewSession {
            id: session_id,
            public_id: &public_id,
            user_id,
            username: "tester",
            display_name: "Tester",
            avatar_url: None,
            is_admin,
            is_moderator,
            is_welcome_wagon,
            is_guild_member,
            session_scope,
            user_agent: Some("test-agent"),
            expires_at: Utc::now() + Duration::days(1),
        },
    )
    .await
    .unwrap();

    let jar = SignedCookieJar::new(state.cookie_key.clone())
        .add(Cookie::new(SESSION_COOKIE_NAME, session_id.to_string()));
    let resp = axum::response::IntoResponse::into_response((jar, StatusCode::OK));
    let set_cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    set_cookie.split(';').next().unwrap().to_string()
}

/// Recorded outbound Discord REST request captured by [`MockDiscordServer`].
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct RecordedDiscordRequest {
    pub method: String,
    pub path: String,
    pub body: serde_json::Value,
    pub audit_reason: Option<String>,
}

/// Guild seed specification for [`MockDiscordServer`].
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct MockDiscordGuildSpec {
    pub guild_id: u64,
    pub name: String,
    pub owner_id: u64,
    pub features: Vec<String>,
    pub rules_channel_id: Option<u64>,
    pub roles: Vec<serenity::model::guild::Role>,
    pub members: Vec<serenity::model::guild::Member>,
    pub channels: Vec<serenity::model::channel::GuildChannel>,
}

#[allow(dead_code)]
pub fn mock_discord_role(
    guild_id: u64,
    id: u64,
    name: &str,
    position: i16,
    permissions: serenity::model::permissions::Permissions,
    managed: bool,
) -> serenity::model::guild::Role {
    let mut role = serenity::model::guild::Role::default();
    role.id = serenity::model::id::RoleId::new(id);
    role.guild_id = serenity::model::id::GuildId::new(guild_id);
    role.name = name.parse().unwrap();
    role.position = position;
    role.permissions = permissions;
    let mut val = serde_json::to_value(&role).unwrap();
    val["managed"] = serde_json::json!(managed);
    serde_json::from_value(val).unwrap()
}

#[allow(dead_code)]
pub fn mock_discord_member(
    guild_id: u64,
    user_id: u64,
    username: &str,
    roles: &[u64],
) -> serenity::model::guild::Member {
    let mut user = serenity::model::user::User::default();
    user.id = serenity::model::id::UserId::new(user_id);
    user.name = username.parse().unwrap();
    let mut member = serenity::model::guild::Member::default();
    member.guild_id = serenity::model::id::GuildId::new(guild_id);
    member.user = user;
    let role_ids: Vec<String> = roles.iter().map(|r| r.to_string()).collect();
    member.roles = serde_json::from_value(serde_json::json!(role_ids)).unwrap();
    member
}

#[allow(dead_code, clippy::too_many_arguments)]
pub fn mock_discord_channel(
    guild_id: u64,
    id: u64,
    kind: serenity::model::channel::ChannelType,
    name: &str,
    parent_id: Option<u64>,
    position: u16,
    overwrites: Vec<serenity::model::channel::PermissionOverwrite>,
) -> serenity::model::channel::GuildChannel {
    let mut ch = serenity::model::channel::GuildChannel::default();
    ch.id = serenity::model::id::ChannelId::new(id);
    ch.base.guild_id = serenity::model::id::GuildId::new(guild_id);
    ch.base.kind = kind;
    ch.base.name = name.parse().unwrap();
    ch.parent_id = parent_id.map(serenity::model::id::ChannelId::new);
    ch.position = position;
    ch.permission_overwrites =
        serde_json::from_value(serde_json::to_value(overwrites).unwrap()).unwrap();
    ch
}

#[allow(dead_code)]
struct MockGuildData {
    roles: Vec<serenity::model::guild::Role>,
    members: std::collections::HashMap<u64, serenity::model::guild::Member>,
    channels: Vec<serenity::model::channel::GuildChannel>,
    next_channel_list: Option<Vec<serenity::model::channel::GuildChannel>>,
    /// Who is banned, with the reason that Discord keeps.
    bans: std::collections::HashMap<u64, Option<String>>,
}

#[allow(dead_code)]
struct MockDiscordInner {
    bot_uid: u64,
    guilds: std::collections::HashMap<u64, MockGuildData>,
    requests: Vec<RecordedDiscordRequest>,
    failing_routes: Vec<(String, String, StatusCode)>,
}

#[allow(dead_code)]
struct MockDiscordShared {
    inner: Mutex<MockDiscordInner>,
    next_id: AtomicU64,
}

impl MockDiscordShared {
    #[allow(dead_code)]
    fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::SeqCst)
    }

    #[allow(dead_code)]
    fn record_and_check_failure(
        &self,
        method: &str,
        path: &str,
        headers: &axum::http::HeaderMap,
        body: &serde_json::Value,
    ) -> Option<StatusCode> {
        let audit_reason = headers
            .get("x-audit-log-reason")
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.requests.push(RecordedDiscordRequest {
            method: method.to_string(),
            path: path.to_string(),
            body: body.clone(),
            audit_reason,
        });
        guard
            .failing_routes
            .iter()
            .find(|(m, needle, _)| m.eq_ignore_ascii_case(method) && path.contains(needle.as_str()))
            .map(|(_, _, st)| *st)
    }
}

#[allow(dead_code)]
fn apply_mock_role_patch(
    role: &serenity::model::guild::Role,
    body: &serde_json::Value,
) -> serenity::model::guild::Role {
    let mut val = serde_json::to_value(role).unwrap();
    if let Some(name) = body.get("name") {
        val["name"] = name.clone();
    }
    if let Some(color) = body.get("color") {
        val["color"] = color.clone();
    }
    if let Some(hoist) = body.get("hoist") {
        val["hoist"] = hoist.clone();
    }
    if let Some(mentionable) = body.get("mentionable") {
        val["mentionable"] = mentionable.clone();
    }
    if let Some(perms) = body.get("permissions") {
        val["permissions"] = perms.clone();
    }
    serde_json::from_value(val).expect("patched mock Role must deserialize")
}

#[allow(dead_code)]
fn apply_mock_channel_patch(
    ch: &serenity::model::channel::GuildChannel,
    body: &serde_json::Value,
    shared: &MockDiscordShared,
) -> serenity::model::channel::GuildChannel {
    use serde_json::{Value, json};
    let mut val = serde_json::to_value(ch).unwrap();
    for key in [
        "name",
        "type",
        "parent_id",
        "topic",
        "nsfw",
        "rate_limit_per_user",
        "default_auto_archive_duration",
        "default_thread_rate_limit_per_user",
        "bitrate",
        "user_limit",
        "rtc_region",
        "video_quality_mode",
        "permission_overwrites",
        "flags",
        "default_sort_order",
        "default_forum_layout",
        "default_reaction_emoji",
    ] {
        if let Some(field) = body.get(key) {
            val[key] = field.clone();
        }
    }
    if let Some(tags) = body.get("available_tags").and_then(Value::as_array) {
        let enriched: Vec<Value> = tags
            .iter()
            .map(|t| {
                let mut obj = t.clone();
                if obj.get("id").is_none_or(Value::is_null) {
                    obj["id"] = json!(shared.alloc_id().to_string());
                }
                obj
            })
            .collect();
        val["available_tags"] = Value::Array(enriched);
    }
    serde_json::from_value(val).expect("patched mock GuildChannel must deserialize")
}

/// Configurable local Axum mock Discord REST responder + populated Serenity [`Cache`]
/// wired through `HttpBuilder::proxy(...)` with `.no_proxy()`.
#[allow(dead_code)]
pub struct MockDiscordServer {
    bot_uid: u64,
    shared: std::sync::Arc<MockDiscordShared>,
    handle: wlm_discord_bot::state::DiscordHandle,
    _server: AbortOnDrop,
}

impl MockDiscordServer {
    #[allow(dead_code)]
    pub async fn spawn(bot_uid: u64, guilds: Vec<MockDiscordGuildSpec>) -> Self {
        use axum::extract::{Path as AxumPath, State as AxumState};
        use axum::http::HeaderMap;
        use axum::response::IntoResponse;
        use axum::routing::{get, patch, post, put};
        use axum::{Json, Router};
        use serde_json::{Value, json};
        use serenity::cache::Cache;
        use serenity::http::HttpBuilder;
        use serenity::model::channel::{GuildChannel, Message};
        use serenity::model::event::{GuildCreateEvent, UserUpdateEvent};
        use serenity::model::guild::{Guild, Role};
        use serenity::model::id::{ChannelId, GenericChannelId, GuildId, MessageId, UserId};
        use serenity::model::user::User;
        use std::sync::Arc;

        let cache = Arc::new(Cache::default());
        let mut current_user_ev: UserUpdateEvent = serde_json::from_value(json!({
            "id": bot_uid.to_string(),
            "username": "wlm-test-bot",
            "discriminator": "0",
            "bot": true
        }))
        .unwrap();
        cache.update(&mut current_user_ev);

        let mut guild_map = std::collections::HashMap::new();
        for spec in guilds {
            let mut guild = Guild::default();
            guild.id = GuildId::new(spec.guild_id);
            guild.name = spec.name.parse().unwrap();
            guild.owner_id = UserId::new(spec.owner_id);
            guild.rules_channel_id = spec.rules_channel_id.map(ChannelId::new);

            for r in &spec.roles {
                guild.roles.insert(r.clone());
            }
            let mut members_by_id = std::collections::HashMap::new();
            for m in &spec.members {
                guild.members.insert(m.clone());
                members_by_id.insert(m.user.id.get(), m.clone());
            }

            let mut guild_val = serde_json::to_value(&guild).unwrap();
            guild_val["channels"] = serde_json::to_value(&spec.channels).unwrap();
            guild_val["features"] = serde_json::to_value(&spec.features).unwrap();
            guild_val["member_count"] = json!(spec.members.len());
            guild_val["guild_scheduled_events"] = json!([]);
            let _verified: Guild = serde_json::from_value(guild_val.clone())
                .expect("mock Guild JSON must deserialize cleanly");
            let mut guild_ev: GuildCreateEvent = serde_json::from_value(guild_val).unwrap();
            cache.update(&mut guild_ev);
            assert!(
                cache.guild(GuildId::new(spec.guild_id)).is_some(),
                "mock guild {} must populate serenity cache",
                spec.guild_id
            );

            guild_map.insert(
                spec.guild_id,
                MockGuildData {
                    roles: spec.roles,
                    members: members_by_id,
                    channels: spec.channels,
                    next_channel_list: None,
                    bans: std::collections::HashMap::new(),
                },
            );
        }

        let shared = Arc::new(MockDiscordShared {
            inner: Mutex::new(MockDiscordInner {
                bot_uid,
                guilds: guild_map,
                requests: Vec::new(),
                failing_routes: Vec::new(),
            }),
            next_id: AtomicU64::new(990_000_000_000_000_001),
        });

        let router = Router::new()
            .route(
                "/api/v10/guilds/{guild_id}/roles",
                get(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath(gid): AxumPath<u64>,
                     headers: HeaderMap| async move {
                        let path = format!("/api/v10/guilds/{gid}/roles");
                        if let Some(st) =
                            shared.record_and_check_failure("GET", &path, &headers, &Value::Null)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        match guard.guilds.get(&gid) {
                            Some(g) => (StatusCode::OK, Json(json!(g.roles))).into_response(),
                            None => (
                                StatusCode::NOT_FOUND,
                                Json(json!({"code": 10004, "message": "Unknown Guild"})),
                            )
                                .into_response(),
                        }
                    },
                )
                .post(
                    move |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                          AxumPath(gid): AxumPath<u64>,
                          headers: HeaderMap,
                          Json(body): Json<Value>| async move {
                        let path = format!("/api/v10/guilds/{gid}/roles");
                        if let Some(st) =
                            shared.record_and_check_failure("POST", &path, &headers, &body)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let new_id = shared.alloc_id();
                        let mut base = Role::default();
                        base.id = serenity::model::id::RoleId::new(new_id);
                        base.guild_id = GuildId::new(gid);
                        base.position = 1;
                        base.name = "new role".parse().unwrap();
                        let created = apply_mock_role_patch(&base, &body);
                        let mut guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        let Some(g) = guard.guilds.get_mut(&gid) else {
                            return (
                                StatusCode::NOT_FOUND,
                                Json(json!({"code": 10004, "message": "Unknown Guild"})),
                            )
                                .into_response();
                        };
                        g.roles.push(created.clone());
                        (StatusCode::OK, Json(json!(created))).into_response()
                    },
                )
                .patch(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath(gid): AxumPath<u64>,
                     headers: HeaderMap,
                     Json(body): Json<Value>| async move {
                        let path = format!("/api/v10/guilds/{gid}/roles");
                        if let Some(st) =
                            shared.record_and_check_failure("PATCH", &path, &headers, &body)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let mut guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        let Some(g) = guard.guilds.get_mut(&gid) else {
                            return (
                                StatusCode::NOT_FOUND,
                                Json(json!({"code": 10004, "message": "Unknown Guild"})),
                            )
                                .into_response();
                        };
                        if let Some(items) = body.as_array() {
                            for item in items {
                                let rid = item
                                    .get("id")
                                    .and_then(|v| {
                                        v.as_u64()
                                            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                                    })
                                    .unwrap_or(0);
                                let pos = item
                                    .get("position")
                                    .and_then(Value::as_i64)
                                    .and_then(|p| i16::try_from(p).ok());
                                if let Some(new_pos) = pos
                                    && let Some(role) =
                                        g.roles.iter_mut().find(|r| r.id.get() == rid)
                                {
                                    role.position = new_pos;
                                }
                            }
                        }
                        (StatusCode::OK, Json(json!(g.roles))).into_response()
                    },
                ),
            )
            .route(
                "/api/v10/guilds/{guild_id}/roles/{role_id}",
                patch(
                    move |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                          AxumPath((gid, rid)): AxumPath<(u64, u64)>,
                          headers: HeaderMap,
                          Json(body): Json<Value>| async move {
                        let path = format!("/api/v10/guilds/{gid}/roles/{rid}");
                        if let Some(st) =
                            shared.record_and_check_failure("PATCH", &path, &headers, &body)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let mut guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        let Some(g) = guard.guilds.get_mut(&gid) else {
                            return (
                                StatusCode::NOT_FOUND,
                                Json(json!({"code": 10004, "message": "Unknown Guild"})),
                            )
                                .into_response();
                        };
                        let Some(role) = g.roles.iter_mut().find(|r| r.id.get() == rid) else {
                            return (
                                StatusCode::NOT_FOUND,
                                Json(json!({"code": 10011, "message": "Unknown Role"})),
                            )
                                .into_response();
                        };
                        let updated = apply_mock_role_patch(role, &body);
                        *role = updated.clone();
                        (StatusCode::OK, Json(json!(updated))).into_response()
                    },
                )
                .delete(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath((gid, rid)): AxumPath<(u64, u64)>,
                     headers: HeaderMap| async move {
                        let path = format!("/api/v10/guilds/{gid}/roles/{rid}");
                        if let Some(st) =
                            shared.record_and_check_failure("DELETE", &path, &headers, &Value::Null)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let mut guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(g) = guard.guilds.get_mut(&gid) {
                            g.roles.retain(|r| r.id.get() != rid);
                        }
                        StatusCode::NO_CONTENT.into_response()
                    },
                ),
            )
            .route(
                "/api/v10/guilds/{guild_id}/members/{user_id}",
                get(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath((gid, uid)): AxumPath<(u64, u64)>,
                     headers: HeaderMap| async move {
                        let path = format!("/api/v10/guilds/{gid}/members/{uid}");
                        if let Some(st) =
                            shared.record_and_check_failure("GET", &path, &headers, &Value::Null)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        match guard.guilds.get(&gid).and_then(|g| g.members.get(&uid)) {
                            Some(m) => (StatusCode::OK, Json(json!(m))).into_response(),
                            None => (
                                StatusCode::NOT_FOUND,
                                Json(json!({"code": 10007, "message": "Unknown Member"})),
                            )
                                .into_response(),
                        }
                    },
                )
                .patch(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath((gid, uid)): AxumPath<(u64, u64)>,
                     headers: HeaderMap,
                     Json(body): Json<Value>| async move {
                        let path = format!("/api/v10/guilds/{gid}/members/{uid}");
                        if let Some(st) =
                            shared.record_and_check_failure("PATCH", &path, &headers, &body)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let mut guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        let Some(member) = guard
                            .guilds
                            .get_mut(&gid)
                            .and_then(|g| g.members.get_mut(&uid))
                        else {
                            return (
                                StatusCode::NOT_FOUND,
                                Json(json!({"code": 10007, "message": "Unknown Member"})),
                            )
                                .into_response();
                        };
                        if let Some(until) = body.get("communication_disabled_until") {
                            member.communication_disabled_until =
                                serde_json::from_value(until.clone()).unwrap();
                        }
                        (StatusCode::OK, Json(json!(member))).into_response()
                    },
                )
                .delete(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath((gid, uid)): AxumPath<(u64, u64)>,
                     headers: HeaderMap| async move {
                        let path = format!("/api/v10/guilds/{gid}/members/{uid}");
                        if let Some(st) =
                            shared.record_and_check_failure("DELETE", &path, &headers, &Value::Null)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let mut guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        let left = guard
                            .guilds
                            .get_mut(&gid)
                            .and_then(|g| g.members.remove(&uid));
                        match left {
                            Some(_) => StatusCode::NO_CONTENT.into_response(),
                            None => (
                                StatusCode::NOT_FOUND,
                                Json(json!({"code": 10007, "message": "Unknown Member"})),
                            )
                                .into_response(),
                        }
                    },
                ),
            )
            .route(
                "/api/v10/guilds/{guild_id}/bans/{user_id}",
                get(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath((gid, uid)): AxumPath<(u64, u64)>,
                     headers: HeaderMap| async move {
                        let path = format!("/api/v10/guilds/{gid}/bans/{uid}");
                        if let Some(st) =
                            shared.record_and_check_failure("GET", &path, &headers, &Value::Null)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        match guard.guilds.get(&gid).and_then(|g| g.bans.get(&uid)) {
                            Some(reason) => {
                                let mut user = User::default();
                                user.id = UserId::new(uid);
                                user.name = format!("user-{uid}").parse().unwrap();
                                let ban = json!({"reason": reason, "user": user});
                                (StatusCode::OK, Json(ban)).into_response()
                            }
                            None => (
                                StatusCode::NOT_FOUND,
                                Json(json!({"code": 10026, "message": "Unknown Ban"})),
                            )
                                .into_response(),
                        }
                    },
                )
                .put(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath((gid, uid)): AxumPath<(u64, u64)>,
                     headers: HeaderMap| async move {
                        let path = format!("/api/v10/guilds/{gid}/bans/{uid}");
                        if let Some(st) =
                            shared.record_and_check_failure("PUT", &path, &headers, &Value::Null)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        // Discord gives it back the way it was written.
                        let reason = headers.get("x-audit-log-reason").and_then(|reason| {
                            let form = [b"reason=", reason.as_bytes()].concat();
                            let (_, reason) = url::form_urlencoded::parse(&form).next()?;
                            Some(reason.into_owned())
                        });
                        let mut guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(g) = guard.guilds.get_mut(&gid) {
                            g.members.remove(&uid);
                            g.bans.insert(uid, reason);
                        }
                        StatusCode::NO_CONTENT.into_response()
                    },
                )
                .delete(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath((gid, uid)): AxumPath<(u64, u64)>,
                     headers: HeaderMap| async move {
                        let path = format!("/api/v10/guilds/{gid}/bans/{uid}");
                        if let Some(st) =
                            shared.record_and_check_failure("DELETE", &path, &headers, &Value::Null)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let mut guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        let lifted = guard.guilds.get_mut(&gid).and_then(|g| g.bans.remove(&uid));
                        match lifted {
                            Some(_) => StatusCode::NO_CONTENT.into_response(),
                            None => (
                                StatusCode::NOT_FOUND,
                                Json(json!({"code": 10026, "message": "Unknown Ban"})),
                            )
                                .into_response(),
                        }
                    },
                ),
            )
            .route(
                "/api/v10/guilds/{guild_id}/members/{user_id}/roles/{role_id}",
                put(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath((gid, uid, rid)): AxumPath<(u64, u64, u64)>,
                     headers: HeaderMap| async move {
                        let path = format!("/api/v10/guilds/{gid}/members/{uid}/roles/{rid}");
                        if let Some(st) =
                            shared.record_and_check_failure("PUT", &path, &headers, &Value::Null)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let mut guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(m) = guard
                            .guilds
                            .get_mut(&gid)
                            .and_then(|g| g.members.get_mut(&uid))
                        {
                            let role_id = serenity::model::id::RoleId::new(rid);
                            if !m.roles.contains(&role_id) {
                                let mut roles_vec: Vec<String> =
                                    m.roles.iter().map(|r| r.get().to_string()).collect();
                                roles_vec.push(rid.to_string());
                                m.roles = serde_json::from_value(json!(roles_vec)).unwrap();
                            }
                            StatusCode::NO_CONTENT.into_response()
                        } else {
                            (
                                StatusCode::NOT_FOUND,
                                Json(json!({"code": 10007, "message": "Unknown Member"})),
                            )
                                .into_response()
                        }
                    },
                )
                .delete(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath((gid, uid, rid)): AxumPath<(u64, u64, u64)>,
                     headers: HeaderMap| async move {
                        let path = format!("/api/v10/guilds/{gid}/members/{uid}/roles/{rid}");
                        if let Some(st) =
                            shared.record_and_check_failure("DELETE", &path, &headers, &Value::Null)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let mut guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(m) = guard
                            .guilds
                            .get_mut(&gid)
                            .and_then(|g| g.members.get_mut(&uid))
                        {
                            let roles_vec: Vec<String> = m
                                .roles
                                .iter()
                                .filter(|r| r.get() != rid)
                                .map(|r| r.get().to_string())
                                .collect();
                            m.roles = serde_json::from_value(json!(roles_vec)).unwrap();
                            StatusCode::NO_CONTENT.into_response()
                        } else {
                            (
                                StatusCode::NOT_FOUND,
                                Json(json!({"code": 10007, "message": "Unknown Member"})),
                            )
                                .into_response()
                        }
                    },
                ),
            )
            .route(
                "/api/v10/guilds/{guild_id}/channels",
                get(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath(gid): AxumPath<u64>,
                     headers: HeaderMap| async move {
                        let path = format!("/api/v10/guilds/{gid}/channels");
                        if let Some(st) =
                            shared.record_and_check_failure("GET", &path, &headers, &Value::Null)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let mut guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        match guard.guilds.get_mut(&gid) {
                            Some(g) => {
                                let snapshot = g.next_channel_list.take();
                                Json(snapshot.as_ref().unwrap_or(&g.channels)).into_response()
                            }
                            None => (
                                StatusCode::NOT_FOUND,
                                Json(json!({"code": 10004, "message": "Unknown Guild"})),
                            )
                                .into_response(),
                        }
                    },
                )
                .post(
                    move |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                          AxumPath(gid): AxumPath<u64>,
                          headers: HeaderMap,
                          Json(body): Json<Value>| async move {
                        let path = format!("/api/v10/guilds/{gid}/channels");
                        if let Some(st) =
                            shared.record_and_check_failure("POST", &path, &headers, &body)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let new_id = shared.alloc_id();
                        let mut base = GuildChannel::default();
                        base.id = ChannelId::new(new_id);
                        base.base.guild_id = GuildId::new(gid);
                        base.base.name = "new-channel".parse().unwrap();
                        let created = apply_mock_channel_patch(&base, &body, &shared);
                        let mut guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        let Some(g) = guard.guilds.get_mut(&gid) else {
                            return (
                                StatusCode::NOT_FOUND,
                                Json(json!({"code": 10004, "message": "Unknown Guild"})),
                            )
                                .into_response();
                        };
                        g.channels.push(created.clone());
                        (StatusCode::CREATED, Json(json!(created))).into_response()
                    },
                )
                .patch(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath(gid): AxumPath<u64>,
                     headers: HeaderMap,
                     Json(body): Json<Value>| async move {
                        let path = format!("/api/v10/guilds/{gid}/channels");
                        if let Some(st) =
                            shared.record_and_check_failure("PATCH", &path, &headers, &body)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let mut guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(g) = guard.guilds.get_mut(&gid)
                            && let Some(items) = body.as_array()
                        {
                            for item in items {
                                let cid = item
                                    .get("id")
                                    .and_then(|v| {
                                        v.as_u64()
                                            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                                    })
                                    .unwrap_or(0);
                                let new_pos = item
                                    .get("position")
                                    .and_then(Value::as_u64)
                                    .and_then(|p| u16::try_from(p).ok());
                                let parent_update = item.get("parent_id").map(|v| {
                                    v.as_u64()
                                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                                        .map(ChannelId::new)
                                });
                                let lock_perms = item
                                    .get("lock_permissions")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                let parent_overwrites = if lock_perms {
                                    parent_update.flatten().and_then(|pid| {
                                        g.channels
                                            .iter()
                                            .find(|c| c.id == pid)
                                            .map(|p| p.permission_overwrites.clone())
                                    })
                                } else {
                                    None
                                };
                                if let Some(ch) = g.channels.iter_mut().find(|c| c.id.get() == cid)
                                {
                                    if let Some(pos) = new_pos {
                                        ch.position = pos;
                                    }
                                    if let Some(parent_opt) = parent_update {
                                        ch.parent_id = parent_opt;
                                    }
                                    if let Some(ows) = parent_overwrites {
                                        ch.permission_overwrites = ows;
                                    }
                                }
                            }
                        }
                        StatusCode::NO_CONTENT.into_response()
                    },
                ),
            )
            .route(
                "/api/v10/channels/{channel_id}",
                get(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath(cid): AxumPath<u64>,
                     headers: HeaderMap| async move {
                        let path = format!("/api/v10/channels/{cid}");
                        if let Some(st) =
                            shared.record_and_check_failure("GET", &path, &headers, &Value::Null)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        for g in guard.guilds.values() {
                            if let Some(ch) = g.channels.iter().find(|c| c.id.get() == cid) {
                                return (StatusCode::OK, Json(json!(ch))).into_response();
                            }
                        }
                        (
                            StatusCode::NOT_FOUND,
                            Json(json!({"code": 10003, "message": "Unknown Channel"})),
                        )
                            .into_response()
                    },
                )
                .patch(
                    move |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                          AxumPath(cid): AxumPath<u64>,
                          headers: HeaderMap,
                          Json(body): Json<Value>| async move {
                        let path = format!("/api/v10/channels/{cid}");
                        if let Some(st) =
                            shared.record_and_check_failure("PATCH", &path, &headers, &body)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let mut guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        for g in guard.guilds.values_mut() {
                            if let Some(ch) = g.channels.iter_mut().find(|c| c.id.get() == cid) {
                                let updated = apply_mock_channel_patch(ch, &body, &shared);
                                *ch = updated.clone();
                                return (StatusCode::OK, Json(json!(updated))).into_response();
                            }
                        }
                        (
                            StatusCode::NOT_FOUND,
                            Json(json!({"code": 10003, "message": "Unknown Channel"})),
                        )
                            .into_response()
                    },
                )
                .delete(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath(cid): AxumPath<u64>,
                     headers: HeaderMap| async move {
                        let path = format!("/api/v10/channels/{cid}");
                        if let Some(st) =
                            shared.record_and_check_failure("DELETE", &path, &headers, &Value::Null)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let mut guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                        for g in guard.guilds.values_mut() {
                            if let Some(idx) = g.channels.iter().position(|c| c.id.get() == cid) {
                                let removed = g.channels.remove(idx);
                                return (StatusCode::OK, Json(json!(removed))).into_response();
                            }
                        }
                        (
                            StatusCode::NOT_FOUND,
                            Json(json!({"code": 10003, "message": "Unknown Channel"})),
                        )
                            .into_response()
                    },
                ),
            )
            .route(
                "/api/v10/channels/{channel_id}/permissions/{target_id}",
                put(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath((cid, tid)): AxumPath<(u64, u64)>,
                     headers: HeaderMap,
                     Json(body): Json<Value>| async move {
                        let path = format!("/api/v10/channels/{cid}/permissions/{tid}");
                        if let Some(st) =
                            shared.record_and_check_failure("PUT", &path, &headers, &body)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        StatusCode::NO_CONTENT.into_response()
                    },
                ),
            )
            .route(
                "/api/v10/channels/{channel_id}/messages",
                post(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath(cid): AxumPath<u64>,
                     headers: HeaderMap,
                     Json(body): Json<Value>| async move {
                        let path = format!("/api/v10/channels/{cid}/messages");
                        if let Some(st) =
                            shared.record_and_check_failure("POST", &path, &headers, &body)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let bot_uid = {
                            let guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                            guard.bot_uid
                        };
                        let mut msg = Message::default();
                        msg.id = MessageId::new(shared.alloc_id());
                        msg.channel_id = GenericChannelId::new(cid);
                        msg.author.id = UserId::new(bot_uid);
                        msg.author.name = "wlm-test-bot".parse().unwrap();
                        (StatusCode::OK, Json(json!(msg))).into_response()
                    },
                ),
            )
            .route(
                "/api/v10/channels/{channel_id}/messages/{message_id}",
                patch(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     AxumPath((cid, mid)): AxumPath<(u64, u64)>,
                     headers: HeaderMap,
                     Json(body): Json<Value>| async move {
                        let path = format!("/api/v10/channels/{cid}/messages/{mid}");
                        if let Some(st) =
                            shared.record_and_check_failure("PATCH", &path, &headers, &body)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let bot_uid = {
                            let guard = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                            guard.bot_uid
                        };
                        let mut msg = Message::default();
                        msg.id = MessageId::new(mid);
                        msg.channel_id = GenericChannelId::new(cid);
                        msg.author.id = UserId::new(bot_uid);
                        msg.author.name = "wlm-test-bot".parse().unwrap();
                        (StatusCode::OK, Json(json!(msg))).into_response()
                    },
                ),
            )
            .route(
                "/api/v10/users/@me/channels",
                post(
                    |AxumState(shared): AxumState<Arc<MockDiscordShared>>,
                     headers: HeaderMap,
                     Json(body): Json<Value>| async move {
                        let path = "/api/v10/users/@me/channels";
                        if let Some(st) =
                            shared.record_and_check_failure("POST", path, &headers, &body)
                        {
                            return (st, Json(json!({"message": "injected error"})))
                                .into_response();
                        }
                        let recipient_id = body
                            .get("recipient_id")
                            .and_then(|v| {
                                v.as_u64()
                                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                            })
                            .unwrap_or(1);
                        let mut recipient = User::default();
                        recipient.id = UserId::new(recipient_id);
                        recipient.name = format!("user-{recipient_id}").parse().unwrap();
                        let dm_id = shared.alloc_id();
                        (
                            StatusCode::OK,
                            Json(json!({
                                "id": dm_id.to_string(),
                                "type": 1,
                                "recipients": [recipient]
                            })),
                        )
                            .into_response()
                    },
                ),
            )
            .with_state(shared.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = AbortOnDrop(tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        }));

        let token: serenity::prelude::Token = "Bot.test-token.placeholder".parse().unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let http = Arc::new(
            HttpBuilder::new(token)
                .client(client)
                .proxy(format!("http://{addr}"))
                .ratelimiter_disabled(true)
                .build(),
        );
        let handle = wlm_discord_bot::state::DiscordHandle { http, cache };

        Self {
            bot_uid,
            shared,
            handle,
            _server: server,
        }
    }

    #[allow(dead_code)]
    pub fn handle(&self) -> wlm_discord_bot::state::DiscordHandle {
        self.handle.clone()
    }

    #[allow(dead_code)]
    pub async fn attach_to(&self, state: &AppState) {
        state
            .mark_bot_ready(
                "wlm-test-bot".to_string(),
                self.bot_uid,
                self.handle.clone(),
            )
            .await;
    }

    #[allow(dead_code)]
    pub fn recorded_requests(&self) -> Vec<RecordedDiscordRequest> {
        self.shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .requests
            .clone()
    }

    /// Bans someone as if it was done in Discord. The bot isn't told.
    #[allow(dead_code)]
    pub fn ban(&self, guild_id: u64, user_id: u64, reason: &str) {
        let mut guard = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        let guild = guard.guilds.get_mut(&guild_id).unwrap();
        guild.members.remove(&user_id);
        guild.bans.insert(user_id, Some(reason.to_string()));
    }

    /// Lifts a ban as if it was done in Discord. The bot isn't told.
    #[allow(dead_code)]
    pub fn lift_ban(&self, guild_id: u64, user_id: u64) {
        let mut guard = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        let guild = guard.guilds.get_mut(&guild_id).unwrap();
        guild.bans.remove(&user_id).unwrap();
    }

    #[allow(dead_code)]
    pub fn is_member(&self, guild_id: u64, user_id: u64) -> bool {
        let guard = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.guilds[&guild_id].members.contains_key(&user_id)
    }

    #[allow(dead_code)]
    pub fn is_banned(&self, guild_id: u64, user_id: u64) -> bool {
        let guard = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.guilds[&guild_id].bans.contains_key(&user_id)
    }

    /// Times someone out as if it was done in Discord, or ends that. The bot isn't told.
    #[allow(dead_code)]
    pub fn set_timeout(
        &self,
        guild_id: u64,
        user_id: u64,
        until: Option<serenity::model::Timestamp>,
    ) {
        let mut guard = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        let guild = guard.guilds.get_mut(&guild_id).unwrap();
        let member = guild.members.get_mut(&user_id).unwrap();
        member.communication_disabled_until = until;
    }

    #[allow(dead_code)]
    pub fn timed_out_until(
        &self,
        guild_id: u64,
        user_id: u64,
    ) -> Option<serenity::model::Timestamp> {
        let guard = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.guilds[&guild_id].members[&user_id].communication_disabled_until
    }

    /// Lets someone leave the server. The bot isn't told.
    #[allow(dead_code)]
    pub fn leave(&self, guild_id: u64, user_id: u64) {
        let mut guard = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        let guild = guard.guilds.get_mut(&guild_id).unwrap();
        guild.members.remove(&user_id);
    }

    /// Simulate a guild listing that predates the current per-channel response.
    #[allow(dead_code)]
    pub fn set_next_channel_list(
        &self,
        guild_id: u64,
        channels: Vec<serenity::model::channel::GuildChannel>,
    ) {
        let mut guard = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.guilds.get_mut(&guild_id).unwrap().next_channel_list = Some(channels);
    }

    #[allow(dead_code)]
    pub fn clear_requests(&self) {
        self.shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .requests
            .clear();
    }

    #[allow(dead_code)]
    pub fn add_failing_route(&self, method: &str, path_contains: &str, status: StatusCode) {
        self.shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .failing_routes
            .push((method.to_string(), path_contains.to_string(), status));
    }

    #[allow(dead_code)]
    pub fn clear_failing_routes(&self) {
        self.shared
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .failing_routes
            .clear();
    }
}

/// Request a fresh single-use step-up confirmation token via `POST /api/admin/step-up/request`
/// (or `/api/guilds/{guild_id}/admin/step-up/request`) for integration test callers.
#[allow(dead_code)]
pub async fn request_test_step_up_token(
    router: &axum::Router,
    guild_id: Option<u64>,
    cookie: &str,
    action_type: &str,
    target_id: &str,
) -> String {
    use axum::body::Body;
    use axum::http::{Method, Request};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    let uri = match guild_id {
        Some(gid) => format!("/api/guilds/{gid}/admin/step-up/request"),
        None => "/api/admin/step-up/request".to_string(),
    };
    let req = Request::builder()
        .method(Method::POST)
        .uri(&uri)
        .header(header::COOKIE, cookie)
        .header("x-requested-with", "fetch")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::json!({
                "action_type": action_type,
                "target_id": target_id,
            })
            .to_string(),
        ))
        .unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
    assert_eq!(
        status,
        StatusCode::OK,
        "request_test_step_up_token({uri}, {action_type}, {target_id}) failed: {body}"
    );
    body["confirmation_token"]
        .as_str()
        .expect("confirmation_token in step-up response")
        .to_string()
}

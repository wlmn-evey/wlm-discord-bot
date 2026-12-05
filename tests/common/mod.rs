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

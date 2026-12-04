use std::collections::BTreeMap;
use std::ffi::c_int;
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

use wlm_discord_bot::api::auth::SESSION_COOKIE_NAME;
use wlm_discord_bot::db;
use wlm_discord_bot::db::sessions::NewSession;
use wlm_discord_bot::state::AppState;

static TEST_DB_COUNTER: AtomicU64 = AtomicU64::new(0);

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

        for db_name in db_names {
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
pub async fn raw_test_pool() -> PgPool {
    let admin_url = std::env::var("TEST_DATABASE_URL")
        .or_else(|_| std::env::var("DATABASE_URL"))
        .unwrap_or_else(|_| "postgres://wlm:wlm@127.0.0.1:5432/postgres".to_string());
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
    let pool = raw_test_pool().await;
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("run PostgreSQL migrations on test database");
    pool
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
    let public_id = format!("pub-slot-{user_id}-{}", session_id.len());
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

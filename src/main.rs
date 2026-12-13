use std::fs;
use std::net::SocketAddr;

use anyhow::Context;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use wlm_discord_bot::api;
use wlm_discord_bot::bot;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::state::AppState;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();

    let config = AppConfig::from_env();
    let _log_guard = init_tracing(&config.log_dir)?;

    let missing_config = config.validate();
    if !missing_config.is_empty() {
        warn!(
            missing = ?missing_config,
            "Configuration is incomplete; Discord bot startup will be skipped while dashboard stays online."
        );
    }

    if config.session_secret.is_none() {
        warn!("SESSION_SECRET is not set; using an ephemeral random cookie signing key.");
    }

    let pool = db::init_pool(&config.database_url).await?;
    if let Err(err) = db::guilds::bootstrap_primary_guild_from_env(&pool, &config).await {
        warn!(error = %err, "Failed to bootstrap primary guild from environment");
    }
    let _ = db::sessions::prune_stale_sessions(&pool).await;
    info!(
        database_url = %db::redact_database_url(&config.database_url),
        "PostgreSQL database initialized and migrated"
    );

    let shutdown = CancellationToken::new();
    let state = AppState::new(
        pool,
        config.clone(),
        missing_config.clone(),
        shutdown.clone(),
    );

    spawn_signal_handler(shutdown.clone());
    // Database retention must also run when the Discord gateway is unavailable.
    bot::privacy::spawn_privacy_retention_task(state.clone());
    let backup_state = state.clone();
    state.spawn_tracked(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(3600));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = backup_state.shutdown.cancelled() => break,
                _ = interval.tick() => {
                    if let Ok(_guard) = backup_state.backup_lock.try_lock()
                        && let Err(err) = db::prune_abandoned_backups(&backup_state.config.log_dir).await
                    {
                        warn!(error = %err, "Could not clear old backup staging files");
                    }
                }
            }
        }
    });

    // Launch Discord bot concurrently; if config is incomplete or login fails, Axum stays online.
    let bot_handle = if missing_config.is_empty() {
        let bot_state = state.clone();
        Some(tokio::spawn(async move {
            bot::run_bot(bot_state).await;
        }))
    } else {
        None
    };

    let router = api::build_router(state.clone());
    let listener = TcpListener::bind(config.api_bind_addr)
        .await
        .with_context(|| format!("failed to bind API server on {}", config.api_bind_addr))?;

    info!(addr = %config.api_bind_addr, "Dashboard API listening");

    let server_shutdown = shutdown.clone();
    let server_res = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        server_shutdown.cancelled().await;
        info!("Shutting down Dashboard API server...");
    })
    .await;

    state.shutdown.cancel();

    if let Some(handle) = bot_handle {
        match tokio::time::timeout(std::time::Duration::from_secs(5), handle).await {
            Ok(_) => {}
            Err(_) => warn!("Timed out waiting for Discord bot gateway loop to exit"),
        }
    }

    bot::shutdown_runtime_gracefully(&state, std::time::Duration::from_secs(20)).await;

    server_res.context("API server exited with error")?;

    info!("Shutdown complete.");
    Ok(())
}

fn init_tracing(log_dir: &str) -> anyhow::Result<tracing_appender::non_blocking::WorkerGuard> {
    fs::create_dir_all(log_dir)
        .with_context(|| format!("failed to create log directory {log_dir}"))?;

    let file_appender = tracing_appender::rolling::RollingFileAppender::builder()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("bot.log")
        .max_log_files(14)
        .build(log_dir)
        .with_context(|| format!("failed to create rolling log appender in {log_dir}"))?;
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);

    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,wlm_discord_bot=debug"));

    tracing_subscriber::registry()
        .with(env_filter)
        .with(tracing_subscriber::fmt::layer().with_target(true))
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(non_blocking),
        )
        .init();

    Ok(guard)
}

fn spawn_signal_handler(shutdown: CancellationToken) {
    tokio::spawn(async move {
        let ctrl_c = async {
            if let Err(err) = tokio::signal::ctrl_c().await {
                error!(error = %err, "Failed to install Ctrl+C handler");
                std::future::pending::<()>().await;
            }
        };

        #[cfg(unix)]
        let terminate = async {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut sig) => {
                    sig.recv().await;
                }
                Err(err) => {
                    error!(error = %err, "Failed to install SIGTERM handler");
                    std::future::pending::<()>().await;
                }
            }
        };

        #[cfg(not(unix))]
        let terminate = std::future::pending::<()>();

        tokio::select! {
            _ = ctrl_c => info!("Received Ctrl+C, initiating graceful shutdown..."),
            _ = terminate => info!("Received SIGTERM, initiating graceful shutdown..."),
        }

        shutdown.cancel();
    });
}

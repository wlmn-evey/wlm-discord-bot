use std::sync::Arc;

use axum_extra::extract::cookie::Key;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serenity::cache::Cache;
use serenity::http::Http;
use sqlx::SqlitePool;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use crate::config::AppConfig;

#[derive(Debug, Clone, Serialize)]
pub struct BotRuntimeStatus {
    pub logged_in: bool,
    pub bot_tag: Option<String>,
    pub bot_id: Option<String>,
    pub started_at: DateTime<Utc>,
    pub last_error: Option<String>,
}

impl Default for BotRuntimeStatus {
    fn default() -> Self {
        Self {
            logged_in: false,
            bot_tag: None,
            bot_id: None,
            started_at: Utc::now(),
            last_error: None,
        }
    }
}

#[derive(Clone)]
pub struct DiscordHandle {
    pub http: Arc<Http>,
    pub cache: Arc<Cache>,
}

#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    pub config: AppConfig,
    pub missing_config: Vec<String>,
    pub runtime: Arc<RwLock<BotRuntimeStatus>>,
    pub discord: Arc<RwLock<Option<DiscordHandle>>>,
    pub http_client: reqwest::Client,
    pub cookie_key: Key,
    pub shutdown: CancellationToken,
}

impl AppState {
    pub fn new(
        pool: SqlitePool,
        config: AppConfig,
        missing_config: Vec<String>,
        shutdown: CancellationToken,
    ) -> Self {
        let cookie_key = derive_cookie_key(config.session_secret.as_deref());
        Self {
            pool,
            config,
            missing_config,
            runtime: Arc::new(RwLock::new(BotRuntimeStatus::default())),
            discord: Arc::new(RwLock::new(None)),
            http_client: reqwest::Client::new(),
            cookie_key,
            shutdown,
        }
    }

    pub async fn mark_bot_ready(&self, bot_tag: String, bot_id: u64, handle: DiscordHandle) {
        {
            let mut discord = self.discord.write().await;
            *discord = Some(handle);
        }
        let mut status = self.runtime.write().await;
        status.logged_in = true;
        status.bot_tag = Some(bot_tag);
        status.bot_id = Some(bot_id.to_string());
        status.last_error = None;
    }

    pub async fn mark_bot_error(&self, err: impl Into<String>) {
        let mut status = self.runtime.write().await;
        status.logged_in = false;
        status.last_error = Some(err.into());
    }
}

fn derive_cookie_key(secret: Option<&str>) -> Key {
    match secret {
        Some(s) if s.len() >= 64 => Key::from(s.as_bytes()),
        Some(s) if !s.is_empty() => {
            // Expand shorter secrets deterministically via simple repeated fill so Key::from (>=64 bytes) never panics.
            let mut bytes = Vec::with_capacity(64);
            while bytes.len() < 64 {
                bytes.extend_from_slice(s.as_bytes());
            }
            bytes.truncate(64);
            Key::from(&bytes)
        }
        _ => Key::generate(),
    }
}

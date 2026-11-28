pub mod auth;
pub mod routes;

use std::path::PathBuf;

use axum::extract::{FromRef, State};
use axum::http::{HeaderValue, Method, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use axum_extra::extract::cookie::Key;
use serde::Serialize;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

use crate::state::AppState;

impl FromRef<AppState> for Key {
    fn from_ref(state: &AppState) -> Self {
        state.cookie_key.clone()
    }
}

#[derive(Debug, Serialize)]
pub struct StatusResponse {
    pub logged_in: bool,
    pub bot_tag: Option<String>,
    pub bot_id: Option<String>,
    pub started_at: String,
    pub last_error: Option<String>,
    pub missing_config: Vec<String>,
    pub oauth_configured: bool,
    pub auth_required: bool,
}

pub fn build_router(state: AppState) -> Router {
    let mut allowed_origins: Vec<HeaderValue> = state
        .config
        .dashboard_origin
        .split(',')
        .filter_map(|origin| HeaderValue::from_str(origin.trim()).ok())
        .collect();

    if allowed_origins.is_empty() {
        allowed_origins.push(HeaderValue::from_static("http://localhost:5173"));
    }

    let cors = CorsLayer::new()
        .allow_origin(allowed_origins)
        .allow_credentials(true)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([header::CONTENT_TYPE, header::ACCEPT, header::AUTHORIZATION]);

    let api_router = Router::new()
        // Public status & OAuth2 endpoints
        .route("/status", get(get_status))
        .route("/auth/login", get(auth::login))
        .route("/auth/callback", get(auth::callback))
        .route("/auth/me", get(auth::me))
        .route("/auth/logout", post(auth::logout))
        // Staff-authenticated dashboard endpoints
        .route("/overview", get(routes::get_overview))
        .route("/welcome-wagon/new-members", get(routes::get_new_members))
        .route(
            "/welcome-wagon/graduate/{user_id}",
            post(routes::graduate_member),
        )
        .route("/sam/reports", get(routes::get_sam_reports))
        .route("/sam/refresh", post(routes::refresh_sam_reports))
        .route(
            "/config",
            get(routes::get_config).put(routes::update_config),
        );

    let mut router = Router::new()
        .nest("/api", api_router)
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state.clone());

    if let Some(dir) = &state.config.static_frontend_dir {
        let dir_path = PathBuf::from(dir);
        let index_path = dir_path.join("index.html");
        if dir_path.is_dir() && index_path.is_file() {
            let spa_service = ServeDir::new(dir_path).fallback(ServeFile::new(index_path));
            router = router.fallback_service(spa_service);
        }
    }

    router
}

async fn get_status(State(state): State<AppState>) -> Json<StatusResponse> {
    let runtime = state.runtime.read().await;
    let auth_required =
        !(state.config.dashboard_allow_unauthenticated_local && state.config.is_loopback_bind());

    Json(StatusResponse {
        logged_in: runtime.logged_in,
        bot_tag: runtime.bot_tag.clone(),
        bot_id: runtime.bot_id.clone(),
        started_at: runtime.started_at.to_rfc3339(),
        last_error: runtime.last_error.clone(),
        missing_config: state.missing_config.clone(),
        oauth_configured: state.config.oauth_configured(),
        auth_required,
    })
}

//! The router.

use axum::routing::{get, post};
use axum::Router;

use crate::commands::call;
use crate::oidc::{login, logout};
use crate::state::AppState;
use crate::transport::ws;
use crate::{health, session_api, static_files};

pub fn build_router(state: AppState) -> Router {
    let router = Router::new()
        .route("/healthz", get(health::healthz))
        .route("/readyz", get(health::readyz))
        .route("/api/session", get(session_api::get_session))
        .route("/api/call/{command}", post(call::call))
        .route("/ws", get(ws::ws_handler))
        .route("/auth/login", get(login::login))
        .route("/auth/callback", get(login::callback))
        .route("/auth/logout", post(logout::logout))
        .route("/auth/backchannel-logout", post(logout::backchannel_logout))
        .fallback(static_files::fallback);
    static_files::with_security_headers(router).with_state(state)
}

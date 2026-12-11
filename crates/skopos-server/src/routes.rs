//! The router.

use axum::routing::get;
use axum::Router;

use crate::state::AppState;
use crate::transport::ws;
use crate::{health, session_api, static_files};

pub fn build_router(state: AppState) -> Router {
    let router = Router::new()
        .route("/healthz", get(health::healthz))
        .route("/readyz", get(health::readyz))
        .route("/api/session", get(session_api::get_session))
        .route("/ws", get(ws::ws_handler))
        .fallback(static_files::fallback);
    static_files::with_security_headers(router).with_state(state)
}

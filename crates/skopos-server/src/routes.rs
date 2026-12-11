//! The router.

use axum::routing::get;
use axum::Router;

use crate::state::AppState;
use crate::{health, static_files};

pub fn build_router(state: AppState) -> Router {
    let router = Router::new()
        .route("/healthz", get(health::healthz))
        .route("/readyz", get(health::readyz))
        .fallback(static_files::fallback);
    static_files::with_security_headers(router).with_state(state)
}

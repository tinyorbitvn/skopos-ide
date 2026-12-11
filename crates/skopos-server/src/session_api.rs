//! `SessionInfo` and `GET /api/session` (contracts 2.3).

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use crate::clock::rfc3339;
use crate::guards;
use crate::sessions::SessionRecord;
use crate::state::AppState;
use crate::wire;

/// The page warns this long before the idle limit.
pub const IDLE_WARNING_SECONDS: u32 = 120;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionUser {
    pub name: String,
    pub groups: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub user: SessionUser,
    pub admin: bool,
    pub capabilities: Vec<String>,
    pub idle_ends_at: String,
    pub ends_at: String,
    pub server_time: String,
    pub idle_warning_seconds: u32,
    pub version: String,
    pub beta: bool,
}

/// The session as the page sees it. Capabilities come in the order `nodeShell`,
/// `secretValues`, `serviceAccountKubeconfig`, `admin`.
pub fn session_info(state: &AppState, record: &SessionRecord) -> SessionInfo {
    let features = &state.config.features;
    let mut capabilities = Vec::new();
    if features.node_shell {
        capabilities.push("nodeShell".to_string());
    }
    if features.secret_values {
        capabilities.push("secretValues".to_string());
    }
    if features.service_account_kubeconfig {
        capabilities.push("serviceAccountKubeconfig".to_string());
    }
    if record.admin {
        capabilities.push("admin".to_string());
    }
    SessionInfo {
        user: SessionUser {
            name: record.user_name.clone(),
            groups: record.groups.clone(),
        },
        admin: record.admin,
        capabilities,
        idle_ends_at: rfc3339(state.sessions.idle_ends_at(record)),
        ends_at: rfc3339(record.ends_at),
        server_time: rfc3339(state.clock.now()),
        idle_warning_seconds: IDLE_WARNING_SECONDS,
        version: state.version.clone(),
        beta: true,
    }
}

/// `{"ok": SessionInfo}`.
pub fn session_answer(state: &AppState, record: &SessionRecord) -> Response {
    match serde_json::to_value(session_info(state, record)) {
        Ok(value) => wire::ok(value),
        Err(_) => wire::internal("Cannot encode the session"),
    }
}

/// `GET /api/session`: CSRF header required, tab header optional, not activity.
pub async fn get_session(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(refusal) = guards::check_request_guards(&headers, &state.public_origin) {
        return refusal.into_response();
    }
    if let Err(refusal) = guards::tab_header(&headers) {
        return refusal.into_response();
    }
    match guards::require_session(&state, &headers).await {
        Ok(record) => session_answer(&state, &record),
        Err(refusal) => refusal.into_response(),
    }
}

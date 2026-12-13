//! `POST /api/call/{command}` (contracts 2.2).

use axum::extract::{Request, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value};

use super::{CallContext, CommandFailure};
use crate::guards::{self, Refusal, SESSION_STORE_MESSAGE};
use crate::state::AppState;
use crate::transport::tabs::window_label;
use crate::wire;

pub const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
pub const BODY_LIMIT_NAME: &str = "4 MiB request body";
pub const NOT_JSON_MESSAGE: &str = "Request body is not JSON";
pub const NOT_OBJECT_MESSAGE: &str = "Arguments must be a JSON object";

const CALL_PREFIX: &str = "/api/call/";

fn declared_length(request: &Request) -> Option<usize> {
    request
        .headers()
        .get(header::CONTENT_LENGTH)?
        .to_str()
        .ok()?
        .parse()
        .ok()
}

/// Guards, tab header, session, command, body, socket, activity, then the handler.
pub async fn call(State(state): State<AppState>, request: Request) -> Response {
    if let Err(refusal) = guards::check_request_guards(request.headers(), &state.public_origin) {
        return refusal.into_response();
    }
    let tab = match guards::tab_header(request.headers()) {
        Ok(Some(tab)) => tab,
        Ok(None) | Err(_) => return Refusal::InvalidTab.into_response(),
    };
    let record = match guards::require_session(&state, request.headers()).await {
        Ok(record) => record,
        Err(refusal) => return refusal.into_response(),
    };
    let name = request
        .uri()
        .path()
        .strip_prefix(CALL_PREFIX)
        .unwrap_or_default()
        .to_string();
    let Some(spec) = state.commands.get(&name).cloned() else {
        return wire::unknown_command(&name);
    };
    if declared_length(&request).is_some_and(|length| length > MAX_BODY_BYTES) {
        return wire::limit_reached(BODY_LIMIT_NAME);
    }
    let Ok(bytes) = axum::body::to_bytes(request.into_body(), MAX_BODY_BYTES).await else {
        return wire::limit_reached(BODY_LIMIT_NAME);
    };
    let args = if bytes.iter().all(u8::is_ascii_whitespace) {
        Value::Object(Map::new())
    } else {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(value @ Value::Object(_)) => value,
            Ok(_) => return wire::invalid_input(NOT_OBJECT_MESSAGE),
            Err(_) => return wire::invalid_input(NOT_JSON_MESSAGE),
        }
    };
    let label = window_label(&record.hash, &tab);
    if spec.stream && !state.tabs.is_connected(&label) {
        return wire::tab_not_connected();
    }
    if spec.activity {
        if let Err(error) = state.sessions.touch(&record).await {
            tracing::warn!("counting activity failed: {error}");
            return wire::unavailable(SESSION_STORE_MESSAGE);
        }
    }
    let context = CallContext {
        state,
        session: record,
        tab,
        window_label: label,
        streaming: spec.stream,
    };
    match (spec.handler)(context, args).await {
        Ok(value) => wire::ok(value),
        Err(CommandFailure::Error(error)) => wire::command_error(&error),
        Err(CommandFailure::Forbidden(message)) => wire::forbidden(&message),
        Err(CommandFailure::Limit(limit)) => wire::limit_reached(&limit),
        Err(CommandFailure::TabNotConnected) => wire::tab_not_connected(),
    }
}

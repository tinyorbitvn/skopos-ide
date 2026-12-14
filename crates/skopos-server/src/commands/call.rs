//! `POST /api/call/{command}` (contracts 2.2).

use axum::extract::{Request, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value};
use skopos_core::error::ErrorCode;

use super::{CallContext, CommandFailure, CommandResult};
use crate::audit::{AuditMark, AuditTarget, CallAudit};
use crate::client::ClientInfo;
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

/// An error code as the page receives it (`NotFound`).
fn code_name(code: ErrorCode) -> String {
    match serde_json::to_value(code) {
        Ok(Value::String(name)) => name,
        _ => "Internal".to_string(),
    }
}

/// The `result` of a call's own audit line: the call's `ok_result` (`ok` unless the handler
/// set another with `CallContext::audit_result`), the code of the error the handler returned,
/// or the name of the refusal. Never a message.
fn line_result(result: &CommandResult, audit: &CallAudit) -> String {
    match result {
        Ok(_) => audit.ok_result(),
        Err(CommandFailure::Error(error)) => code_name(error.code),
        Err(CommandFailure::Forbidden(_)) => "Forbidden".to_string(),
        Err(CommandFailure::Limit(_)) => "LimitReached".to_string(),
        Err(CommandFailure::TabNotConnected) => "TabNotConnected".to_string(),
    }
}

/// The `result` of a call dropped before its handler returned (the client went away).
const CALL_DROPPED: &str = "CallDropped";

/// The `command` line of an audited call. `finish` writes it with the handler's result; a
/// call dropped before that writes it with `CallDropped`, so a change the handler may have made
/// is never left without a line. A session stream's call writes one only when it fails: its
/// success is the stream's own `stream_start` line.
struct CommandLine {
    audit: CallAudit,
    target: Option<AuditTarget>,
    failures_only: bool,
}

impl CommandLine {
    fn finish(mut self, result: &CommandResult) {
        let wanted = !self.failures_only || result.is_err();
        if let Some(target) = self.target.take().filter(|_| wanted) {
            self.audit
                .command(target, &line_result(result, &self.audit));
        }
    }
}

impl Drop for CommandLine {
    fn drop(&mut self) {
        if let Some(target) = self.target.take() {
            self.audit.command(target, CALL_DROPPED);
        }
    }
}

/// Guards, tab header, session, command, body, socket, activity, the handler, then the
/// command's audit line.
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
    let client = ClientInfo::from_request(request.headers(), request.extensions());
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
    let audit = CallAudit::new(
        state.audit.clone(),
        &name,
        &record.user_name,
        record.hash.as_str(),
        client,
    );
    // The declared fields are read before the handler takes the arguments.
    let (target, session_stream, failures_only) = match spec.audit {
        Some(AuditMark::Command(fields)) => (Some(fields(&args)), None, false),
        Some(AuditMark::SessionStream(fields)) => {
            let target = fields(&args);
            (Some(target.clone()), Some(target), true)
        }
        None => (None, None, false),
    };
    let command_line = CommandLine {
        audit: audit.clone(),
        target,
        failures_only,
    };
    let context = CallContext {
        state,
        session: record,
        tab,
        window_label: label,
        streaming: spec.stream,
        audit,
        session_stream,
    };
    let result = (spec.handler)(context, args).await;
    command_line.finish(&result);
    match result {
        Ok(value) => wire::ok(value),
        Err(CommandFailure::Error(error)) => wire::command_error(&error),
        Err(CommandFailure::Forbidden(message)) => wire::forbidden(&message),
        Err(CommandFailure::Limit(limit)) => wire::limit_reached(&limit),
        Err(CommandFailure::TabNotConnected) => wire::tab_not_connected(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::DateTime;
    use serde_json::json;
    use skopos_core::error::IpcError;

    use super::*;
    use crate::audit::{Audit, MemorySink, RESULT_FAILED};
    use crate::clock::ManualClock;

    fn line(failures_only: bool) -> (Arc<MemorySink>, CommandLine) {
        let clock = Arc::new(ManualClock::new(
            DateTime::from_timestamp(1_796_983_200, 0).expect("time"),
        ));
        let sink = Arc::new(MemorySink::new());
        let audit = CallAudit::new(
            Audit::new(sink.clone(), clock, None),
            "cluster_connect",
            "alice",
            "abc123",
            ClientInfo::default(),
        );
        let line = CommandLine {
            audit,
            target: Some(AuditTarget::verb("connect").cluster("alpha")),
            failures_only,
        };
        (sink, line)
    }

    #[test]
    fn a_command_line_is_written_once_with_its_result_or_when_the_call_is_dropped() {
        let (sink, finished) = line(false);
        finished.finish(&Err(CommandFailure::Limit("2 clusters".to_string())));
        let (dropped_sink, dropped) = line(false);
        drop(dropped);
        assert_eq!(sink.events().len(), 1);
        assert_eq!(sink.events()[0]["result"], json!("LimitReached"));
        assert!(sink.lines().iter().all(|line| !line.contains("2 clusters")));
        assert_eq!(dropped_sink.events().len(), 1);
        assert_eq!(dropped_sink.events()[0]["result"], json!(CALL_DROPPED));
    }

    #[test]
    fn a_handler_can_name_the_result_of_a_call_that_returned_ok() {
        let (sink, connected) = line(false);
        connected.audit.set_ok_result(RESULT_FAILED);
        connected.finish(&Ok(json!({ "status": "failed" })));
        assert_eq!(sink.events()[0]["result"], json!("Failed"));
    }

    #[test]
    fn a_session_streams_call_writes_a_line_only_when_it_fails() {
        let (sink, started) = line(true);
        started.finish(&Ok(Value::Null));
        assert!(sink.events().is_empty());
        let (failed_sink, failed) = line(true);
        failed.finish(&Err(CommandFailure::Error(IpcError::new(
            ErrorCode::Forbidden,
            "pods/exec is forbidden",
        ))));
        assert_eq!(failed_sink.events()[0]["result"], json!("Forbidden"));
        assert!(failed_sink
            .lines()
            .iter()
            .all(|line| !line.contains("forbidden")));
    }
}

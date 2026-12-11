//! Answer bodies of the HTTP API (contracts sections 2.1 and 2.2) and channel arguments.

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use skopos_core::error::{ErrorCode, IpcError};

/// Header names as `axum` stores them (lower case).
pub const CSRF_HEADER: &str = "x-skopos-csrf";
pub const TAB_HEADER: &str = "x-skopos-tab";
pub const SESSION_COOKIE: &str = "__Host-skopos-session";
pub const LOGIN_COOKIE: &str = "__Host-skopos-login";

pub const SESSION_ENDED_MESSAGE: &str = "Session ended";
pub const CSRF_MESSAGE: &str = "Missing X-Skopos-Csrf header";
pub const TAB_NOT_CONNECTED_MESSAGE: &str = "Tab not connected";

/// The largest channel id: `__channel` is a positive integer below 2^31.
pub const MAX_CHANNEL_ID: u32 = 0x7fff_ffff;

/// `{"ok": result}`.
pub fn ok_body(result: Value) -> Value {
    json!({ "ok": result })
}

/// `{"error": error}`.
pub fn error_body(error: &IpcError) -> Value {
    json!({ "error": error })
}

/// 200 `{"ok": result}`.
pub fn ok(result: Value) -> Response {
    (StatusCode::OK, Json(ok_body(result))).into_response()
}

/// 200 `{"error": error}`: the command ran and failed.
pub fn command_error(error: &IpcError) -> Response {
    (StatusCode::OK, Json(error_body(error))).into_response()
}

/// A refusal: `status` with an `IpcError` body.
pub fn refusal(status: StatusCode, code: ErrorCode, message: &str) -> Response {
    (status, Json(error_body(&IpcError::new(code, message)))).into_response()
}

/// 401 `Session ended`.
pub fn session_ended() -> Response {
    refusal(
        StatusCode::UNAUTHORIZED,
        ErrorCode::Unauthorized,
        SESSION_ENDED_MESSAGE,
    )
}

/// 403 with `message`.
pub fn forbidden(message: &str) -> Response {
    refusal(StatusCode::FORBIDDEN, ErrorCode::Forbidden, message)
}

/// 404 with `message`.
pub fn not_found(message: &str) -> Response {
    refusal(StatusCode::NOT_FOUND, ErrorCode::NotFound, message)
}

/// 404 `Unknown command: <name>`; a name that cannot be a command is not echoed.
pub fn unknown_command(name: &str) -> Response {
    let command_shaped = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
    if command_shaped {
        not_found(&format!("Unknown command: {name}"))
    } else {
        not_found("Unknown command")
    }
}

/// 409 `Tab not connected`: a stream command came before the tab's WebSocket.
pub fn tab_not_connected() -> Response {
    refusal(
        StatusCode::CONFLICT,
        ErrorCode::Conflict,
        TAB_NOT_CONNECTED_MESSAGE,
    )
}

/// 429 `Limit reached: <limit>`.
pub fn limit_reached(limit: &str) -> Response {
    refusal(
        StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::Unsupported,
        &format!("Limit reached: {limit}"),
    )
}

/// 400 with `message`.
pub fn invalid_input(message: &str) -> Response {
    refusal(StatusCode::BAD_REQUEST, ErrorCode::InvalidInput, message)
}

/// 500 with `message`.
pub fn internal(message: &str) -> Response {
    refusal(
        StatusCode::INTERNAL_SERVER_ERROR,
        ErrorCode::Internal,
        message,
    )
}

/// 503 `Unreachable` with `Retry-After: 1`.
pub fn unavailable(message: &str) -> Response {
    let mut response = refusal(
        StatusCode::SERVICE_UNAVAILABLE,
        ErrorCode::Unreachable,
        message,
    );
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    response
}

/// The id of a channel argument `{"__channel": n}`, `n` a positive integer below 2^31.
pub fn channel_id(value: &Value) -> Option<u32> {
    let object = value.as_object()?;
    if object.len() != 1 {
        return None;
    }
    let id = u32::try_from(object.get("__channel")?.as_u64()?).ok()?;
    (1..=MAX_CHANNEL_ID).contains(&id).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_ids_are_positive_and_below_two_to_the_31() {
        assert_eq!(channel_id(&json!({ "__channel": 1 })), Some(1));
        assert_eq!(
            channel_id(&json!({ "__channel": 2_147_483_647u64 })),
            Some(MAX_CHANNEL_ID)
        );
        assert_eq!(channel_id(&json!({ "__channel": 2_147_483_648u64 })), None);
        assert_eq!(channel_id(&json!({ "__channel": 0 })), None);
        assert_eq!(channel_id(&json!({ "__channel": -3 })), None);
        assert_eq!(channel_id(&json!({ "__channel": "7" })), None);
        assert_eq!(channel_id(&json!({ "__channel": 7, "other": 1 })), None);
        assert_eq!(channel_id(&json!(7)), None);
    }

    async fn error_message(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let body: Value = serde_json::from_slice(&bytes).expect("json body");
        body["error"]["message"]
            .as_str()
            .expect("error.message")
            .to_owned()
    }

    #[tokio::test]
    async fn odd_command_names_are_not_echoed() {
        let response = unknown_command("<script>");
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let message = error_message(response).await;
        assert_eq!(message, "Unknown command");
        assert!(!message.contains("<script>"));
    }

    #[tokio::test]
    async fn command_shaped_names_are_echoed() {
        let response = unknown_command("list_pods");
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(error_message(response).await, "Unknown command: list_pods");
    }
}

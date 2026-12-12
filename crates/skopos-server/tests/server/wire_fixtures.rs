//! The server's answers against the contracts 2.6 fixtures.

use axum::response::Response;
use serde_json::{json, Value};
use skopos_core::error::{ErrorCode, IpcError};
use skopos_server::wire;

/// The whole fixtures file.
pub fn fixtures() -> Value {
    serde_json::from_str(include_str!("../fixtures/wire.json")).expect("wire.json is JSON")
}

/// The status and body of one fixture answer.
pub fn fixture_answer(name: &str) -> (u16, Value) {
    let all = fixtures();
    let entry = &all[name];
    let status = entry["status"].as_u64().expect("status");
    (
        u16::try_from(status).expect("status fits"),
        entry["body"].clone(),
    )
}

async fn answer(response: Response) -> (u16, Value) {
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    (status, serde_json::from_slice(&bytes).expect("JSON body"))
}

#[tokio::test]
async fn answers_match_the_wire_fixtures() {
    assert_eq!(
        answer(wire::ok(json!({ "items": [1, 2] }))).await,
        fixture_answer("callOk")
    );
    assert_eq!(
        answer(wire::ok(Value::Null)).await,
        fixture_answer("callOkNull")
    );
    let forbidden = IpcError::new(ErrorCode::Forbidden, "pods is forbidden");
    assert_eq!(
        answer(wire::command_error(&forbidden)).await,
        fixture_answer("callError")
    );
    assert_eq!(
        answer(wire::session_ended()).await,
        fixture_answer("sessionEnded")
    );
    assert_eq!(
        answer(wire::forbidden(wire::CSRF_MESSAGE)).await,
        fixture_answer("csrfRefused")
    );
    assert_eq!(
        answer(wire::unknown_command("nope")).await,
        fixture_answer("unknownCommand")
    );
    assert_eq!(
        answer(wire::tab_not_connected()).await,
        fixture_answer("tabNotConnected")
    );
    assert_eq!(
        answer(wire::limit_reached("200 subscriptions")).await,
        fixture_answer("limit")
    );
}

#[test]
fn channel_argument_matches_the_fixture() {
    assert_eq!(wire::channel_id(&fixtures()["channelArg"]), Some(7));
}

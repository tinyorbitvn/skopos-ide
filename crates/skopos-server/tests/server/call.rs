use std::time::Duration;

use chrono::TimeDelta;
use serde_json::{json, Value};
use skopos_core::error::{ErrorCode, IpcError};
use skopos_server::commands::{
    CallContext, CommandFailure, CommandResult, CommandSpec, CommandTable,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::Message;

use crate::support::{next_message, Answer, Setup, TestServer, PUBLIC_URL};
use crate::wire_fixtures::{fixture_answer, fixtures};

const TAB: &str = "tab-0001";

async fn items(_context: CallContext, _args: Value) -> CommandResult {
    Ok(json!({ "items": [1, 2] }))
}

async fn nothing(_context: CallContext, _args: Value) -> CommandResult {
    Ok(Value::Null)
}

async fn failing(_context: CallContext, _args: Value) -> CommandResult {
    Err(CommandFailure::Error(IpcError::new(
        ErrorCode::Forbidden,
        "pods is forbidden",
    )))
}

async fn refusing(_context: CallContext, _args: Value) -> CommandResult {
    Err(CommandFailure::Forbidden("Not allowed here".to_string()))
}

async fn limited(_context: CallContext, _args: Value) -> CommandResult {
    Err(CommandFailure::Limit("200 subscriptions".to_string()))
}

async fn echo(_context: CallContext, args: Value) -> CommandResult {
    Ok(args)
}

async fn stream(context: CallContext, args: Value) -> CommandResult {
    let Some(channel) = context.channel(&args, "onEvent") else {
        return Err(CommandFailure::Error(IpcError::new(
            ErrorCode::InvalidInput,
            "onEvent is not a channel",
        )));
    };
    if !channel.send(&json!({ "kind": "added", "row": "{}" })) {
        return Err(CommandFailure::Error(IpcError::new(
            ErrorCode::Internal,
            "the frame was not queued",
        )));
    }
    Ok(Value::Null)
}

fn setup() -> Setup {
    let mut table = CommandTable::wave_one();
    table.register("test_items", CommandSpec::new(items));
    table.register("test_null", CommandSpec::new(nothing));
    table.register("test_error", CommandSpec::new(failing));
    table.register("test_forbidden", CommandSpec::new(refusing));
    table.register("test_limit", CommandSpec::new(limited));
    table.register("test_echo", CommandSpec::new(echo));
    table.register("test_stream", CommandSpec::new(stream).streaming());
    let mut setup = Setup::new();
    setup.commands = table;
    setup
}

async fn signed_in(setup: Setup) -> (TestServer, String) {
    let server = TestServer::start(setup).await;
    let (cookie, _) = server
        .create_session("alice", &["platform-team", "team-a"])
        .await;
    (server, cookie)
}

#[tokio::test]
async fn call_answers_match_the_fixtures() {
    let (server, cookie) = signed_in(setup()).await;
    for (command, fixture) in [
        ("test_items", "callOk"),
        ("test_null", "callOkNull"),
        ("test_error", "callError"),
        ("test_limit", "limit"),
        ("nope", "unknownCommand"),
    ] {
        let answer = server.call(&cookie, TAB, command, "{}").await;
        assert_eq!(
            (answer.status, answer.json()),
            fixture_answer(fixture),
            "{command}"
        );
    }
    let answer = server.call(&cookie, TAB, "test_forbidden", "{}").await;
    assert_eq!(answer.status, 403);
    assert_eq!(
        answer.json(),
        json!({ "error": { "code": "Forbidden", "message": "Not allowed here", "details": null } })
    );
}

#[tokio::test]
async fn call_checks_guards_tab_and_session_first() {
    let (server, cookie) = signed_in(setup()).await;
    let post = |headers: &[(&str, &str)]| {
        let mut builder = server.client.post(server.url("/api/call/nope")).body("{}");
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        builder
    };
    let message = |answer: &Answer| {
        answer.json()["error"]["message"]
            .as_str()
            .unwrap_or("")
            .to_string()
    };
    let with_session = [("cookie", cookie.as_str()), ("x-skopos-tab", TAB)];

    let answer = Answer::read(post(&with_session).send().await.expect("request")).await;
    assert_eq!(
        (answer.status, answer.json()),
        fixture_answer("csrfRefused")
    );
    let answer = Answer::read(
        post(&[
            ("cookie", cookie.as_str()),
            ("x-skopos-tab", TAB),
            ("x-skopos-csrf", "1"),
            ("sec-fetch-site", "cross-site"),
        ])
        .send()
        .await
        .expect("request"),
    )
    .await;
    assert_eq!(
        (answer.status, message(&answer)),
        (403, "Cross-site request refused".to_string())
    );
    let answer = Answer::read(
        post(&[
            ("cookie", cookie.as_str()),
            ("x-skopos-tab", TAB),
            ("x-skopos-csrf", "1"),
            ("origin", "https://evil.test"),
        ])
        .send()
        .await
        .expect("request"),
    )
    .await;
    assert_eq!(
        (answer.status, message(&answer)),
        (403, "Origin not allowed".to_string())
    );
    let answer = Answer::read(
        post(&[("cookie", cookie.as_str()), ("x-skopos-csrf", "1")])
            .send()
            .await
            .expect("request"),
    )
    .await;
    assert_eq!(answer.status, 400);
    assert_eq!(answer.json()["error"]["code"], json!("InvalidInput"));
    let answer = Answer::read(
        post(&[
            ("cookie", cookie.as_str()),
            ("x-skopos-csrf", "1"),
            ("x-skopos-tab", "x"),
        ])
        .send()
        .await
        .expect("request"),
    )
    .await;
    assert_eq!(answer.status, 400);
    let answer = Answer::read(
        post(&[("x-skopos-csrf", "1"), ("x-skopos-tab", TAB)])
            .send()
            .await
            .expect("request"),
    )
    .await;
    assert_eq!(
        (answer.status, answer.json()),
        fixture_answer("sessionEnded"),
        "the session comes before the command"
    );
    let answer = Answer::read(
        post(&[
            ("cookie", cookie.as_str()),
            ("x-skopos-tab", TAB),
            ("x-skopos-csrf", "1"),
            ("sec-fetch-site", "same-origin"),
            ("origin", PUBLIC_URL),
        ])
        .send()
        .await
        .expect("request"),
    )
    .await;
    assert_eq!(
        (answer.status, answer.json()),
        fixture_answer("unknownCommand")
    );
}

#[tokio::test]
async fn request_bodies_are_checked() {
    let (server, cookie) = signed_in(setup()).await;
    let answer = server.call(&cookie, TAB, "test_echo", "").await;
    assert_eq!((answer.status, answer.json()), (200, json!({ "ok": {} })));
    let answer = server.call(&cookie, TAB, "test_echo", r#"{"a":1}"#).await;
    assert_eq!(
        (answer.status, answer.json()),
        (200, json!({ "ok": { "a": 1 } }))
    );
    let answer = server.call(&cookie, TAB, "test_echo", "not json").await;
    assert_eq!(answer.status, 400);
    assert_eq!(
        answer.json(),
        json!({ "error": { "code": "InvalidInput", "message": "Request body is not JSON", "details": null } })
    );
    let answer = server.call(&cookie, TAB, "test_echo", "[1]").await;
    assert_eq!(answer.status, 400);
    assert_eq!(
        answer.json()["error"]["message"],
        json!("Arguments must be a JSON object")
    );

    let mut stream = tokio::net::TcpStream::connect(server.server.local_addr())
        .await
        .expect("connect");
    let head = format!(
        "POST /api/call/test_echo HTTP/1.1\r\nHost: skopos.test\r\nContent-Type: application/json\r\nX-Skopos-Csrf: 1\r\nX-Skopos-Tab: {TAB}\r\nCookie: {cookie}\r\nContent-Length: {}\r\n\r\n",
        4 * 1024 * 1024 + 1
    );
    stream.write_all(head.as_bytes()).await.expect("write");
    let mut received = Vec::new();
    let mut buffer = [0u8; 4096];
    tokio::time::timeout(Duration::from_secs(5), async {
        while !String::from_utf8_lossy(&received).contains("4 MiB request body") {
            let read = stream.read(&mut buffer).await.expect("read");
            if read == 0 {
                break;
            }
            received.extend_from_slice(&buffer[..read]);
        }
    })
    .await
    .expect("an answer within 5 s");
    let text = String::from_utf8_lossy(&received);
    assert!(text.starts_with("HTTP/1.1 429"), "{text}");
    assert!(text.contains("Limit reached: 4 MiB request body"), "{text}");
}

#[tokio::test]
async fn stream_commands_need_the_tab_socket() {
    let (server, cookie) = signed_in(setup()).await;
    let args = r#"{"onEvent":{"__channel":7}}"#;
    let answer = server.call(&cookie, TAB, "test_stream", args).await;
    assert_eq!(
        (answer.status, answer.json()),
        fixture_answer("tabNotConnected")
    );
    let mut socket = server.connect(&cookie, TAB).await;
    let answer = server.call(&cookie, TAB, "test_stream", args).await;
    assert_eq!((answer.status, answer.json()), fixture_answer("callOkNull"));
    let expected = fixtures()["frameChannel"]
        .as_str()
        .expect("fixture")
        .to_string();
    assert_eq!(next_message(&mut socket).await, Message::text(expected));
}

#[tokio::test]
async fn only_session_touch_counts_as_activity() {
    let (server, cookie) = signed_in(Setup::new()).await;
    let mut last = None;
    for _ in 0..3 {
        server.clock.advance(TimeDelta::minutes(20));
        last = Some(server.call(&cookie, TAB, "session_touch", "{}").await);
    }
    let last = last.expect("three touches");
    assert_eq!((last.status, last.json()), fixture_answer("session"));
    let info = server.call(&cookie, TAB, "session_info", "{}").await;
    assert_eq!((info.status, info.json()), fixture_answer("session"));
    server.clock.advance(TimeDelta::minutes(25));
    let info = server.call(&cookie, TAB, "session_info", "{}").await;
    assert_eq!(
        info.json()["ok"]["idleEndsAt"],
        json!("2026-12-11T10:30:00Z")
    );
    server.clock.advance(TimeDelta::minutes(6));
    let ended = server.call(&cookie, TAB, "session_info", "{}").await;
    assert_eq!((ended.status, ended.json()), fixture_answer("sessionEnded"));
}

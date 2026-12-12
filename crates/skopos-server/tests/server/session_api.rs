use chrono::TimeDelta;
use serde_json::json;

use crate::support::{new_session, Answer, Setup, TestServer, PUBLIC_URL};
use crate::wire_fixtures::fixture_answer;

#[tokio::test]
async fn session_info_matches_the_fixture() {
    let server = TestServer::start(Setup::new()).await;
    let (cookie, record) = server
        .create_session("alice", &["platform-team", "team-a"])
        .await;
    let sessions = &server.server.state().sessions;
    for _ in 0..3 {
        server.clock.advance(TimeDelta::minutes(20));
        let current = sessions
            .get(&record.hash)
            .await
            .expect("get")
            .expect("record");
        sessions.touch(&current).await.expect("touch");
    }
    let answer = server.api_session(&cookie).await;
    assert_eq!((answer.status, answer.json()), fixture_answer("session"));
}

#[tokio::test]
async fn guards_refuse_in_contract_order() {
    let server = TestServer::start(Setup::new()).await;
    let (cookie, _) = server.create_session("alice", &[]).await;
    let ask = |headers: &[(&str, &str)]| {
        let mut builder = server
            .client
            .get(server.url("/api/session"))
            .header("cookie", cookie.clone());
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

    let answer = Answer::read(ask(&[]).send().await.expect("request")).await;
    assert_eq!(
        (answer.status, answer.json()),
        fixture_answer("csrfRefused")
    );
    let answer = Answer::read(
        ask(&[("x-skopos-csrf", "0")])
            .send()
            .await
            .expect("request"),
    )
    .await;
    assert_eq!(
        (answer.status, answer.json()),
        fixture_answer("csrfRefused")
    );
    let answer = Answer::read(
        ask(&[
            ("origin", "https://evil.test"),
            ("sec-fetch-site", "cross-site"),
        ])
        .send()
        .await
        .expect("request"),
    )
    .await;
    assert_eq!(
        (answer.status, answer.json()),
        fixture_answer("csrfRefused"),
        "CSRF is checked first"
    );
    let answer = Answer::read(
        ask(&[
            ("x-skopos-csrf", "1"),
            ("sec-fetch-site", "cross-site"),
            ("origin", "https://evil.test"),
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
        ask(&[
            ("x-skopos-csrf", "1"),
            ("sec-fetch-site", "same-origin"),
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
    assert_eq!(answer.json()["error"]["code"], json!("Forbidden"));
    let answer = Answer::read(
        ask(&[
            ("x-skopos-csrf", "1"),
            ("sec-fetch-site", "same-origin"),
            ("origin", PUBLIC_URL),
        ])
        .send()
        .await
        .expect("request"),
    )
    .await;
    assert_eq!(answer.status, 200);
    let answer = Answer::read(
        ask(&[("x-skopos-csrf", "1"), ("x-skopos-tab", "short")])
            .send()
            .await
            .expect("request"),
    )
    .await;
    assert_eq!(answer.status, 400);
    assert_eq!(answer.json()["error"]["code"], json!("InvalidInput"));
    let answer = Answer::read(
        ask(&[("x-skopos-csrf", "1"), ("x-skopos-tab", "tab-0001")])
            .send()
            .await
            .expect("request"),
    )
    .await;
    assert_eq!(answer.status, 200);
}

#[tokio::test]
async fn missing_or_unknown_sessions_are_401() {
    let server = TestServer::start(Setup::new()).await;
    for cookie in [
        "other=1".to_string(),
        format!("__Host-skopos-session={}", "A".repeat(43)),
        "__Host-skopos-session=short".to_string(),
    ] {
        let answer = server.api_session(&cookie).await;
        assert_eq!(
            (answer.status, answer.json()),
            fixture_answer("sessionEnded"),
            "{cookie}"
        );
    }
}

#[tokio::test]
async fn reading_the_session_is_not_activity() {
    let server = TestServer::start(Setup::new()).await;
    let (cookie, _) = server.create_session("alice", &[]).await;
    server.clock.advance(TimeDelta::minutes(25));
    assert_eq!(server.api_session(&cookie).await.status, 200);
    server.clock.advance(TimeDelta::minutes(6));
    let answer = server.api_session(&cookie).await;
    assert_eq!(
        (answer.status, answer.json()),
        fixture_answer("sessionEnded")
    );
}

#[tokio::test]
async fn administrators_get_the_admin_capability() {
    let server = TestServer::start(Setup::new()).await;
    let mut session = new_session("root", &["admins"]);
    session.admin = true;
    let (id, _) = server
        .server
        .state()
        .sessions
        .create(session)
        .await
        .expect("create");
    let answer = server
        .api_session(&format!("__Host-skopos-session={}", id.as_str()))
        .await;
    let info = &answer.json()["ok"];
    assert_eq!(info["admin"], json!(true));
    assert_eq!(
        info["capabilities"],
        json!(["nodeShell", "secretValues", "admin"])
    );
}

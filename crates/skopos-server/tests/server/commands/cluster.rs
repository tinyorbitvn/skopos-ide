//! Tests of the `cluster` commands (see `src/commands/cluster.rs`), and the fixture the other
//! F3b test modules share: `alice` signed in with `alpha` connected on the fake API server.

use chrono::TimeDelta;
use serde_json::{json, Value};
use skopos_fakekube::FakeKube;
use skopos_server::sessions::SessionRecord;

use crate::clusters::{entry_files, fake};
use crate::support::{Setup, Socket, TestServer};

/// The tab every test of the F3b modules uses.
pub(super) const TAB: &str = "tab-0001";

/// A server whose registry lists `alpha` (group `team-a`) on a fresh fake API server that
/// accepts only alpha's token; `alice` (in `team-a`) signed in, her tab's socket open and
/// `alpha` connected. `setup` is used as given apart from its clusters.
pub(super) async fn alpha_connected(
    mut setup: Setup,
) -> (TestServer, FakeKube, String, SessionRecord, Socket) {
    let kube = fake().await;
    kube.accept_token("alpha", "system:serviceaccount:skopos:alpha", "alpha-token");
    setup.clusters = vec![(
        "alpha".to_string(),
        entry_files("Alpha", &kube.url(), "alpha-token", "[{name: team-a}]"),
    )];
    let server = TestServer::start(setup).await;
    let (cookie, record) = server.create_session("alice", &["team-a"]).await;
    let socket = server.connect(&cookie, TAB).await;
    let connected = server
        .call(&cookie, TAB, "cluster_connect", r#"{"id":"alpha"}"#)
        .await;
    assert_eq!(
        connected.json()["ok"]["status"],
        json!("connected"),
        "{}",
        connected.body
    );
    (server, kube, cookie, record, socket)
}

/// The audit lines whose `event` is `event`, without their `time`.
pub(super) fn audit_lines(server: &TestServer, event: &str) -> Vec<Value> {
    server
        .audit
        .events()
        .into_iter()
        .filter(|line| line["event"] == json!(event))
        .map(|mut line| {
            if let Some(fields) = line.as_object_mut() {
                fields.remove("time");
            }
            line
        })
        .collect()
}

/// The audit line `event` of `alice`'s `command` in the session `record`, with `fields`
/// (`cluster`, `verb`, `kind`, `namespace`, `name`, `result`) added, and no `time`.
pub(super) fn alice_line(
    record: &SessionRecord,
    event: &str,
    command: &str,
    fields: Value,
) -> Value {
    let mut line = json!({
        "event": event,
        "user": "alice",
        "session": record.hash.as_str(),
        "client": "127.0.0.1",
        "command": command,
    });
    if let (Some(target), Some(fields)) = (line.as_object_mut(), fields.as_object()) {
        for (key, value) in fields {
            target.insert(key.clone(), value.clone());
        }
    }
    line
}

/// `idleEndsAt` of the caller's session; `session_info` itself is not activity.
pub(super) async fn idle_ends_at(server: &TestServer, cookie: &str) -> Value {
    server.call(cookie, TAB, "session_info", "{}").await.json()["ok"]["idleEndsAt"].clone()
}

/// The `ok` of `command` called with `body`; fails the test on an error answer.
pub(super) async fn call_ok(
    server: &TestServer,
    cookie: &str,
    command: &str,
    body: Value,
) -> Value {
    let answer = server.call(cookie, TAB, command, &body.to_string()).await;
    match answer.json().get("ok") {
        Some(ok) => ok.clone(),
        None => panic!("{command} failed: {}", answer.body),
    }
}

#[tokio::test]
async fn the_cluster_reads_answer_as_on_the_desktop() {
    let (server, kube, alice, record, _socket) = alpha_connected(Setup::new()).await;
    let by_id = json!({ "id": "alpha" });

    let state = call_ok(&server, &alice, "cluster_state", by_id.clone()).await;
    assert_eq!(state["status"], json!("connected"), "{state}");

    let log = call_ok(&server, &alice, "cluster_log", by_id.clone()).await;
    let entries = log.as_array().cloned().unwrap_or_default();
    assert!(
        entries.iter().any(|entry| {
            entry["level"] == json!("info") && entry["message"] == json!("checking version")
        }),
        "{log}"
    );

    let plane = call_ok(&server, &alice, "cluster_control_plane", by_id.clone()).await;
    let url = plane["apiServer"]["url"]
        .as_str()
        .map(|url| url.trim_end_matches('/').to_string());
    assert_eq!(
        url.as_deref(),
        Some(kube.url().trim_end_matches('/')),
        "{plane}"
    );

    // Only `cluster_connect` changed something.
    assert_eq!(
        audit_lines(&server, "command"),
        vec![alice_line(
            &record,
            "command",
            "cluster_connect",
            json!({ "cluster": "alpha", "verb": "connect", "result": "ok" }),
        )]
    );
    for request in kube.requests() {
        assert_eq!(
            request.token_label.as_deref(),
            Some("alpha"),
            "{}",
            request.path
        );
        assert_eq!(
            request.impersonate_user.as_deref(),
            Some("oidc:alice"),
            "{}",
            request.path
        );
        assert_eq!(
            request.impersonate_groups,
            ["oidc:team-a"],
            "{}",
            request.path
        );
    }

    assert_eq!(
        call_ok(&server, &alice, "cluster_disconnect", by_id.clone()).await,
        Value::Null
    );
    let state = call_ok(&server, &alice, "cluster_state", by_id).await;
    assert_eq!(state["status"], json!("disconnected"), "{state}");
}

/// Manual clock: the reads the page repeats on a timer leave `idleEndsAt` where it was.
#[tokio::test]
async fn polled_cluster_reads_leave_the_idle_time_alone() {
    let (server, _kube, alice, _record, _socket) = alpha_connected(Setup::new()).await;
    let by_id = json!({ "id": "alpha" });
    assert_eq!(
        idle_ends_at(&server, &alice).await,
        json!("2026-12-11T09:30:00Z")
    );
    server.clock.advance(TimeDelta::minutes(10));
    for command in ["cluster_log", "cluster_control_plane"] {
        call_ok(&server, &alice, command, by_id.clone()).await;
    }
    assert_eq!(
        idle_ends_at(&server, &alice).await,
        json!("2026-12-11T09:30:00Z")
    );
    call_ok(&server, &alice, "cluster_state", by_id).await;
    assert_eq!(
        idle_ends_at(&server, &alice).await,
        json!("2026-12-11T09:40:00Z")
    );
}

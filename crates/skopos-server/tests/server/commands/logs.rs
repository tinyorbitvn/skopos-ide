//! Tests of the `logs` commands (see `src/commands/logs.rs`).

use chrono::TimeDelta;
use serde_json::json;
use skopos_fakekube::{FakeKube, FakeLogLine};
use skopos_server::transport::tabs::CLOSE_SESSION_ENDED;

use super::cluster::{alpha_connected, audit_lines, idle_ends_at, TAB};
use crate::clusters::next_channel_event;
use crate::support::{close_code, wait_until, Setup};

/// The pod `shop/web-0` with one container, `main`, whose log holds the line `ready`.
fn log_pod(kube: &FakeKube) {
    kube.upsert(
        "pods",
        json!({
            "metadata": { "name": "web-0", "namespace": "shop", "uid": "uid-web-0" },
            "spec": { "restartPolicy": "Always", "containers": [{ "name": "main" }] },
            "status": {},
        }),
    );
    kube.add_log_lines(
        "shop",
        "web-0",
        "main",
        &[FakeLogLine::new("2026-12-11T09:00:01.000000001Z", "ready")],
    );
}

/// `logs_start`'s arguments: follow `main` of `shop/web-0` on `cluster`, events to `channel`.
fn follow_body(cluster: &str, channel: u32) -> String {
    json!({
        "clusterId": cluster,
        "target": { "kind": "pod", "namespace": "shop", "pod": "web-0", "container": "main" },
        "options": { "follow": true, "previous": false, "tailLines": null, "sinceSeconds": null },
        "onEvent": { "__channel": channel },
    })
    .to_string()
}

#[tokio::test]
async fn a_log_stream_sends_lines_until_it_is_stopped() {
    let (server, kube, alice, _record, mut socket) = alpha_connected(Setup::new()).await;
    log_pod(&kube);
    let started = server
        .call(&alice, TAB, "logs_start", &follow_body("alpha", 1))
        .await;
    let session = started.json()["ok"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| panic!("a session id: {}", started.body));
    let lines = next_channel_event(&mut socket, 1, "lines").await;
    assert_eq!(lines["lines"][0]["text"], json!("ready"), "{lines}");
    assert_eq!(lines["lines"][0]["container"], json!("main"), "{lines}");
    assert_eq!(server.stream_count("alice"), 1);

    let stop = json!({ "sessionId": session }).to_string();
    let stopped = server.call(&alice, TAB, "logs_stop", &stop).await;
    assert_eq!(stopped.json(), json!({ "ok": null }), "{}", stopped.body);
    assert_eq!(
        next_channel_event(&mut socket, 1, "ended").await,
        json!({ "type": "ended", "reason": "stopped" })
    );
    wait_until(|| server.stream_count("alice") == 0 && kube.open_log_count() == 0).await;
    assert!(
        audit_lines(&server, "stream_start").is_empty(),
        "a log stream is not a session stream"
    );
    assert!(audit_lines(&server, "command")
        .iter()
        .all(|line| line["command"] == json!("cluster_connect")));
}

#[tokio::test]
async fn a_log_stream_ends_when_its_tab_closes() {
    let (server, kube, alice, _record, mut socket) = alpha_connected(Setup::new()).await;
    log_pod(&kube);
    let started = server
        .call(&alice, TAB, "logs_start", &follow_body("alpha", 1))
        .await;
    assert!(started.json()["ok"].is_string(), "{}", started.body);
    next_channel_event(&mut socket, 1, "lines").await;
    socket.close(None).await.expect("the socket closes");
    wait_until(|| server.stream_count("alice") == 0 && kube.open_log_count() == 0).await;

    // A session whose tab has no socket: 409 before the handler, and nothing starts.
    let (other, _) = server.create_session("alice", &["team-a"]).await;
    let refused = server
        .call(&other, TAB, "logs_start", &follow_body("alpha", 1))
        .await;
    assert_eq!(
        (refused.status, refused.json()),
        (
            409,
            json!({ "error": {
                "code": "Conflict",
                "message": "Tab not connected",
                "details": null
            } })
        )
    );
    assert_eq!(kube.open_log_count(), 0);
}

/// Manual clock: lines arriving leave `idleEndsAt` alone, and the idle end stops the stream.
#[tokio::test]
async fn a_running_log_stream_does_not_keep_the_session_alive() {
    let (server, kube, alice, _record, mut socket) = alpha_connected(Setup::new()).await;
    log_pod(&kube);
    let started = server
        .call(&alice, TAB, "logs_start", &follow_body("alpha", 1))
        .await;
    assert!(started.json()["ok"].is_string(), "{}", started.body);
    next_channel_event(&mut socket, 1, "lines").await;

    server.clock.advance(TimeDelta::minutes(20));
    kube.add_log_lines(
        "shop",
        "web-0",
        "main",
        &[FakeLogLine::new(
            "2026-12-11T09:20:00.000000001Z",
            "still here",
        )],
    );
    let later = next_channel_event(&mut socket, 1, "lines").await;
    assert_eq!(later["lines"][0]["text"], json!("still here"), "{later}");
    assert_eq!(
        idle_ends_at(&server, &alice).await,
        json!("2026-12-11T09:30:00Z")
    );

    server.clock.advance(TimeDelta::minutes(11));
    assert_eq!(close_code(&mut socket).await, CLOSE_SESSION_ENDED);
    wait_until(|| server.stream_count("alice") == 0 && kube.open_log_count() == 0).await;
}

#[test]
fn every_desktop_command_is_registered_or_left_out() {
    super::cluster::assert_complete(
        "logs",
        include_str!("../../../../skopos-app/src/commands/logs.rs"),
        skopos_server::commands::logs::register,
        skopos_server::commands::logs::LEFT_OUT,
    );
}

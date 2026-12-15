//! Tests of the `sessions` commands (see `src/commands/sessions.rs`). The fake API server has
//! no exec or attach handler, and the node shell's pod never runs on it: a pod shell fails at
//! once, and a node shell waits for its pod for a minute, which holds a live session.

use chrono::TimeDelta;
use serde_json::{json, Value};
use skopos_fakekube::FakeKube;
use skopos_server::transport::tabs::CLOSE_SESSION_ENDED;

use super::cluster::{alice_line, alpha_connected, audit_lines, idle_ends_at, TAB};
use crate::clusters::next_channel_event;
use crate::support::{close_code, wait_until, Setup, Socket, TestServer};

const POD_PATH: &str = "/api/v1/namespaces/kube-system/pods";

/// `pod_exec_start`'s or `pod_attach_start`'s arguments for `shop/<pod>` on `cluster`.
fn pod_body(cluster: &str, pod: &str, data: u32, event: u32) -> String {
    json!({
        "clusterId": cluster,
        "namespace": "shop",
        "pod": pod,
        "container": null,
        "size": { "cols": 80, "rows": 24 },
        "onData": { "__channel": data },
        "onEvent": { "__channel": event },
    })
    .to_string()
}

/// `node_shell_start`'s arguments for the node `worker` of `cluster`.
fn node_shell_body(cluster: &str, data: u32, event: u32) -> String {
    json!({
        "clusterId": cluster,
        "node": "worker",
        "size": { "cols": 80, "rows": 24 },
        "onData": { "__channel": data },
        "onEvent": { "__channel": event },
    })
    .to_string()
}

/// The audit fields of a node shell on `worker` of `alpha`.
fn shell_fields() -> Value {
    json!({ "cluster": "alpha", "verb": "shell", "kind": "Node", "name": "worker" })
}

/// Starts a node shell on `worker` (data on channel 1, events on 2), waits for its first
/// status and for its pod's create, and returns the session id.
async fn waiting_node_shell(
    server: &TestServer,
    kube: &FakeKube,
    cookie: &str,
    socket: &mut Socket,
) -> String {
    kube.upsert(
        "nodes",
        json!({ "metadata": { "name": "worker", "labels": { "kubernetes.io/os": "linux" } } }),
    );
    let started = server
        .call(
            cookie,
            TAB,
            "node_shell_start",
            &node_shell_body("alpha", 1, 2),
        )
        .await;
    let session = started.json()["ok"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| panic!("a session id: {}", started.body));
    let status = next_channel_event(socket, 2, "status").await;
    assert!(
        status["message"]
            .as_str()
            .is_some_and(|message| message.starts_with("Creating pod ")),
        "{status}"
    );
    wait_until(|| !kube.writes("POST", POD_PATH).is_empty()).await;
    session
}

/// The name of the node shell pod the fake API server was asked to create.
fn shell_pod_name(kube: &FakeKube) -> String {
    kube.writes("POST", POD_PATH)
        .first()
        .and_then(|write| write.body["metadata"]["name"].as_str().map(str::to_string))
        .unwrap_or_else(|| panic!("no node shell pod was created"))
}

#[tokio::test]
async fn an_exec_or_attach_the_api_server_refuses_writes_its_code_between_the_stream_lines() {
    let (server, kube, alice, record, mut socket) = alpha_connected(Setup::new()).await;
    kube.add_pod("shop", "web-0");
    for (command, verb, data, event) in [
        ("pod_exec_start", "exec", 1, 2),
        ("pod_attach_start", "attach", 3, 4),
    ] {
        let started = server
            .call(
                &alice,
                TAB,
                command,
                &pod_body("alpha", "web-0", data, event),
            )
            .await;
        assert!(
            started.json()["ok"]
                .as_str()
                .is_some_and(|id| id.starts_with("session-")),
            "{}",
            started.body
        );
        let failed = next_channel_event(&mut socket, event, "failed").await;
        assert!(
            failed["error"]["message"]
                .as_str()
                .is_some_and(|message| !message.is_empty()),
            "{failed}"
        );
        assert_eq!(failed["podEvents"], json!([]), "{failed}");
        wait_until(|| {
            audit_lines(&server, "stream_end")
                .iter()
                .any(|line| line["command"] == json!(command))
        })
        .await;
        let fields = json!({
            "cluster": "alpha", "verb": verb, "kind": "Pod", "namespace": "shop", "name": "web-0",
        });
        // The refusal's code, as the failed event carries it (it may be `Internal`).
        let code = failed["error"]["code"].clone();
        assert!(code.as_str().is_some_and(|code| code != "ok"), "{failed}");
        let mut refusal = fields.clone();
        refusal["result"] = code;
        // In the order they were written, without their times.
        let lines: Vec<Value> = server
            .audit
            .events()
            .into_iter()
            .filter(|line| line["command"] == json!(command))
            .map(|mut line| {
                if let Some(line) = line.as_object_mut() {
                    line.remove("time");
                }
                line
            })
            .collect();
        assert_eq!(
            lines,
            vec![
                alice_line(&record, "stream_start", command, fields.clone()),
                alice_line(&record, "command", command, refusal),
                alice_line(&record, "stream_end", command, fields),
            ]
        );
    }
    // The exec and the attach asked the API server as alice, with alpha's token. A failure
    // here means a shell runs with the ServiceAccount's own rights: stop and report it.
    for subresource in ["exec", "attach"] {
        let path = format!("/api/v1/namespaces/shop/pods/web-0/{subresource}");
        let asked: Vec<_> = kube
            .requests()
            .into_iter()
            .filter(|request| request.upgrade && request.path == path)
            .collect();
        assert!(!asked.is_empty(), "{path} was asked");
        for request in asked {
            assert_eq!(request.token_label.as_deref(), Some("alpha"));
            assert_eq!(request.impersonate_user.as_deref(), Some("oidc:alice"));
        }
    }
    assert_eq!(
        audit_lines(&server, "command")
            .iter()
            .filter(|line| line["command"] != json!("cluster_connect"))
            .count(),
        2,
        "each start wrote its one refusal line and nothing more"
    );
    wait_until(|| server.stream_count("alice") == 0).await;
}

#[tokio::test]
async fn refused_starts_answer_cores_message_and_write_one_command_line() {
    let (server, _kube, alice, record, _socket) = alpha_connected(Setup::new()).await;
    let missing = server
        .call(
            &alice,
            TAB,
            "pod_exec_start",
            &pod_body("alpha", "gone", 1, 2),
        )
        .await;
    assert_eq!(
        missing.json()["error"]["code"],
        json!("NotFound"),
        "{}",
        missing.body
    );
    let bad = server
        .call(
            &alice,
            TAB,
            "pod_attach_start",
            &pod_body("alpha", "web/0", 3, 4),
        )
        .await;
    assert_eq!(
        bad.json()["error"]["code"],
        json!("InvalidInput"),
        "{}",
        bad.body
    );
    assert_eq!(
        bad.json()["error"]["message"],
        json!("the namespace, pod or container name is not valid")
    );
    let refused: Vec<Value> = audit_lines(&server, "command")
        .into_iter()
        .filter(|line| line["command"] != json!("cluster_connect"))
        .collect();
    assert_eq!(
        refused,
        vec![
            alice_line(
                &record,
                "command",
                "pod_exec_start",
                json!({
                    "cluster": "alpha", "verb": "exec", "kind": "Pod", "namespace": "shop",
                    "name": "gone", "result": "NotFound",
                })
            ),
            alice_line(
                &record,
                "command",
                "pod_attach_start",
                json!({
                    "cluster": "alpha", "verb": "attach", "kind": "Pod", "namespace": "shop",
                    "name": "web/0", "result": "InvalidInput",
                })
            ),
        ]
    );
    assert!(audit_lines(&server, "stream_start").is_empty());
    assert_eq!(server.stream_count("alice"), 0);

    // A session whose tab has no socket: 409 before the handler, and no line.
    let (other, _) = server.create_session("alice", &["team-a"]).await;
    let before = server.audit.lines().len();
    let refused = server
        .call(
            &other,
            TAB,
            "node_shell_start",
            &node_shell_body("alpha", 1, 2),
        )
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
    assert_eq!(server.audit.lines().len(), before);
}

#[tokio::test]
async fn a_node_shell_ends_when_its_tab_closes() {
    let (server, kube, alice, record, mut socket) = alpha_connected(Setup::new()).await;
    waiting_node_shell(&server, &kube, &alice, &mut socket).await;
    assert_eq!(
        audit_lines(&server, "stream_start"),
        vec![alice_line(
            &record,
            "stream_start",
            "node_shell_start",
            shell_fields()
        )]
    );
    assert_eq!(server.stream_count("alice"), 1);
    let created = kube
        .requests()
        .into_iter()
        .find(|request| request.method == "POST" && request.path == POD_PATH)
        .unwrap_or_else(|| panic!("no create of the node shell pod"));
    assert_eq!(created.impersonate_user.as_deref(), Some("oidc:alice"));
    let name = shell_pod_name(&kube);

    socket.close(None).await.expect("the socket closes");
    wait_until(|| audit_lines(&server, "stream_end").len() == 1).await;
    assert_eq!(
        audit_lines(&server, "stream_end"),
        vec![alice_line(
            &record,
            "stream_end",
            "node_shell_start",
            shell_fields()
        )]
    );
    wait_until(|| server.stream_count("alice") == 0).await;
    let delete = format!("{POD_PATH}/{name}");
    wait_until(|| !kube.writes("DELETE", &delete).is_empty()).await;
}

/// Manual clock: the idle end of the person's session stops the shell and deletes its pod.
#[tokio::test]
async fn a_node_shell_ends_when_the_persons_session_ends() {
    let (server, kube, alice, record, mut socket) = alpha_connected(Setup::new()).await;
    waiting_node_shell(&server, &kube, &alice, &mut socket).await;
    let name = shell_pod_name(&kube);
    server.clock.advance(TimeDelta::minutes(31));
    assert_eq!(close_code(&mut socket).await, CLOSE_SESSION_ENDED);
    wait_until(|| audit_lines(&server, "stream_end").len() == 1).await;
    assert_eq!(
        audit_lines(&server, "stream_end"),
        vec![alice_line(
            &record,
            "stream_end",
            "node_shell_start",
            shell_fields()
        )]
    );
    wait_until(|| server.stream_count("alice") == 0).await;
    let delete = format!("{POD_PATH}/{name}");
    wait_until(|| !kube.writes("DELETE", &delete).is_empty()).await;
}

#[tokio::test]
async fn with_the_switch_off_the_node_shell_is_refused() {
    let mut setup = Setup::new();
    setup.extra_config = vec!["features:".to_string(), "  nodeShell: false".to_string()];
    let (server, kube, alice, record, _socket) = alpha_connected(setup).await;
    kube.upsert(
        "nodes",
        json!({ "metadata": { "name": "worker", "labels": { "kubernetes.io/os": "linux" } } }),
    );
    let info = server.call(&alice, TAB, "session_info", "{}").await;
    let capabilities = info.json()["ok"]["capabilities"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(!capabilities.contains(&json!("nodeShell")), "{}", info.body);

    let refused = server
        .call(
            &alice,
            TAB,
            "node_shell_start",
            &node_shell_body("alpha", 1, 2),
        )
        .await;
    assert_eq!(
        refused.json()["error"]["code"],
        json!("Forbidden"),
        "{}",
        refused.body
    );
    assert_eq!(
        refused.json()["error"]["message"],
        json!("Node shells are turned off for this cluster.")
    );
    let mut fields = shell_fields();
    fields["result"] = json!("Forbidden");
    let lines: Vec<Value> = audit_lines(&server, "command")
        .into_iter()
        .filter(|line| line["command"] == json!("node_shell_start"))
        .collect();
    assert_eq!(
        lines,
        vec![alice_line(&record, "command", "node_shell_start", fields)]
    );
    assert!(audit_lines(&server, "stream_start").is_empty());
    assert!(kube.writes("POST", POD_PATH).is_empty());
    assert_eq!(server.stream_count("alice"), 0);
}

#[tokio::test]
async fn input_size_acks_and_stop_of_an_unknown_session() {
    let (server, _kube, alice, _record, _socket) = alpha_connected(Setup::new()).await;
    let write = server
        .call(
            &alice,
            TAB,
            "session_write",
            r#"{"sessionId":"session-99","data":[108,115,13]}"#,
        )
        .await;
    assert_eq!(
        write.json()["error"]["code"],
        json!("NotFound"),
        "{}",
        write.body
    );
    assert_eq!(
        write.json()["error"]["message"],
        json!("no session session-99")
    );
    for (command, body) in [
        (
            "session_resize",
            r#"{"sessionId":"session-99","size":{"cols":100,"rows":30}}"#,
        ),
        ("session_ack", r#"{"sessionId":"session-99","bytes":4096}"#),
        ("session_stop", r#"{"sessionId":"session-99"}"#),
    ] {
        let answer = server.call(&alice, TAB, command, body).await;
        assert_eq!(
            answer.json(),
            json!({ "ok": null }),
            "{command}: {}",
            answer.body
        );
    }
    assert!(audit_lines(&server, "command")
        .iter()
        .all(|line| line["command"] == json!("cluster_connect")));
}

#[tokio::test]
async fn another_person_never_reaches_a_session() {
    let (server, kube, alice, record, mut socket) = alpha_connected(Setup::new()).await;
    let session = waiting_node_shell(&server, &kube, &alice, &mut socket).await;
    let write = json!({ "sessionId": session, "data": [108, 115, 13] }).to_string();
    let stop = json!({ "sessionId": session }).to_string();

    let (bob, _) = server.create_session("bob", &["team-b"]).await;
    let refused = server.call(&bob, TAB, "session_write", &write).await;
    assert_eq!(
        refused.json()["error"]["code"],
        json!("NotFound"),
        "{}",
        refused.body
    );
    assert_eq!(
        refused.json()["error"]["message"],
        json!(format!("no session {session}"))
    );
    let stopped = server.call(&bob, TAB, "session_stop", &stop).await;
    assert_eq!(stopped.json(), json!({ "ok": null }), "{}", stopped.body);

    // Alice's shell still runs: her own input reaches it, and no end line was written.
    let written = server.call(&alice, TAB, "session_write", &write).await;
    assert_eq!(written.json(), json!({ "ok": null }), "{}", written.body);
    assert!(audit_lines(&server, "stream_end").is_empty());
    assert_eq!(server.stream_count("alice"), 1);

    let stopped = server.call(&alice, TAB, "session_stop", &stop).await;
    assert_eq!(stopped.json(), json!({ "ok": null }), "{}", stopped.body);
    assert_eq!(
        next_channel_event(&mut socket, 2, "exited").await,
        json!({ "type": "exited", "code": null })
    );
    wait_until(|| audit_lines(&server, "stream_end").len() == 1).await;
    assert_eq!(
        audit_lines(&server, "stream_end"),
        vec![alice_line(
            &record,
            "stream_end",
            "node_shell_start",
            shell_fields()
        )]
    );
    wait_until(|| server.stream_count("alice") == 0).await;
    // Input, a stop and another person's calls write no command line.
    assert!(audit_lines(&server, "command")
        .iter()
        .all(|line| line["command"] == json!("cluster_connect")));
}

/// Manual clock: an acknowledgement leaves `idleEndsAt` alone; input and a resize move it.
#[tokio::test]
async fn terminal_input_counts_as_activity_and_acks_do_not() {
    let (server, kube, alice, _record, mut socket) = alpha_connected(Setup::new()).await;
    let session = waiting_node_shell(&server, &kube, &alice, &mut socket).await;
    assert_eq!(
        idle_ends_at(&server, &alice).await,
        json!("2026-12-11T09:30:00Z")
    );

    server.clock.advance(TimeDelta::minutes(10));
    let ack = json!({ "sessionId": session, "bytes": 64 }).to_string();
    let acked = server.call(&alice, TAB, "session_ack", &ack).await;
    assert_eq!(acked.json(), json!({ "ok": null }), "{}", acked.body);
    assert_eq!(
        idle_ends_at(&server, &alice).await,
        json!("2026-12-11T09:30:00Z")
    );
    let write = json!({ "sessionId": session, "data": [108, 115, 13] }).to_string();
    let written = server.call(&alice, TAB, "session_write", &write).await;
    assert_eq!(written.json(), json!({ "ok": null }), "{}", written.body);
    assert_eq!(
        idle_ends_at(&server, &alice).await,
        json!("2026-12-11T09:40:00Z")
    );

    server.clock.advance(TimeDelta::minutes(5));
    let resize = json!({ "sessionId": session, "size": { "cols": 100, "rows": 30 } }).to_string();
    let resized = server.call(&alice, TAB, "session_resize", &resize).await;
    assert_eq!(resized.json(), json!({ "ok": null }), "{}", resized.body);
    assert_eq!(
        idle_ends_at(&server, &alice).await,
        json!("2026-12-11T09:45:00Z")
    );

    // Input, a resize and an acknowledgement to the live shell write no audit line: the
    // shell's `stream_start` is the only line of it, and it has not ended.
    assert!(audit_lines(&server, "command")
        .iter()
        .all(|line| line["command"] == json!("cluster_connect")));
    assert_eq!(audit_lines(&server, "stream_start").len(), 1);
    assert!(audit_lines(&server, "stream_end").is_empty());
}

#[test]
fn every_desktop_command_is_registered_or_left_out() {
    super::cluster::assert_complete(
        "sessions",
        include_str!("../../../../skopos-app/src/commands/sessions.rs"),
        skopos_server::commands::sessions::register,
        skopos_server::commands::sessions::LEFT_OUT,
    );
}

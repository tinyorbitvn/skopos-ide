//! Tests of the `cluster` commands (see `src/commands/cluster.rs`), and the fixture the other
//! F3b test modules share: `alice` signed in with `alpha` connected on the fake API server.

use chrono::TimeDelta;
use serde_json::{json, Value};
use skopos_fakekube::FakeKube;
use skopos_server::commands::CommandTable;
use skopos_server::sessions::SessionRecord;

use crate::clusters::{catalog_ids, entry_files, fake};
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

/// One command of each F3b file about the cluster `other`, which the caller does not have,
/// with core's error code and message for it. `folder` is a folder of the caller's own.
fn refused_about(other: &str, folder: &str) -> Vec<(&'static str, Value, &'static str, String)> {
    let size = json!({ "cols": 80, "rows": 24 });
    let no_cluster = format!("no cluster {other}");
    let not_connected = format!("cluster {other} is not connected");
    let target = json!({ "kind": "pod", "namespace": "shop", "pod": "web-0", "container": "main" });
    let options =
        json!({ "follow": true, "previous": false, "tailLines": null, "sinceSeconds": null });
    vec![
        (
            "cluster_connect",
            json!({ "id": other }),
            "NotFound",
            no_cluster.clone(),
        ),
        (
            "cluster_control_plane",
            json!({ "id": other }),
            "Unreachable",
            not_connected.clone(),
        ),
        (
            "catalog_cluster_place",
            json!({ "cluster": other, "folder": folder }),
            "NotFound",
            no_cluster,
        ),
        (
            "logs_start",
            json!({ "clusterId": other, "target": target, "options": options, "onEvent": { "__channel": 1 } }),
            "Unreachable",
            not_connected.clone(),
        ),
        (
            "pod_exec_start",
            json!({
                "clusterId": other, "namespace": "shop", "pod": "web-0", "container": null,
                "size": size, "onData": { "__channel": 2 }, "onEvent": { "__channel": 3 },
            }),
            "Unreachable",
            not_connected.clone(),
        ),
        (
            "pod_attach_start",
            json!({
                "clusterId": other, "namespace": "shop", "pod": "web-0", "container": null,
                "size": size, "onData": { "__channel": 4 }, "onEvent": { "__channel": 5 },
            }),
            "Unreachable",
            not_connected.clone(),
        ),
        (
            "node_shell_start",
            json!({
                "clusterId": other, "node": "worker", "size": size,
                "onData": { "__channel": 6 }, "onEvent": { "__channel": 7 },
            }),
            "Forbidden",
            "Node shells are turned off for this cluster.".to_string(),
        ),
        (
            "metrics_provider",
            json!({ "clusterId": other, "refresh": false }),
            "Unreachable",
            not_connected.clone(),
        ),
        (
            "metrics_query",
            json!({ "clusterId": other, "target": { "kind": "cluster" }, "range": "1h" }),
            "Unreachable",
            not_connected.clone(),
        ),
        (
            "metrics_usage",
            json!({ "clusterId": other, "of": "nodes" }),
            "Unreachable",
            not_connected.clone(),
        ),
        (
            "nodes_disk_usage",
            json!({ "id": other, "names": ["worker"] }),
            "Unreachable",
            not_connected.clone(),
        ),
        (
            "volumes_usage",
            json!({ "id": other, "nodes": ["worker"] }),
            "Unreachable",
            not_connected.clone(),
        ),
        (
            "metrics_node_pods_usage",
            json!({ "id": other, "node": "worker" }),
            "Unreachable",
            not_connected,
        ),
    ]
}

#[tokio::test]
async fn a_person_reaches_only_their_own_clusters_through_every_command_file() {
    let kube_a = fake().await;
    let kube_b = fake().await;
    kube_a.accept_token("alpha", "system:serviceaccount:skopos:alpha", "alpha-token");
    kube_b.accept_token("beta", "system:serviceaccount:skopos:beta", "beta-token");
    let mut setup = Setup::new();
    setup.clusters = vec![
        (
            "alpha".to_string(),
            entry_files("Alpha", &kube_a.url(), "alpha-token", "[{name: team-a}]"),
        ),
        (
            "beta".to_string(),
            entry_files("Beta", &kube_b.url(), "beta-token", "[{name: team-b}]"),
        ),
    ];
    let server = TestServer::start(setup).await;
    let people = [
        ("alice", "team-a", "alpha", "beta"),
        ("bob", "team-b", "beta", "alpha"),
    ];
    let mut sessions = Vec::new();
    for (user, group, own, _) in people {
        let (cookie, _) = server.create_session(user, &[group]).await;
        let socket = server.connect(&cookie, TAB).await;
        let catalog = server.call(&cookie, TAB, "catalog_list", "{}").await;
        assert_eq!(catalog_ids(&catalog), [own], "{user}: {}", catalog.body);
        let connected = call_ok(&server, &cookie, "cluster_connect", json!({ "id": own })).await;
        assert_eq!(
            connected["status"],
            json!("connected"),
            "{user}: {connected}"
        );
        sessions.push((cookie, socket));
    }

    let mut bodies = Vec::new();
    for ((user, _, own, other), (cookie, _socket)) in people.iter().zip(&sessions) {
        let folder = call_ok(
            &server,
            cookie,
            "catalog_folder_create",
            json!({ "parent": null, "name": "Mine" }),
        )
        .await;
        let folder = folder["id"].as_str().unwrap_or_default().to_string();
        for (command, body, code, message) in refused_about(other, &folder) {
            let answer = server.call(cookie, TAB, command, &body.to_string()).await;
            let error = answer.json()["error"].clone();
            assert_eq!(
                (error["code"].clone(), error["message"].clone()),
                (json!(code), json!(message)),
                "{user} {command}: {}",
                answer.body
            );
            bodies.push(answer.body);
        }
        // The reads give core's answer for a cluster the caller does not have.
        assert_eq!(
            call_ok(&server, cookie, "cluster_state", json!({ "id": other })).await,
            json!({ "status": "disconnected" })
        );
        assert_eq!(
            call_ok(&server, cookie, "cluster_log", json!({ "id": other })).await,
            json!([])
        );
        // Settings and the hotbar touch only the caller's own store.
        let settings =
            json!({ "id": other, "settings": { "displayName": format!("{user} was here") } });
        call_ok(&server, cookie, "cluster_settings_set", settings).await;
        call_ok(
            &server,
            cookie,
            "hotbar_set",
            json!({ "ids": [own, other] }),
        )
        .await;
        assert_eq!(
            call_ok(&server, cookie, "hotbar_get", json!({})).await,
            json!([own])
        );
    }
    for ((user, _, own, _), (cookie, _socket)) in people.iter().zip(&sessions) {
        let settings = call_ok(
            &server,
            cookie,
            "cluster_settings_get",
            json!({ "id": own }),
        )
        .await;
        assert_eq!(settings["displayName"], Value::Null, "{user}: {settings}");
    }

    for (kube, label, user, group) in [
        (&kube_a, "alpha", "oidc:alice", "oidc:team-a"),
        (&kube_b, "beta", "oidc:bob", "oidc:team-b"),
    ] {
        let requests = kube.requests();
        assert!(!requests.is_empty(), "{label} was reached");
        for request in requests {
            assert_eq!(
                request.token_label.as_deref(),
                Some(label),
                "{}",
                request.path
            );
            assert_eq!(
                request.impersonate_user.as_deref(),
                Some(user),
                "{}",
                request.path
            );
            assert_eq!(request.impersonate_groups, [group], "{}", request.path);
        }
    }

    let mut secrets: Vec<String> = [
        "alpha-token",
        "beta-token",
        "refresh-token-value",
        "id-token-value",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    for (cookie, _socket) in &sessions {
        if let Some((_, value)) = cookie.split_once('=') {
            secrets.push(value.to_string());
        }
    }
    let lines = server.audit.lines();
    for text in bodies.iter().chain(lines.iter()) {
        for secret in &secrets {
            assert!(!text.contains(secret.as_str()), "a secret in: {text}");
        }
    }
}

/// The name of each `#[tauri::command]` of a desktop command file, as the mirror test of
/// `src/commands/mod.rs` reads them.
fn desktop_command_names(source: &str) -> Vec<String> {
    source
        .split("#[tauri::command]")
        .skip(1)
        .filter_map(|chunk| {
            let after = &chunk[chunk.find("fn ")? + 3..];
            Some(after[..after.find('(')?].trim().to_string())
        })
        .collect()
}

/// Every `#[tauri::command]` of the desktop's `<file>.rs` (`desktop`) is registered by the
/// web's file or in its `LEFT_OUT`, never both.
pub(super) fn assert_complete(
    file: &str,
    desktop: &str,
    register: fn(&mut CommandTable),
    left_out: &[&str],
) {
    let mut table = CommandTable::new();
    register(&mut table);
    let registered = table.names();
    let commands = desktop_command_names(desktop);
    assert!(!commands.is_empty(), "{file}.rs has desktop commands");
    for name in &commands {
        let on_web = registered.contains(name);
        let left = left_out.contains(&name.as_str());
        assert!(
            on_web != left,
            "{name} of {file}.rs: registered {on_web}, left out {left}"
        );
    }
}

#[test]
fn every_desktop_command_is_registered_or_left_out() {
    assert_complete(
        "cluster",
        include_str!("../../../../skopos-app/src/commands/cluster.rs"),
        skopos_server::commands::cluster::register,
        skopos_server::commands::cluster::LEFT_OUT,
    );
}

//! Audit lines of commands and session streams (spec 5.16).

use std::sync::Mutex;

use serde::Deserialize;
use serde_json::{json, Value};
use skopos_core::resources::ResourceRef;
use skopos_fakekube::{FakeKube, FakeKubeConfig};
use skopos_server::audit::{AuditTarget, AUDIT_FIELD_MAX, RESULT_FAILED, RESULT_OK};
use skopos_server::commands::args::{parse_args, to_result};
use skopos_server::commands::resources::{forward, FORWARD_BACKLOG};
use skopos_server::commands::streams::ConfirmedStream;
use skopos_server::commands::{
    CallContext, CommandFailure, CommandResult, CommandSpec, CommandTable,
};
use tokio::sync::mpsc;

use crate::clusters::{entry_files, fake, next_channel_event, pods_list_body, pods_subscribe_body};
use crate::support::{wait_until, Setup, TestServer};

const TAB: &str = "tab-0001";
const OTHER_TAB: &str = "tab-0002";
/// An argument no command declares; it must never reach a line.
const MARKER: &str = "marker-41f7c2";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WatchArgs {
    cluster_id: String,
    resource: ResourceRef,
}

/// A watch declared as a session stream, the way package F3b declares exec, attach and node
/// shell: its stream ends when core stops the subscription.
async fn session_watch(context: CallContext, args: Value) -> CommandResult {
    let parsed: WatchArgs = parse_args(&args)?;
    let person = context.person().await?;
    let stream = context.open_stream(&person, &args, "onEvent")?;
    let (tx, rx) = mpsc::channel(FORWARD_BACKLOG);
    let core = person.core().clone();
    let id = core
        .resources_subscribe(
            &parsed.cluster_id,
            parsed.resource,
            Vec::new(),
            tx,
            &context.window_label,
        )
        .await
        .map_err(CommandFailure::Error)?;
    let stream = stream.confirm(&context, || core.resources_unsubscribe(&id))?;
    forward(core, id.clone(), rx, stream);
    to_result(&id)
}

fn session_target(args: &Value) -> AuditTarget {
    AuditTarget::verb("exec")
        .cluster_at(args, "/clusterId")
        .kind_at(args, "/resource/kind")
}

/// The confirmed session streams `held_session` keeps until a test drops them.
static HELD: Mutex<Vec<ConfirmedStream>> = Mutex::new(Vec::new());

/// Confirms an audited session stream and keeps it, so the test decides when it ends.
async fn held_session(context: CallContext, args: Value) -> CommandResult {
    let person = context.person().await?;
    let stream = context
        .open_stream(&person, &args, "onEvent")?
        .confirm(&context, || {})?;
    HELD.lock().expect("the held streams").push(stream);
    Ok(Value::Null)
}

/// Changes two objects, as `resource_apply` does for a YAML stream of two documents: one line
/// per object, then the call's own line.
async fn two_changes(context: CallContext, _args: Value) -> CommandResult {
    context.audit_change(
        AuditTarget::verb("apply")
            .cluster("alpha")
            .kind("ConfigMap")
            .namespace("default")
            .name("first"),
        RESULT_OK,
    );
    context.audit_change(
        AuditTarget::verb("apply")
            .cluster("alpha")
            .kind("Secret")
            .namespace("default")
            .name(&"n".repeat(AUDIT_FIELD_MAX + 47)),
        RESULT_FAILED,
    );
    Ok(Value::Null)
}

fn two_changes_target(args: &Value) -> AuditTarget {
    AuditTarget::verb("apply")
        .cluster_at(args, "/clusterId")
        .namespace_at(args, "/defaultNamespace")
}

fn with_test_commands(mut setup: Setup) -> Setup {
    let mut table = CommandTable::web();
    table.register(
        "test_session_watch",
        CommandSpec::new(session_watch).audited_stream(session_target),
    );
    table.register(
        "test_two_changes",
        CommandSpec::new(two_changes).audited(two_changes_target),
    );
    table.register(
        "test_held_session",
        CommandSpec::new(held_session).audited_stream(session_target),
    );
    setup.commands = table;
    setup
}

async fn one_cluster(mut setup: Setup) -> (FakeKube, TestServer) {
    let kube = fake().await;
    setup.clusters = vec![(
        "alpha".to_string(),
        entry_files("Alpha", &kube.url(), "alpha-token", "[{name: team-a}]"),
    )];
    let server = TestServer::start(setup).await;
    (kube, server)
}

async fn connect_alpha(server: &TestServer, cookie: &str) {
    let answer = server
        .call(cookie, TAB, "cluster_connect", r#"{"id":"alpha"}"#)
        .await;
    assert_eq!(
        answer.json()["ok"]["status"],
        json!("connected"),
        "{}",
        answer.body
    );
}

/// The audit lines whose `event` is `event`, without their `time`.
fn lines_of(server: &TestServer, event: &str) -> Vec<Value> {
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

#[tokio::test]
async fn connecting_writes_one_line_with_the_declared_fields_only() {
    let (_kube, server) = one_cluster(Setup::new()).await;
    let (alice, record) = server.create_session("alice", &["team-a"]).await;
    let body = json!({ "id": "alpha", "note": MARKER }).to_string();
    let connected = server.call(&alice, TAB, "cluster_connect", &body).await;
    assert_eq!(
        connected.json()["ok"]["status"],
        json!("connected"),
        "{}",
        connected.body
    );
    let disconnected = server
        .call(&alice, TAB, "cluster_disconnect", r#"{"id":"alpha"}"#)
        .await;
    assert_eq!(
        disconnected.json(),
        json!({ "ok": null }),
        "{}",
        disconnected.body
    );
    let line = |command: &str, verb: &str| {
        json!({
            "event": "command",
            "user": "alice",
            "session": record.hash.as_str(),
            "client": "127.0.0.1",
            "command": command,
            "cluster": "alpha",
            "verb": verb,
            "result": "ok"
        })
    };
    assert_eq!(
        lines_of(&server, "command"),
        vec![
            line("cluster_connect", "connect"),
            line("cluster_disconnect", "disconnect")
        ]
    );
    assert!(server
        .audit
        .lines()
        .iter()
        .all(|line| !line.contains(MARKER)));
}

#[tokio::test]
async fn a_failed_command_writes_its_error_code_and_never_its_message() {
    let (_kube, server) = one_cluster(Setup::new()).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    let missing = server
        .call(&alice, TAB, "cluster_connect", r#"{"id":"gamma"}"#)
        .await;
    assert_eq!(
        missing.json()["error"]["code"],
        json!("NotFound"),
        "{}",
        missing.body
    );
    let invalid = server
        .call(&alice, TAB, "cluster_connect", r#"{"name":"alpha"}"#)
        .await;
    assert_eq!(
        invalid.json()["error"]["code"],
        json!("InvalidInput"),
        "{}",
        invalid.body
    );
    let lines = lines_of(&server, "command");
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["cluster"], json!("gamma"));
    assert_eq!(lines[0]["result"], json!("NotFound"));
    assert_eq!(
        lines[1].get("cluster"),
        None,
        "only the declared /id is read"
    );
    assert_eq!(lines[1]["result"], json!("InvalidInput"));
    for line in server.audit.lines() {
        assert!(!line.contains("no cluster"), "an error message in {line}");
        assert!(
            !line.contains("Invalid arguments"),
            "an error message in {line}"
        );
        assert!(!line.contains("alpha"), "an undeclared argument in {line}");
    }
}

#[tokio::test]
async fn a_connection_the_api_server_refuses_is_recorded_as_failed() {
    let kube = FakeKube::start(FakeKubeConfig {
        unauthorized: true,
        ..FakeKubeConfig::default()
    })
    .await
    .expect("the fake API server starts");
    let mut setup = Setup::new();
    setup.clusters = vec![(
        "alpha".to_string(),
        entry_files("Alpha", &kube.url(), "alpha-token", "[{name: team-a}]"),
    )];
    let server = TestServer::start(setup).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    let answer = server
        .call(&alice, TAB, "cluster_connect", r#"{"id":"alpha"}"#)
        .await;
    assert_eq!(
        answer.json()["ok"]["status"],
        json!("failed"),
        "{}",
        answer.body
    );
    let lines = lines_of(&server, "command");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["cluster"], json!("alpha"));
    assert_eq!(lines[0]["result"], json!("Failed"));
    assert!(server
        .audit
        .lines()
        .iter()
        .all(|line| !line.contains("Unauthorized")));
}

#[tokio::test]
async fn a_command_writes_one_line_per_object_it_changed_then_its_own() {
    let (_kube, server) = one_cluster(with_test_commands(Setup::new())).await;
    let (alice, record) = server.create_session("alice", &["team-a"]).await;
    let body =
        json!({ "clusterId": "alpha", "defaultNamespace": "default", "yaml": MARKER }).to_string();
    let answer = server.call(&alice, TAB, "test_two_changes", &body).await;
    assert_eq!(answer.json(), json!({ "ok": null }), "{}", answer.body);
    let base = json!({
        "event": "command",
        "user": "alice",
        "session": record.hash.as_str(),
        "client": "127.0.0.1",
        "command": "test_two_changes",
        "cluster": "alpha",
        "verb": "apply",
        "namespace": "default"
    });
    let with = |extra: Value| {
        let mut line = base.clone();
        for (key, value) in extra.as_object().expect("an object") {
            line[key] = value.clone();
        }
        line
    };
    assert_eq!(
        lines_of(&server, "command"),
        vec![
            with(json!({ "kind": "ConfigMap", "name": "first", "result": "ok" })),
            with(
                json!({ "kind": "Secret", "name": "n".repeat(AUDIT_FIELD_MAX), "result": "Failed" })
            ),
            with(json!({ "result": "ok" })),
        ]
    );
    assert!(server
        .audit
        .lines()
        .iter()
        .all(|line| !line.contains(MARKER)));
}

#[tokio::test]
async fn reads_and_watches_write_no_audit_line() {
    let (kube, server) = one_cluster(Setup::new()).await;
    kube.add_pod("default", "web-1");
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    let mut socket = server.connect(&alice, TAB).await;
    connect_alpha(&server, &alice).await;
    let before = server.audit.lines().len();
    let catalog = server.call(&alice, TAB, "catalog_list", "{}").await;
    assert_eq!(catalog.status, 200, "{}", catalog.body);
    let list = server
        .call(&alice, TAB, "resources_list", &pods_list_body("alpha"))
        .await;
    assert_eq!(
        list.json()["ok"][0]["metadata"]["name"],
        json!("web-1"),
        "{}",
        list.body
    );
    let subscribed = server
        .call(
            &alice,
            TAB,
            "resources_subscribe",
            &pods_subscribe_body("alpha", 7),
        )
        .await;
    let id = subscribed.json()["ok"].as_str().expect("an id").to_string();
    next_channel_event(&mut socket, 7, "snapshot").await;
    let body = json!({ "subscriptionId": id }).to_string();
    server
        .call(&alice, TAB, "resources_unsubscribe", &body)
        .await;
    wait_until(|| server.stream_count("alice") == 0).await;
    assert_eq!(
        server.audit.lines().len(),
        before,
        "{:?}",
        server.audit.lines()
    );
}

#[tokio::test]
async fn a_session_stream_writes_a_start_and_an_end_line_however_it_ends() {
    let (_kube, server) = one_cluster(with_test_commands(Setup::new())).await;
    let (alice, record) = server.create_session("alice", &["team-a"]).await;
    let mut socket = server.connect(&alice, TAB).await;
    connect_alpha(&server, &alice).await;
    let expected = |event: &str| {
        json!({
            "event": event,
            "user": "alice",
            "session": record.hash.as_str(),
            "client": "127.0.0.1",
            "command": "test_session_watch",
            "cluster": "alpha",
            "verb": "exec",
            "kind": "Pod"
        })
    };

    // Ended by the page.
    let opened = server
        .call(
            &alice,
            TAB,
            "test_session_watch",
            &pods_subscribe_body("alpha", 7),
        )
        .await;
    let id = opened.json()["ok"].as_str().expect("an id").to_string();
    next_channel_event(&mut socket, 7, "snapshot").await;
    assert_eq!(
        lines_of(&server, "stream_start"),
        vec![expected("stream_start")]
    );
    assert!(lines_of(&server, "stream_end").is_empty());
    let body = json!({ "subscriptionId": id }).to_string();
    server
        .call(&alice, TAB, "resources_unsubscribe", &body)
        .await;
    wait_until(|| lines_of(&server, "stream_end").len() == 1).await;
    assert_eq!(
        lines_of(&server, "stream_end"),
        vec![expected("stream_end")]
    );

    // Ended by its tab going away.
    let reopened = server
        .call(
            &alice,
            TAB,
            "test_session_watch",
            &pods_subscribe_body("alpha", 8),
        )
        .await;
    assert!(reopened.json()["ok"].is_string(), "{}", reopened.body);
    next_channel_event(&mut socket, 8, "snapshot").await;
    assert_eq!(lines_of(&server, "stream_start").len(), 2);
    socket.close(None).await.expect("the socket closes");
    wait_until(|| lines_of(&server, "stream_end").len() == 2).await;
    assert_eq!(lines_of(&server, "stream_end")[1], expected("stream_end"));
    assert!(
        lines_of(&server, "command")
            .iter()
            .all(|line| line["command"] != json!("test_session_watch")),
        "a session stream that starts writes no command line"
    );

    // Refused before it starts (core: "cluster gamma is disconnected"): one command line with
    // the code, no stream line.
    let mut other = server.connect(&alice, OTHER_TAB).await;
    let refused = server
        .call(
            &alice,
            OTHER_TAB,
            "test_session_watch",
            &pods_subscribe_body("gamma", 9),
        )
        .await;
    assert_eq!(
        refused.json()["error"]["code"],
        json!("InvalidInput"),
        "{}",
        refused.body
    );
    let mut line = expected("command");
    line["cluster"] = json!("gamma");
    line["result"] = json!("InvalidInput");
    let refusals: Vec<Value> = lines_of(&server, "command")
        .into_iter()
        .filter(|line| line["command"] == json!("test_session_watch"))
        .collect();
    assert_eq!(refusals, vec![line]);
    assert_eq!(lines_of(&server, "stream_start").len(), 2);
    assert!(server
        .audit
        .lines()
        .iter()
        .all(|line| !line.contains("is disconnected")));
    other.close(None).await.expect("the socket closes");
}

#[tokio::test]
async fn a_confirmed_session_stream_writes_its_end_line_when_it_is_dropped() {
    let server = TestServer::start(with_test_commands(Setup::new())).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    let _socket = server.connect(&alice, TAB).await;
    let answer = server
        .call(
            &alice,
            TAB,
            "test_held_session",
            r#"{"clusterId":"alpha","resource":{"kind":"Pod"},"onEvent":{"__channel":5}}"#,
        )
        .await;
    assert_eq!(answer.json(), json!({ "ok": null }), "{}", answer.body);
    assert_eq!(lines_of(&server, "stream_start").len(), 1);
    assert!(
        lines_of(&server, "stream_end").is_empty(),
        "the stream is still held"
    );
    assert_eq!(server.stream_count("alice"), 1);

    let held = std::mem::take(&mut *HELD.lock().expect("the held streams"));
    drop(held);
    assert_eq!(lines_of(&server, "stream_start").len(), 1, "one start line");
    assert_eq!(lines_of(&server, "stream_end").len(), 1, "one end line");
    assert_eq!(server.stream_count("alice"), 0, "the room is free");
    assert!(
        lines_of(&server, "command")
            .iter()
            .all(|line| line["command"] != json!("test_held_session")),
        "a session stream that started writes no command line"
    );
}

//! Tests of the `resources` commands (see `src/commands/resources.rs`), and the fixture the
//! other command modules of package F3a use: Alice's server, where cluster `alpha` is in her
//! list and connected and cluster `beta` is not in her list.

use serde_json::{json, Value};
use skopos_fakekube::{FakeKube, FakeResource};
use skopos_server::commands::{self, CommandTable};
use skopos_server::sessions::SessionRecord;

use crate::clusters::{entry_files, fake, next_channel_event};
use crate::support::{wait_until, Answer, Setup, TestServer};

pub(crate) const TAB: &str = "tab-0001";
/// A value no audit line may hold: it stands for a request body or a Secret's value.
pub(crate) const MARKER: &str = "marker-41f7c2";
const CONFIGMAP_PATH: &str = "/api/v1/namespaces/default/configmaps/app";
const SECRET_YAML: &str =
    "apiVersion: v1\nkind: Secret\nmetadata:\n  name: creds\n  namespace: default\nstringData:\n  password: other\n";

/// Alice (group `team-a`) on a server whose cluster `alpha` (on `kube`) is in her list and
/// connected, and whose cluster `beta` (on `other`, for `team-b` only) is not in her list.
pub(crate) struct Fixture {
    pub(crate) kube: FakeKube,
    pub(crate) other: FakeKube,
    pub(crate) server: TestServer,
    pub(crate) alice: String,
    pub(crate) record: SessionRecord,
}

impl Fixture {
    /// `features` is appended to alpha's `config.yaml` (such as
    /// `"features:\n  secretValues: false\n"`); `kinds` are served before alpha connects.
    pub(crate) async fn start(features: &str, kinds: Vec<FakeResource>) -> Fixture {
        let kube = fake().await;
        for kind in kinds {
            kube.serve_resource(kind);
        }
        let other = fake().await;
        let mut alpha = entry_files("Alpha", &kube.url(), "alpha-token", "[{name: team-a}]");
        if let Some(config) = alpha.config_yaml.as_mut() {
            config.push_str(features);
        }
        let mut setup = Setup::new();
        setup.clusters = vec![
            ("alpha".to_string(), alpha),
            (
                "beta".to_string(),
                entry_files("Beta", &other.url(), "beta-token", "[{name: team-b}]"),
            ),
        ];
        let server = TestServer::start(setup).await;
        let (alice, record) = server.create_session("alice", &["team-a"]).await;
        let fixture = Fixture {
            kube,
            other,
            server,
            alice,
            record,
        };
        let connected = fixture
            .call("cluster_connect", json!({ "id": "alpha" }))
            .await;
        assert_eq!(connected["ok"]["status"], json!("connected"), "{connected}");
        fixture
    }

    /// One call from Alice's tab, as it comes back.
    pub(crate) async fn answer(&self, command: &str, args: Value) -> Answer {
        self.server
            .call(&self.alice, TAB, command, &args.to_string())
            .await
    }

    /// One call the endpoint ran: its parsed `{"ok": …}` or `{"error": …}` body.
    pub(crate) async fn call(&self, command: &str, args: Value) -> Value {
        let answer = self.answer(command, args).await;
        assert_eq!(answer.status, 200, "{command}: {}", answer.body);
        answer.json()
    }

    /// The `command` lines of `command`, without their `time`.
    pub(crate) fn lines_of(&self, command: &str) -> Vec<Value> {
        self.server
            .audit
            .events()
            .into_iter()
            .filter(|line| line["event"] == json!("command") && line["command"] == json!(command))
            .map(|mut line| {
                if let Some(fields) = line.as_object_mut() {
                    fields.remove("time");
                }
                line
            })
            .collect()
    }

    /// The whole line Alice's call of `command` writes: `fields` (cluster, verb, kind,
    /// namespace, name, and the result when it is not `ok`) over what every line holds.
    pub(crate) fn line(&self, command: &str, fields: Value) -> Value {
        let mut line = json!({
            "event": "command",
            "user": "alice",
            "session": self.record.hash.as_str(),
            "client": "127.0.0.1",
            "command": command,
            "result": "ok",
        });
        if let (Some(known), Value::Object(fields)) = (line.as_object_mut(), fields) {
            known.extend(fields);
        }
        line
    }

    /// No request for Alice ever reached `beta`'s API server, while hers do reach `alpha`'s
    /// (so the check cannot pass on a name that never matches).
    pub(crate) fn assert_beta_never_reached(&self) {
        let alice = Some("oidc:alice");
        assert!(
            self.kube
                .requests()
                .iter()
                .any(|request| request.impersonate_user.as_deref() == alice),
            "Alice's requests reach alpha as oidc:alice"
        );
        assert!(
            self.other
                .requests()
                .iter()
                .all(|request| request.impersonate_user.as_deref() != alice),
            "a request for Alice reached beta"
        );
    }

    /// No audit line holds `text`.
    pub(crate) fn assert_no_line_holds(&self, text: &str) {
        for line in self.server.audit.lines() {
            assert!(!line.contains(text), "an audit line holds {text}: {line}");
        }
    }

    /// A stream command called before the tab's socket is connected answers 409 and holds no
    /// stream.
    pub(crate) async fn refused_without_tab(&self, command: &str, args: Value) {
        let answer = self.answer(command, args).await;
        assert_eq!(
            (answer.status, answer.json()["error"]["message"].clone()),
            (409, json!("Tab not connected")),
            "{command}: {}",
            answer.body
        );
        assert_eq!(
            self.server.stream_count("alice"),
            0,
            "{command} holds no stream"
        );
    }
}

/// The `resource` argument for ConfigMaps.
pub(crate) fn configmaps() -> Value {
    json!({ "group": "", "version": "v1", "plural": "configmaps", "kind": "ConfigMap", "namespaced": true })
}

/// The `resource` argument for Secrets.
pub(crate) fn secrets() -> Value {
    json!({ "group": "", "version": "v1", "plural": "secrets", "kind": "Secret", "namespaced": true })
}

/// The code and message of an `{"error": …}` answer; empty strings for any other answer.
pub(crate) fn error_of(answer: &Value) -> (&str, &str) {
    (
        answer["error"]["code"].as_str().unwrap_or_default(),
        answer["error"]["message"].as_str().unwrap_or_default(),
    )
}

/// ConfigMap `default/app`, with `managedFields` that the reads must strip.
fn upsert_app(kube: &FakeKube) {
    kube.upsert(
        "configmaps",
        json!({
            "metadata": { "name": "app", "namespace": "default", "managedFields": [{ "manager": "m" }] },
            "data": { "key": "first" },
        }),
    );
}

/// An event about Pod `default/p`, last seen at `last_seen`.
fn event(name: &str, last_seen: &str) -> Value {
    json!({
        "metadata": { "name": name, "namespace": "default", "managedFields": [{ "manager": "m" }] },
        "involvedObject": { "kind": "Pod", "namespace": "default", "name": "p" },
        "reason": "Started",
        "lastTimestamp": last_seen,
    })
}

/// The OpenAPI v3 document of the core group with one schema, for ConfigMap.
fn schema_document() -> Value {
    json!({
        "openapi": "3.0.0",
        "components": { "schemas": { "io.example.v1.ConfigMap": {
            "description": "ConfigMap for tests.",
            "type": "object",
            "properties": { "replicas": { "type": "integer", "format": "int32" } },
            "x-kubernetes-group-version-kind": [{ "group": "", "version": "v1", "kind": "ConfigMap" }],
        } } },
    })
}

fn app_args() -> Value {
    json!({ "clusterId": "alpha", "resource": configmaps(), "namespace": "default", "name": "app" })
}

#[tokio::test]
async fn the_read_commands_answer_with_cores_results_and_write_no_line() {
    let fixture = Fixture::start("", Vec::new()).await;
    upsert_app(&fixture.kube);
    fixture
        .kube
        .upsert("events", event("old", "2026-01-01T00:00:00Z"));
    fixture
        .kube
        .upsert("events", event("new", "2026-01-02T00:00:00Z"));
    fixture.kube.serve_openapi_v3("v1", schema_document());

    let discovered = fixture
        .call(
            "resources_discover",
            json!({ "clusterId": "alpha", "refresh": false }),
        )
        .await;
    let served = discovered["ok"].as_array().cloned().unwrap_or_default();
    assert!(
        served
            .iter()
            .any(|info| info["resource"]["plural"] == json!("configmaps")),
        "resources_discover: {discovered}"
    );

    let names = fixture
        .call("resources_names", json!({ "clusterId": "alpha" }))
        .await;
    let items = names["ok"]["items"].as_array().cloned().unwrap_or_default();
    assert!(
        items
            .iter()
            .any(|item| item["plural"] == json!("configmaps")
                && item["namespace"] == json!("default")
                && item["name"] == json!("app")),
        "resources_names: {names}"
    );

    let object = fixture.call("resource_get", app_args()).await;
    assert_eq!(
        object["ok"]["data"],
        json!({ "key": "first" }),
        "resource_get: {object}"
    );
    assert!(
        object["ok"]["metadata"].get("managedFields").is_none(),
        "resource_get: {object}"
    );

    let yaml = fixture.call("resource_get_yaml", app_args()).await;
    let parsed: Value = serde_yaml_ng::from_str(yaml["ok"].as_str().unwrap_or_default())
        .expect("resource_get_yaml answers YAML");
    assert_eq!(
        (parsed["kind"].clone(), parsed["metadata"]["name"].clone()),
        (json!("ConfigMap"), json!("app")),
        "resource_get_yaml: {yaml}"
    );

    let events = fixture
        .call(
            "resource_events",
            json!({
                "clusterId": "alpha",
                "involved": { "kind": "Pod", "namespace": "default", "name": "p", "uid": null },
            }),
        )
        .await;
    let event_names: Vec<Value> = events["ok"]
        .as_array()
        .map(|all| all.iter().map(|e| e["metadata"]["name"].clone()).collect())
        .unwrap_or_default();
    assert_eq!(
        event_names,
        vec![json!("new"), json!("old")],
        "resource_events: {events}"
    );

    let schema = fixture
        .call(
            "api_schema",
            json!({ "clusterId": "alpha", "apiVersion": "v1", "kind": "ConfigMap" }),
        )
        .await;
    assert_eq!(
        (
            schema["ok"]["apiVersion"].clone(),
            schema["ok"]["kind"].clone(),
            schema["ok"]["description"].clone()
        ),
        (
            json!("v1"),
            json!("ConfigMap"),
            json!("ConfigMap for tests.")
        ),
        "api_schema: {schema}"
    );

    for command in [
        "resources_discover",
        "resources_names",
        "resource_get",
        "resource_get_yaml",
        "resource_events",
        "api_schema",
    ] {
        assert!(
            fixture.lines_of(command).is_empty(),
            "{command} changes nothing and writes no line"
        );
    }
}

#[tokio::test]
async fn the_ui_state_is_kept_for_the_person() {
    let fixture = Fixture::start("", Vec::new()).await;
    let value = json!({ "columns": ["name", "age"] });
    let set = fixture
        .call(
            "ui_state_set",
            json!({ "key": "table.pods", "value": value.clone() }),
        )
        .await;
    assert_eq!(set, json!({ "ok": null }), "ui_state_set");
    let got = fixture
        .call("ui_state_get", json!({ "key": "table.pods" }))
        .await;
    assert_eq!(got, json!({ "ok": value }), "ui_state_get");
    let unset = fixture
        .call("ui_state_get", json!({ "key": "table.nodes" }))
        .await;
    assert_eq!(
        unset,
        json!({ "ok": null }),
        "ui_state_get of a key never set"
    );
    assert!(
        fixture.lines_of("ui_state_set").is_empty(),
        "ui_state_set changes no cluster and writes no line"
    );
}

#[tokio::test]
async fn replace_and_delete_write_their_lines_without_the_yaml() {
    let fixture = Fixture::start("", Vec::new()).await;
    upsert_app(&fixture.kube);
    let yaml = fixture.call("resource_get_yaml", app_args()).await;
    let changed = yaml["ok"]
        .as_str()
        .unwrap_or_default()
        .replace("first", MARKER);
    let replaced = fixture
        .call(
            "resource_replace",
            json!({
                "clusterId": "alpha",
                "resource": configmaps(),
                "namespace": "default",
                "name": "app",
                "yaml": changed,
                "force": false,
            }),
        )
        .await;
    assert_eq!(
        replaced["ok"]["data"],
        json!({ "key": MARKER }),
        "resource_replace: {replaced}"
    );
    assert_eq!(
        fixture.kube.writes("PUT", CONFIGMAP_PATH).len(),
        1,
        "resource_replace puts once"
    );

    let deleted = fixture
        .call(
            "resource_delete",
            json!({
                "clusterId": "alpha",
                "resource": configmaps(),
                "namespace": "default",
                "name": "app",
                "propagation": "background",
            }),
        )
        .await;
    assert_eq!(deleted, json!({ "ok": null }), "resource_delete");
    assert_eq!(
        fixture.kube.writes("DELETE", CONFIGMAP_PATH).len(),
        1,
        "resource_delete deletes once"
    );

    for (command, verb) in [
        ("resource_replace", "replace"),
        ("resource_delete", "delete"),
    ] {
        let fields = json!({
            "cluster": "alpha",
            "verb": verb,
            "kind": "ConfigMap",
            "namespace": "default",
            "name": "app",
        });
        assert_eq!(
            fixture.lines_of(command),
            vec![fixture.line(command, fields)],
            "{command}"
        );
    }
    fixture.assert_no_line_holds(MARKER);
}

#[tokio::test]
async fn apply_writes_one_line_per_document_and_a_refused_one_as_failed() {
    let fixture = Fixture::start("", Vec::new()).await;
    fixture.kube.fail_writes_to("configmaps", "two", Some(403));
    let yaml = format!(
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: one\n  namespace: default\ndata:\n  note: {MARKER}\n\
         ---\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: two\n  namespace: default\n"
    );
    let applied = fixture
        .call(
            "resource_apply",
            json!({ "clusterId": "alpha", "yaml": yaml, "defaultNamespace": "default" }),
        )
        .await;
    let oks: Vec<Value> = applied["ok"]
        .as_array()
        .map(|all| all.iter().map(|result| result["ok"].clone()).collect())
        .unwrap_or_default();
    assert_eq!(
        oks,
        vec![json!(true), json!(false)],
        "resource_apply: {applied}"
    );

    let document = |name: &str, result: &str| {
        fixture.line(
            "resource_apply",
            json!({
                "cluster": "alpha",
                "verb": "apply",
                "kind": "ConfigMap",
                "namespace": "default",
                "name": name,
                "result": result,
            }),
        )
    };
    let call_line = fixture.line(
        "resource_apply",
        json!({ "cluster": "alpha", "verb": "apply", "namespace": "default", "result": "Failed" }),
    );
    assert_eq!(
        fixture.lines_of("resource_apply"),
        vec![document("one", "ok"), document("two", "Failed"), call_line]
    );
    fixture.assert_no_line_holds(MARKER);
}

#[tokio::test]
async fn a_secret_write_with_hidden_values_is_refused_with_cores_message() {
    let fixture = Fixture::start("features:\n  secretValues: false\n", Vec::new()).await;
    fixture.kube.upsert(
        "secrets",
        json!({
            "metadata": { "name": "creds", "namespace": "default" },
            "type": "Opaque",
            "data": { "password": "czNjcjN0" },
        }),
    );
    let applied = fixture
        .call(
            "resource_apply",
            json!({ "clusterId": "alpha", "yaml": SECRET_YAML, "defaultNamespace": "default" }),
        )
        .await;
    assert_eq!(
        error_of(&applied),
        (
            "Forbidden",
            "Secrets cannot be changed on this cluster: their values are hidden."
        ),
        "resource_apply: {applied}"
    );
    assert!(fixture
        .kube
        .writes("PATCH", "/api/v1/namespaces/default/secrets/creds")
        .is_empty());
    let yaml = fixture
        .call(
            "resource_get_yaml",
            json!({ "clusterId": "alpha", "resource": secrets(), "namespace": "default", "name": "creds" }),
        )
        .await;
    assert!(
        !yaml.to_string().contains("czNjcjN0"),
        "resource_get_yaml hides the value: {yaml}"
    );
    assert_eq!(
        fixture.lines_of("resource_apply"),
        vec![fixture.line(
            "resource_apply",
            json!({ "cluster": "alpha", "verb": "apply", "namespace": "default", "result": "Forbidden" }),
        )]
    );
}

#[tokio::test]
async fn a_cluster_outside_the_list_is_never_reached() {
    let fixture = Fixture::start("", Vec::new()).await;
    let connect = fixture
        .call("cluster_connect", json!({ "id": "beta" }))
        .await;
    assert_eq!(
        error_of(&connect),
        ("NotFound", "no cluster beta"),
        "cluster_connect: {connect}"
    );
    let object = fixture
        .call(
            "resource_get",
            json!({ "clusterId": "beta", "resource": configmaps(), "namespace": "default", "name": "app" }),
        )
        .await;
    assert_eq!(
        error_of(&object),
        ("Unreachable", "cluster beta is not connected"),
        "resource_get: {object}"
    );
    fixture.assert_beta_never_reached();
}

#[tokio::test]
async fn object_and_node_pod_watches_reach_their_tab_and_end_when_the_socket_closes() {
    let fixture = Fixture::start("", Vec::new()).await;
    fixture.kube.upsert(
        "configmaps",
        json!({ "metadata": { "name": "watched-one", "namespace": "default" }, "data": { "a": "1" } }),
    );
    fixture.kube.upsert(
        "pods",
        json!({
            "metadata": { "name": "on-n1", "namespace": "default" },
            "spec": { "nodeName": "n1" },
            "status": { "phase": "Running" },
        }),
    );
    let object = json!({
        "clusterId": "alpha",
        "resource": configmaps(),
        "namespace": "default",
        "name": "watched-one",
        "onEvent": { "__channel": 4 },
    });
    let node_pods = json!({ "clusterId": "alpha", "node": "n1", "onEvent": { "__channel": 5 } });
    fixture
        .refused_without_tab("resources_subscribe_object", object.clone())
        .await;
    fixture
        .refused_without_tab("resources_subscribe_node_pods", node_pods.clone())
        .await;

    let mut socket = fixture.server.connect(&fixture.alice, TAB).await;
    let watched = fixture.call("resources_subscribe_object", object).await;
    assert!(
        watched["ok"].is_string(),
        "resources_subscribe_object: {watched}"
    );
    let snapshot = next_channel_event(&mut socket, 4, "snapshot").await;
    assert!(
        snapshot.to_string().contains("watched-one"),
        "resources_subscribe_object: {snapshot}"
    );
    let on_node = fixture
        .call("resources_subscribe_node_pods", node_pods)
        .await;
    assert!(
        on_node["ok"].is_string(),
        "resources_subscribe_node_pods: {on_node}"
    );
    let pods = next_channel_event(&mut socket, 5, "snapshot").await;
    assert!(
        pods.to_string().contains("on-n1"),
        "resources_subscribe_node_pods: {pods}"
    );
    assert_eq!(fixture.server.stream_count("alice"), 2);

    let ended = fixture
        .call(
            "resources_unsubscribe",
            json!({ "subscriptionId": watched["ok"] }),
        )
        .await;
    assert_eq!(ended, json!({ "ok": null }), "resources_unsubscribe");
    wait_until(|| fixture.server.stream_count("alice") == 1).await;
    socket.close(None).await.expect("the socket closes");
    wait_until(|| fixture.server.stream_count("alice") == 0).await;
    for command in [
        "resources_subscribe_object",
        "resources_subscribe_node_pods",
    ] {
        assert!(
            fixture.lines_of(command).is_empty(),
            "{command} changes nothing and writes no line"
        );
    }
}

/// The name of each `#[tauri::command]` of a desktop command file, split as the server's
/// mirror test splits it.
pub(crate) fn desktop_command_names(source: &str) -> Vec<String> {
    source
        .split("#[tauri::command]")
        .skip(1)
        .filter_map(|chunk| {
            let after = &chunk[chunk.find("fn ")? + 3..];
            Some(after[..after.find('(')?].trim().to_string())
        })
        .collect()
}

/// Each desktop command of `file` is registered by the web's file or in its `LEFT_OUT`, and
/// the web's file registers nothing else but its `WEB_ONLY`.
pub(crate) fn assert_complete(
    file: &str,
    desktop: &str,
    register: fn(&mut CommandTable),
    left_out: &[&str],
    web_only: &[&str],
) {
    let mut table = CommandTable::new();
    register(&mut table);
    let registered = table.names();
    let desktop = desktop_command_names(desktop);
    assert!(!desktop.is_empty(), "the desktop's {file}.rs has commands");
    for name in &desktop {
        assert!(
            registered.contains(name) || left_out.contains(&name.as_str()),
            "{name} of the desktop's {file}.rs is neither registered nor left out"
        );
    }
    let mut expected: Vec<String> = desktop
        .iter()
        .filter(|name| !left_out.contains(&name.as_str()))
        .cloned()
        .chain(web_only.iter().map(|name| name.to_string()))
        .collect();
    expected.sort();
    assert_eq!(
        registered, expected,
        "{file}.rs registers the desktop's commands but those left out, and its WEB_ONLY"
    );
}

#[test]
fn every_desktop_command_of_resources_is_registered_or_left_out() {
    assert_complete(
        "resources",
        include_str!("../../../../skopos-app/src/commands/resources.rs"),
        commands::resources::register,
        commands::resources::LEFT_OUT,
        commands::resources::WEB_ONLY,
    );
}

#[test]
#[should_panic(expected = "neither registered nor left out")]
fn a_forgotten_desktop_command_fails_the_check() {
    let desktop = "#[tauri::command]\npub async fn resources_forgotten(id: String) -> Result<(), ()> {\n    Ok(())\n}\n";
    assert_complete(
        "resources",
        desktop,
        commands::resources::register,
        commands::resources::LEFT_OUT,
        commands::resources::WEB_ONLY,
    );
}

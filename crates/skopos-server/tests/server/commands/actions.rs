//! Tests of the `actions` commands (see `src/commands/actions.rs`).

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};
use skopos_fakekube::FakeResource;

use super::resources::{configmaps, error_of, secrets, Fixture, MARKER, TAB};
use crate::clusters::next_channel_event;
use crate::support::wait_until;

fn action_kinds() -> Vec<FakeResource> {
    vec![
        FakeResource::new("batch", "v1", "CronJob", "cronjobs", true),
        FakeResource::new("batch", "v1", "Job", "jobs", true),
        FakeResource::new(
            "",
            "v1",
            "PersistentVolumeClaim",
            "persistentvolumeclaims",
            true,
        ),
        FakeResource::new(
            "networking.k8s.io",
            "v1",
            "IngressClass",
            "ingressclasses",
            false,
        ),
    ]
}

fn deployments() -> Value {
    json!({ "group": "apps", "version": "v1", "plural": "deployments", "kind": "Deployment", "namespaced": true })
}

fn pods() -> Value {
    json!({ "group": "", "version": "v1", "plural": "pods", "kind": "Pod", "namespaced": true })
}

/// The objects the plain actions work on.
fn seed(fixture: &Fixture) {
    let kube = &fixture.kube;
    kube.upsert(
        "deployments",
        json!({ "metadata": { "name": "web", "namespace": "default" }, "spec": { "replicas": 1 } }),
    );
    kube.upsert(
        "persistentvolumeclaims",
        json!({
            "metadata": { "name": "data", "namespace": "default" },
            "spec": { "resources": { "requests": { "storage": "10Gi" } } },
        }),
    );
    kube.add_pod("default", "p");
    kube.add_pod("default", "q");
    kube.upsert(
        "cronjobs",
        json!({
            "metadata": { "name": "tick", "namespace": "default", "uid": "u1" },
            "spec": { "schedule": "* * * * *", "jobTemplate": {
                "spec": { "template": { "spec": { "containers": [] } } },
            } },
        }),
    );
    kube.upsert("nodes", json!({ "metadata": { "name": "n1" } }));
    kube.upsert(
        "configmaps",
        json!({ "metadata": { "name": "c", "namespace": "default" }, "data": { "a": "1" } }),
    );
    kube.upsert(
        "configmaps",
        json!({ "metadata": {
            "name": "stuck",
            "namespace": "default",
            "finalizers": ["x/y"],
            "deletionTimestamp": "2026-01-01T00:00:00Z",
        } }),
    );
    kube.upsert(
        "jobs",
        json!({ "metadata": { "name": "j", "namespace": "default" } }),
    );
    kube.upsert(
        "ingressclasses",
        json!({ "metadata": {
            "name": "old",
            "annotations": { "ingressclass.kubernetes.io/is-default-class": "true" },
        } }),
    );
    kube.upsert(
        "ingressclasses",
        json!({ "metadata": { "name": "new", "annotations": { "keep": "me" } } }),
    );
}

/// The value at `pointer` of the object in `default` that `resource_get` reads.
async fn read(fixture: &Fixture, resource: Value, name: &str, pointer: &str) -> Value {
    let object = fixture
        .call(
            "resource_get",
            json!({ "clusterId": "alpha", "resource": resource, "namespace": "default", "name": name }),
        )
        .await;
    object["ok"]
        .pointer(pointer)
        .cloned()
        .unwrap_or(Value::Null)
}

/// The arguments `clusterId`, `name` and, when given, `namespace`, with `extra` over them.
fn args(namespace: Option<&str>, name: &str, extra: Value) -> Value {
    let mut args = json!({ "clusterId": "alpha", "name": name });
    if let Some(namespace) = namespace {
        args["namespace"] = json!(namespace);
    }
    if let (Some(known), Value::Object(extra)) = (args.as_object_mut(), extra) {
        known.extend(extra);
    }
    args
}

/// The fields of a line about `kind` `name` (in `namespace`, when given).
fn about(verb: &str, kind: &str, namespace: Option<&str>, name: &str) -> Value {
    args(namespace, name, json!({ "verb": verb, "kind": kind }))
        .as_object()
        .map(|fields| {
            let mut fields = fields.clone();
            fields.remove("clusterId");
            fields.insert("cluster".to_string(), json!("alpha"));
            Value::Object(fields)
        })
        .unwrap_or(Value::Null)
}

#[tokio::test]
async fn each_action_writes_once_and_declares_its_line() {
    let fixture = Fixture::start("", action_kinds()).await;
    seed(&fixture);
    let pod_uid = read(&fixture, pods(), "q", "/metadata/uid").await;
    let configmap_version = read(&fixture, configmaps(), "c", "/metadata/resourceVersion").await;
    let d = Some("default");
    let cases = [
        (
            "workload_scale",
            args(
                d,
                "web",
                json!({ "resource": deployments(), "replicas": 3 }),
            ),
            "PATCH",
            "/apis/apps/v1/namespaces/default/deployments/web/scale",
            about("scale", "Deployment", d, "web"),
        ),
        (
            "workload_restart",
            args(d, "web", json!({ "resource": deployments() })),
            "PATCH",
            "/apis/apps/v1/namespaces/default/deployments/web",
            about("restart", "Deployment", d, "web"),
        ),
        (
            "pvc_resize",
            args(d, "data", json!({ "storage": "20Gi" })),
            "PATCH",
            "/api/v1/namespaces/default/persistentvolumeclaims/data",
            about("resize", "PersistentVolumeClaim", d, "data"),
        ),
        (
            "pod_evict",
            args(d, "p", json!({})),
            "POST",
            "/api/v1/namespaces/default/pods/p/eviction",
            about("evict", "Pod", d, "p"),
        ),
        (
            "cronjob_trigger",
            args(d, "tick", json!({})),
            "POST",
            "/apis/batch/v1/namespaces/default/jobs",
            about("trigger", "CronJob", d, "tick"),
        ),
        (
            "cronjob_set_suspend",
            args(d, "tick", json!({ "suspend": true })),
            "PATCH",
            "/apis/batch/v1/namespaces/default/cronjobs/tick",
            about("suspend", "CronJob", d, "tick"),
        ),
        (
            "node_set_unschedulable",
            args(None, "n1", json!({ "unschedulable": true })),
            "PATCH",
            "/api/v1/nodes/n1",
            about("cordon", "Node", None, "n1"),
        ),
        (
            "configmap_update",
            args(
                d,
                "c",
                json!({ "resourceVersion": configmap_version, "changes": [{ "key": "a", "value": "2" }] }),
            ),
            "PATCH",
            "/api/v1/namespaces/default/configmaps/c",
            about("update", "ConfigMap", d, "c"),
        ),
        (
            "pod_force_delete",
            args(d, "q", json!({ "uid": pod_uid })),
            "DELETE",
            "/api/v1/namespaces/default/pods/q",
            about("force-delete", "Pod", d, "q"),
        ),
        (
            "resource_force_finalize",
            args(d, "stuck", json!({ "resource": configmaps() })),
            "PATCH",
            "/api/v1/namespaces/default/configmaps/stuck",
            about("force-finalize", "ConfigMap", d, "stuck"),
        ),
        (
            "job_set_suspend",
            args(d, "j", json!({ "suspend": true })),
            "PATCH",
            "/apis/batch/v1/namespaces/default/jobs/j",
            about("suspend", "Job", d, "j"),
        ),
        (
            "ingress_class_set_default",
            args(None, "new", json!({})),
            "PATCH",
            "/apis/networking.k8s.io/v1/ingressclasses/new",
            about("set-default", "IngressClass", None, "new"),
        ),
    ];
    for (command, call_args, method, path, fields) in cases {
        let answer = fixture.call(command, call_args).await;
        if command == "cronjob_trigger" {
            assert!(
                answer["ok"]
                    .as_str()
                    .is_some_and(|job| job.starts_with("tick-manual-")),
                "{command}: {answer}"
            );
        } else {
            assert_eq!(answer, json!({ "ok": null }), "{command}: {answer}");
        }
        assert!(
            !fixture.kube.writes(method, path).is_empty(),
            "{command} sends {method} {path}"
        );
        assert_eq!(
            fixture.lines_of(command),
            vec![fixture.line(command, fields)],
            "{command}"
        );
    }
    assert_eq!(
        fixture.kube.writes(
            "PATCH",
            "/apis/apps/v1/namespaces/default/deployments/web/scale"
        )[0]
        .body,
        json!({ "spec": { "replicas": 3 } })
    );
}

#[tokio::test]
async fn a_cluster_outside_the_list_is_never_reached() {
    let fixture = Fixture::start("", action_kinds()).await;
    let mut scale = args(
        Some("default"),
        "web",
        json!({ "resource": deployments(), "replicas": 3 }),
    );
    scale["clusterId"] = json!("beta");
    let scaled = fixture.call("workload_scale", scale).await;
    assert_eq!(
        error_of(&scaled),
        ("Unreachable", "cluster beta is not connected"),
        "workload_scale: {scaled}"
    );
    fixture.assert_beta_never_reached();
}

const SECRET_PATH: &str = "/api/v1/namespaces/default/secrets/s";

/// Secret `default/s` with two keys: `a` is `value`, `b` is `other`.
fn upsert_secret(fixture: &Fixture) {
    fixture.kube.upsert(
        "secrets",
        json!({
            "metadata": { "name": "s", "namespace": "default" },
            "type": "Opaque",
            "data": { "a": "dmFsdWU=", "b": "b3RoZXI=" },
        }),
    );
}

/// Node `n1` with the managed Pod `default/a` on it.
fn node_with_a_pod(fixture: &Fixture) {
    fixture
        .kube
        .upsert("nodes", json!({ "metadata": { "name": "n1" } }));
    fixture.kube.upsert(
        "pods",
        json!({
            "metadata": {
                "name": "a",
                "namespace": "default",
                "ownerReferences": [{
                    "apiVersion": "apps/v1",
                    "kind": "ReplicaSet",
                    "name": "rs",
                    "uid": "u",
                    "controller": true,
                }],
            },
            "spec": { "nodeName": "n1" },
            "status": { "phase": "Running" },
        }),
    );
}

fn drain_args(channel: u32) -> Value {
    json!({
        "clusterId": "alpha",
        "name": "n1",
        "options": { "force": false, "deleteEmptyDir": false, "timeoutSeconds": null },
        "onEvent": { "__channel": channel },
    })
}

#[tokio::test]
async fn a_secret_value_is_revealed_without_a_line_and_an_update_writes_one_without_values() {
    let fixture = Fixture::start("", Vec::new()).await;
    upsert_secret(&fixture);
    let revealed = fixture
        .call(
            "secret_reveal",
            json!({ "clusterId": "alpha", "namespace": "default", "name": "s", "key": "a" }),
        )
        .await;
    assert_eq!(
        revealed,
        json!({ "ok": { "value": "value", "binary": false } }),
        "secret_reveal"
    );
    let version = read(&fixture, secrets(), "s", "/metadata/resourceVersion").await;
    let updated = fixture
        .call(
            "secret_update",
            json!({
                "clusterId": "alpha",
                "namespace": "default",
                "name": "s",
                "resourceVersion": version,
                "changes": [
                    { "key": "a", "value": { "text": MARKER } },
                    { "key": "b", "value": null },
                ],
            }),
        )
        .await;
    assert_eq!(updated, json!({ "ok": null }), "secret_update: {updated}");
    assert_eq!(fixture.kube.writes("PATCH", SECRET_PATH).len(), 1);
    assert!(
        fixture.lines_of("secret_reveal").is_empty(),
        "secret_reveal writes no line"
    );
    assert_eq!(
        fixture.lines_of("secret_update"),
        vec![fixture.line(
            "secret_update",
            json!({
                "cluster": "alpha",
                "verb": "update",
                "kind": "Secret",
                "namespace": "default",
                "name": "s",
            }),
        )]
    );
    fixture.assert_no_line_holds(MARKER);
    fixture.assert_no_line_holds(&STANDARD.encode(MARKER));
    fixture.assert_no_line_holds("dmFsdWU=");
}

#[tokio::test]
async fn with_hidden_values_reveal_and_update_are_refused_with_cores_message() {
    let fixture = Fixture::start("features:\n  secretValues: false\n", Vec::new()).await;
    upsert_secret(&fixture);
    let revealed = fixture
        .call(
            "secret_reveal",
            json!({ "clusterId": "alpha", "namespace": "default", "name": "s", "key": "a" }),
        )
        .await;
    assert_eq!(
        error_of(&revealed),
        ("Forbidden", "Secret values are hidden for this cluster."),
        "secret_reveal: {revealed}"
    );
    let updated = fixture
        .call(
            "secret_update",
            json!({
                "clusterId": "alpha",
                "namespace": "default",
                "name": "s",
                "resourceVersion": "1",
                "changes": [{ "key": "a", "value": { "text": MARKER } }],
            }),
        )
        .await;
    assert_eq!(
        error_of(&updated),
        (
            "Forbidden",
            "Secrets cannot be changed on this cluster: their values are hidden."
        ),
        "secret_update: {updated}"
    );
    assert!(fixture.kube.writes("PATCH", SECRET_PATH).is_empty());
    assert!(fixture.lines_of("secret_reveal").is_empty());
    assert_eq!(
        fixture.lines_of("secret_update"),
        vec![fixture.line(
            "secret_update",
            json!({
                "cluster": "alpha",
                "verb": "update",
                "kind": "Secret",
                "namespace": "default",
                "name": "s",
                "result": "Forbidden",
            }),
        )]
    );
    fixture.assert_no_line_holds(MARKER);
}

#[tokio::test]
async fn a_drain_of_an_empty_node_streams_to_its_end_and_writes_its_line() {
    let fixture = Fixture::start("", Vec::new()).await;
    fixture
        .kube
        .upsert("nodes", json!({ "metadata": { "name": "n1" } }));
    fixture
        .refused_without_tab("node_drain_start", drain_args(6))
        .await;
    assert!(
        fixture.lines_of("node_drain_start").is_empty(),
        "a refused stream writes no line"
    );

    let mut socket = fixture.server.connect(&fixture.alice, TAB).await;
    let started = fixture.call("node_drain_start", drain_args(6)).await;
    assert!(started["ok"].is_string(), "node_drain_start: {started}");
    let finished = next_channel_event(&mut socket, 6, "finished").await;
    assert_eq!(finished["outcome"], json!("completed"), "{finished}");
    wait_until(|| fixture.server.stream_count("alice") == 0).await;
    assert!(
        !fixture.kube.writes("PATCH", "/api/v1/nodes/n1").is_empty(),
        "the node is cordoned"
    );
    assert_eq!(
        fixture.lines_of("node_drain_start"),
        vec![fixture.line(
            "node_drain_start",
            json!({ "cluster": "alpha", "verb": "drain", "kind": "Node", "name": "n1" }),
        )]
    );
}

#[tokio::test]
async fn a_blocked_drain_is_cancelled_by_its_command_and_by_closing_the_tab() {
    let fixture = Fixture::start("", Vec::new()).await;
    node_with_a_pod(&fixture);
    fixture.kube.fail_evictions_with("default", "a", 429, None);
    let mut socket = fixture.server.connect(&fixture.alice, TAB).await;

    let started = fixture.call("node_drain_start", drain_args(7)).await;
    let blocked = next_channel_event(&mut socket, 7, "podBlocked").await;
    assert_eq!(blocked["pod"]["name"], json!("a"), "{blocked}");
    let cancelled = fixture
        .call("node_drain_cancel", json!({ "drainId": started["ok"] }))
        .await;
    assert_eq!(cancelled, json!({ "ok": null }), "node_drain_cancel");
    let finished = next_channel_event(&mut socket, 7, "finished").await;
    assert_eq!(finished["outcome"], json!("cancelled"), "{finished}");
    wait_until(|| fixture.server.stream_count("alice") == 0).await;
    assert_eq!(
        fixture.lines_of("node_drain_cancel"),
        vec![fixture.line(
            "node_drain_cancel",
            json!({ "verb": "cancel-drain", "kind": "Node" }),
        )]
    );

    let again = fixture.call("node_drain_start", drain_args(8)).await;
    assert!(again["ok"].is_string(), "node_drain_start: {again}");
    next_channel_event(&mut socket, 8, "podBlocked").await;
    assert_eq!(fixture.server.stream_count("alice"), 1);
    socket.close(None).await.expect("the socket closes");
    wait_until(|| fixture.server.stream_count("alice") == 0).await;
}

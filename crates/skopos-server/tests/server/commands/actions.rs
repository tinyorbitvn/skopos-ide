//! Tests of the `actions` commands (see `src/commands/actions.rs`).

use serde_json::{json, Value};
use skopos_fakekube::FakeResource;

use super::resources::{configmaps, error_of, Fixture};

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

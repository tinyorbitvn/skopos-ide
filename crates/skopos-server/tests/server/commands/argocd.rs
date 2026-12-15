//! Tests of the `argocd` commands (see `src/commands/argocd.rs`).

use serde_json::{json, Value};
use skopos_fakekube::FakeResource;

use super::resources::assert_complete;
use super::resources::{error_of, Fixture};
use skopos_server::commands::argocd;

fn argo_kinds() -> Vec<FakeResource> {
    vec![
        FakeResource::new(
            "argoproj.io",
            "v1alpha1",
            "Application",
            "applications",
            true,
        ),
        FakeResource::new("argoproj.io", "v1alpha1", "AppProject", "appprojects", true),
    ]
}

fn app_path(name: &str) -> String {
    format!("/apis/argoproj.io/v1alpha1/namespaces/argocd/applications/{name}")
}

/// Application `name` in `argocd`, out of sync, in project `default`.
fn application(name: &str) -> Value {
    json!({
        "apiVersion": "argoproj.io/v1alpha1",
        "kind": "Application",
        "metadata": { "name": name, "namespace": "argocd" },
        "spec": {
            "project": "default",
            "source": {
                "repoURL": "https://git.example.com/apps.git",
                "path": "guestbook",
                "targetRevision": "main",
            },
            "destination": { "server": "https://kubernetes.default.svc", "namespace": "guestbook" },
        },
        "status": { "sync": { "status": "OutOfSync" } },
    })
}

fn seed(fixture: &Fixture) {
    let kube = &fixture.kube;
    kube.upsert(
        "appprojects",
        json!({
            "apiVersion": "argoproj.io/v1alpha1",
            "kind": "AppProject",
            "metadata": { "name": "default", "namespace": "argocd" },
            "spec": { "syncWindows": [] },
        }),
    );
    for name in ["sync-me", "refresh-me", "delete-me"] {
        kube.upsert("applications", application(name));
    }
    let source = application("roll-me")["spec"]["source"].clone();
    let mut with_history = application("roll-me");
    with_history["status"]["history"] = json!([{
        "id": 1,
        "revision": "aaa",
        "source": source,
        "deployedAt": "2026-11-01T08:00:00Z",
    }]);
    kube.upsert("applications", with_history);
    let mut running = application("stop-me");
    running["operation"] = json!({ "sync": {}, "initiatedBy": { "username": "someone" } });
    running["status"]["operationState"] =
        json!({ "phase": "Running", "operation": { "sync": {} } });
    kube.upsert("applications", running);
}

fn target(name: &str) -> Value {
    json!({ "clusterId": "alpha", "namespace": "argocd", "name": name })
}

fn with(name: &str, key: &str, value: Value) -> Value {
    let mut args = target(name);
    args[key] = value;
    args
}

#[tokio::test]
async fn each_action_writes_the_application_once_and_its_line() {
    let fixture = Fixture::start("", argo_kinds()).await;
    seed(&fixture);
    let sync_options = json!({
        "revision": null,
        "prune": false,
        "dryRun": false,
        "force": false,
        "strategy": "hook",
        "syncOptions": [],
        "resources": null,
        "acknowledgeSyncWindows": false,
    });
    let rollback_options =
        json!({ "historyId": 1, "prune": false, "dryRun": false, "acknowledgeSyncWindows": false });
    let cases = [
        (
            "argocd_sync",
            with("sync-me", "options", sync_options),
            "sync",
            "PUT",
            "sync-me",
        ),
        (
            "argocd_rollback",
            with("roll-me", "options", rollback_options),
            "rollback",
            "PUT",
            "roll-me",
        ),
        (
            "argocd_terminate",
            target("stop-me"),
            "terminate",
            "PUT",
            "stop-me",
        ),
        (
            "argocd_refresh",
            with("refresh-me", "hard", json!(true)),
            "refresh",
            "PATCH",
            "refresh-me",
        ),
        (
            "argocd_delete",
            with("delete-me", "cascade", json!(false)),
            "delete",
            "DELETE",
            "delete-me",
        ),
    ];
    for (command, args, verb, method, name) in cases {
        let answer = fixture.call(command, args).await;
        assert_eq!(answer, json!({ "ok": null }), "{command}: {answer}");
        assert_eq!(
            fixture.kube.writes(method, &app_path(name)).len(),
            1,
            "{command} writes {name} once"
        );
        assert_eq!(
            fixture.lines_of(command),
            vec![fixture.line(
                command,
                json!({
                    "cluster": "alpha",
                    "verb": verb,
                    "kind": "Application",
                    "namespace": "argocd",
                    "name": name,
                }),
            )],
            "{command}"
        );
    }
}

#[tokio::test]
async fn a_cluster_outside_the_list_is_never_reached() {
    let fixture = Fixture::start("", argo_kinds()).await;
    let mut args = with("refresh-me", "hard", json!(false));
    args["clusterId"] = json!("beta");
    let refreshed = fixture.call("argocd_refresh", args).await;
    assert_eq!(
        error_of(&refreshed),
        ("Unreachable", "cluster beta is not connected"),
        "argocd_refresh: {refreshed}"
    );
    fixture.assert_beta_never_reached();
}

#[test]
fn every_desktop_command_of_argocd_is_registered_or_left_out() {
    assert_complete(
        "argocd",
        include_str!("../../../../skopos-app/src/commands/argocd.rs"),
        argocd::register,
        argocd::LEFT_OUT,
        argocd::WEB_ONLY,
    );
}

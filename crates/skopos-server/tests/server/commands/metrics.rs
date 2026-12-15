//! Tests of the `metrics` commands (see `src/commands/metrics.rs`).

use chrono::TimeDelta;
use serde_json::{json, Value};
use skopos_fakekube::{FakeKube, ProxyReply, ProxyRequest};

use super::cluster::{alpha_connected, call_ok, idle_ends_at};
use crate::support::Setup;

const STAMP: &str = "2026-12-11T09:00:00Z";

/// The community chart's Prometheus in `metrics` (an empty answer to every query),
/// metrics-server with the node `worker`, the kubelet of `worker` with the pod `shop/db-0`
/// and its claim `data-db-0`, and that pod on `worker`.
fn serve_metrics(kube: &FakeKube) {
    kube.upsert(
        "services",
        json!({
            "metadata": {
                "namespace": "metrics",
                "name": "prometheus-server",
                "labels": {
                    "app.kubernetes.io/name": "prometheus",
                    "app.kubernetes.io/component": "server",
                },
            },
            "spec": { "ports": [{ "name": "http", "port": 80, "protocol": "TCP" }] },
        }),
    );
    kube.serve_proxy(
        "metrics",
        "prometheus-server:80",
        |request: &ProxyRequest| {
            let result_type = if request.path.ends_with("/api/v1/query_range") {
                "matrix"
            } else {
                "vector"
            };
            ProxyReply::json(
                200,
                json!({ "status": "success", "data": { "resultType": result_type, "result": [] } }),
            )
        },
    );
    kube.serve_metrics_api(
        vec![json!({
            "metadata": { "name": "worker" },
            "timestamp": STAMP,
            "window": "20s",
            "usage": { "cpu": "250000000n", "memory": "512Mi" },
        })],
        vec![],
    );
    kube.serve_node_proxy("worker", |_request: &ProxyRequest| {
        ProxyReply::json(
            200,
            json!({
                "node": {
                    "nodeName": "worker",
                    "fs": { "time": STAMP, "usedBytes": 7, "capacityBytes": 9, "availableBytes": 2 },
                },
                "pods": [{
                    "podRef": { "name": "db-0", "namespace": "shop", "uid": "uid-db-0" },
                    "cpu": { "time": STAMP, "usageNanoCores": 250_000_000u64 },
                    "memory": { "time": STAMP, "workingSetBytes": 134_217_728u64 },
                    "ephemeral-storage": { "usedBytes": 1_048_576u64 },
                    "volume": [{
                        "time": STAMP,
                        "name": "data",
                        "usedBytes": 1,
                        "capacityBytes": 2,
                        "availableBytes": 1,
                        "pvcRef": { "name": "data-db-0", "namespace": "shop" },
                    }],
                }],
            }),
        )
    });
    kube.upsert(
        "pods",
        json!({
            "apiVersion": "v1",
            "kind": "Pod",
            "metadata": { "namespace": "shop", "name": "db-0", "uid": "uid-db-0" },
            "spec": { "nodeName": "worker", "containers": [{ "name": "db", "image": "db" }] },
            "status": { "phase": "Running" },
        }),
    );
}

/// The five reads the page repeats on a timer, with the desktop's arguments.
fn timed_reads() -> Vec<(&'static str, Value)> {
    vec![
        (
            "metrics_query",
            json!({ "clusterId": "alpha", "target": { "kind": "cluster" }, "range": "1h" }),
        ),
        (
            "metrics_usage",
            json!({ "clusterId": "alpha", "of": "nodes" }),
        ),
        (
            "nodes_disk_usage",
            json!({ "id": "alpha", "names": ["worker"] }),
        ),
        (
            "volumes_usage",
            json!({ "id": "alpha", "nodes": ["worker"] }),
        ),
        (
            "metrics_node_pods_usage",
            json!({ "id": "alpha", "node": "worker" }),
        ),
    ]
}

#[tokio::test]
async fn the_metrics_reads_answer_as_on_the_desktop_and_as_the_person() {
    let (server, kube, alice, _record, _socket) = alpha_connected(Setup::new()).await;
    serve_metrics(&kube);

    // `refresh`: detection may have run at connect time, before the fixture was served.
    let provider = call_ok(
        &server,
        &alice,
        "metrics_provider",
        json!({ "clusterId": "alpha", "refresh": true }),
    )
    .await;
    assert_eq!(provider["kind"], json!("prometheus"), "{provider}");
    assert_eq!(provider["namespace"], json!("metrics"), "{provider}");
    assert_eq!(
        provider["service"],
        json!("prometheus-server"),
        "{provider}"
    );
    assert_eq!(provider["port"], json!(80), "{provider}");
    assert_eq!(provider["chosenBy"], json!("communityChart"), "{provider}");

    let reads = timed_reads();
    let query = call_ok(&server, &alice, reads[0].0, reads[0].1.clone()).await;
    assert_eq!(query["step"], json!(60), "{query}");
    assert!(query["series"].is_object(), "{query}");

    let usage = call_ok(&server, &alice, reads[1].0, reads[1].1.clone()).await;
    assert_eq!(usage["items"][0]["name"], json!("worker"), "{usage}");
    assert_eq!(
        usage["items"][0]["cpuCores"].as_f64(),
        Some(0.25),
        "{usage}"
    );
    assert_eq!(
        usage["items"][0]["memoryBytes"].as_f64(),
        Some(536_870_912.0),
        "{usage}"
    );

    let disk = call_ok(&server, &alice, reads[2].0, reads[2].1.clone()).await;
    assert_eq!(
        disk,
        json!({
            "timestamp": STAMP,
            "items": [{ "name": "worker", "usedBytes": 7, "capacityBytes": 9 }],
        })
    );

    let volumes = call_ok(&server, &alice, reads[3].0, reads[3].1.clone()).await;
    assert_eq!(
        volumes,
        json!({
            "timestamp": STAMP,
            "items": [{
                "namespace": "shop",
                "claim": "data-db-0",
                "node": "worker",
                "usedBytes": 1,
                "capacityBytes": 2,
            }],
        })
    );

    let pods = call_ok(&server, &alice, reads[4].0, reads[4].1.clone()).await;
    assert_eq!(pods["state"], json!("ready"), "{pods}");
    let names: Vec<&str> = pods["pods"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|pod| pod["name"].as_str())
        .collect();
    assert_eq!(names, ["db-0"], "{pods}");

    // Every request, the proxies included, went with alpha's token as alice.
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
}

/// Manual clock: the timed reads leave `idleEndsAt` where it was; `metrics_provider` moves it.
#[tokio::test]
async fn polled_metrics_reads_leave_the_idle_time_alone() {
    let (server, kube, alice, _record, _socket) = alpha_connected(Setup::new()).await;
    serve_metrics(&kube);
    call_ok(
        &server,
        &alice,
        "metrics_provider",
        json!({ "clusterId": "alpha", "refresh": true }),
    )
    .await;
    server.clock.advance(TimeDelta::minutes(10));
    for (command, body) in timed_reads() {
        call_ok(&server, &alice, command, body).await;
    }
    assert_eq!(
        idle_ends_at(&server, &alice).await,
        json!("2026-12-11T09:30:00Z")
    );
    call_ok(
        &server,
        &alice,
        "metrics_provider",
        json!({ "clusterId": "alpha", "refresh": false }),
    )
    .await;
    assert_eq!(
        idle_ends_at(&server, &alice).await,
        json!("2026-12-11T09:40:00Z")
    );
}

#[test]
fn every_desktop_command_is_registered_or_left_out() {
    super::cluster::assert_complete(
        "metrics",
        include_str!("../../../../skopos-app/src/commands/metrics.rs"),
        skopos_server::commands::metrics::register,
        skopos_server::commands::metrics::LEFT_OUT,
    );
}

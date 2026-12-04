//! `node_pods_usage` against the fake API server: the kubelet Summary behind the node proxy,
//! the node's Pods list, and metrics-server when the Summary is forbidden.

mod support;

use std::time::Duration;

use serde_json::{json, Value};
use skopos_core::app_core::AppCore;
use skopos_core::error::ErrorCode;
use skopos_core::kubeconfig::ClusterId;
use skopos_core::metrics::{
    CpuMemorySource, GpuSource, GpuUsage, KubeletSummary, MetricsProviderSetting, NodePodsState,
    NodePodsUsage, PodUsage, UsageAmount,
};
use skopos_fakekube::{DenyRule, FakeKube, FakeKubeConfig, ProxyReply};
use support::connected_fake;

const MIB: u64 = 1 << 20;
const MIB_F: f64 = MIB as f64;
const SUMMARY_PATH: &str = "/api/v1/nodes/n1/proxy/stats/summary";

fn save_provider(core: &AppCore, id: &ClusterId, setting: MetricsProviderSetting) {
    let mut settings = core.cluster_settings_get(id);
    settings.metrics_provider = setting;
    core.cluster_settings_set(id, settings).unwrap();
}

fn pod(namespace: &str, name: &str, uid: &str, node: &str, resources: Value) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": { "namespace": namespace, "name": name, "uid": uid },
        "spec": {
            "nodeName": node,
            "containers": [{ "name": "app", "image": "app", "resources": resources }],
        },
        "status": { "phase": "Running" },
    })
}

fn stats(uid: &str, nano_cores: u64, memory: u64, disk: u64) -> Value {
    json!({
        "podRef": { "uid": uid, "namespace": "any", "name": "any" },
        "cpu": { "time": "2026-12-04T10:00:00Z", "usageNanoCores": nano_cores },
        "memory": { "time": "2026-12-04T10:00:00Z", "workingSetBytes": memory },
        "ephemeral-storage": { "usedBytes": disk },
    })
}

fn summary(pods: Value) -> ProxyReply {
    ProxyReply::json(200, json!({ "node": { "nodeName": "n1" }, "pods": pods }))
}

fn serve_summary(fake: &FakeKube, reply: ProxyReply) {
    fake.serve_node_proxy("n1", move |request| {
        assert_eq!(request.path, "/stats/summary");
        reply.clone()
    });
}

/// `web-0` and `train` (one GPU) on n1, and `elsewhere` on n2, which is never listed.
fn upsert_pods(fake: &FakeKube) {
    fake.upsert(
        "pods",
        pod(
            "shop",
            "web-0",
            "uid-web",
            "n1",
            json!({ "requests": { "cpu": "500m", "memory": "64Mi" }, "limits": { "memory": "256Mi" } }),
        ),
    );
    fake.upsert(
        "pods",
        pod(
            "ml",
            "train",
            "uid-train",
            "n1",
            json!({ "limits": { "nvidia.com/gpu": "1" } }),
        ),
    );
    fake.upsert(
        "pods",
        pod("shop", "elsewhere", "uid-else", "n2", json!({})),
    );
}

fn pod_named<'a>(usage: &'a NodePodsUsage, name: &str) -> &'a PodUsage {
    usage
        .pods
        .iter()
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("{name} is not listed"))
}

fn denied(verb: &str, plural: &str) -> FakeKubeConfig {
    FakeKubeConfig {
        deny: vec![DenyRule {
            verb: verb.into(),
            plural: plural.into(),
            namespace: None,
        }],
        ..FakeKubeConfig::default()
    }
}

fn pod_metrics(namespace: &str, name: &str, cpu: &str, memory: &str) -> Value {
    json!({
        "metadata": { "name": name, "namespace": namespace },
        "timestamp": "2026-11-09T10:00:00Z",
        "window": "20s",
        "containers": [{ "name": "main", "usage": { "cpu": cpu, "memory": memory } }],
    })
}

/// Detection finds nothing on the fake (no Prometheus, no metrics.k8s.io), and the kubelet is
/// still read.
#[tokio::test]
async fn the_kubelet_and_the_pods_specs_give_each_pods_use_requests_and_limits() {
    let (core, fake, id, _home) = connected_fake(FakeKubeConfig::default()).await;
    upsert_pods(&fake);
    serve_summary(
        &fake,
        summary(json!([stats("uid-web", 250_000_000, 128 * MIB, 20 * MIB)])),
    );
    let usage = core.node_pods_usage(&id, "n1").await.unwrap();
    assert_eq!(usage.state, NodePodsState::Ready);
    assert_eq!(usage.summary, KubeletSummary::Ok);
    assert_eq!(usage.cpu_memory_from, CpuMemorySource::Kubelet);
    assert_eq!(usage.timestamp, "2026-12-04T10:00:00Z");
    let names: Vec<_> = usage.pods.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["train", "web-0"]);
    let web = pod_named(&usage, "web-0");
    assert_eq!(web.uid, "uid-web");
    assert_eq!(
        web.cpu,
        UsageAmount {
            used: Some(0.25),
            request: Some(0.5),
            limit: None
        }
    );
    assert_eq!(
        web.memory,
        UsageAmount {
            used: Some(128.0 * MIB_F),
            request: Some(64.0 * MIB_F),
            limit: Some(256.0 * MIB_F),
        }
    );
    assert_eq!(web.disk.used, Some(20.0 * MIB_F));
    let train = pod_named(&usage, "train");
    assert_eq!(train.cpu.used, None);
    assert_eq!(
        train.gpu,
        Some(GpuUsage {
            allocated: 1.0,
            resource: "nvidia.com/gpu".into(),
            utilization: None,
            memory_bytes: None,
        })
    );
    assert_eq!(usage.gpu_from, GpuSource::NoPrometheus);
    // The node's Pods are asked for by the node, not as every Pod in the cluster.
    assert!(fake
        .list_field_selectors("/api/v1/pods")
        .contains(&Some("spec.nodeName=n1".to_owned())));
}

#[tokio::test]
async fn a_failing_kubelet_keeps_the_specs_and_its_message() {
    let (core, fake, id, _home) = connected_fake(FakeKubeConfig::default()).await;
    upsert_pods(&fake);
    serve_summary(
        &fake,
        ProxyReply::json(
            500,
            json!({ "kind": "Status", "message": "container runtime is down" }),
        ),
    );
    let usage = core.node_pods_usage(&id, "n1").await.unwrap();
    assert_eq!(
        usage.summary,
        KubeletSummary::Failed {
            message: "container runtime is down".into()
        }
    );
    assert_eq!(usage.cpu_memory_from, CpuMemorySource::Kubelet);
    assert_eq!(
        pod_named(&usage, "web-0").cpu,
        UsageAmount {
            used: None,
            request: Some(0.5),
            limit: None
        }
    );
}

#[tokio::test]
async fn a_kubelet_that_does_not_answer_in_time_has_failed() {
    let (core, fake, id, _home) = connected_fake(FakeKubeConfig::default()).await;
    upsert_pods(&fake);
    serve_summary(
        &fake,
        ProxyReply {
            delay: Duration::from_secs(2),
            ..summary(json!([]))
        },
    );
    let usage = core
        .node_pods_usage_within(&id, "n1", Duration::from_millis(200))
        .await
        .unwrap();
    assert_eq!(
        usage.summary,
        KubeletSummary::Failed {
            message: "timed out after 200ms".into()
        }
    );
    assert_eq!(usage.pods.len(), 2);
}

#[tokio::test]
async fn a_forbidden_kubelet_falls_back_to_metrics_server_without_disk() {
    let (core, fake, id, _home) = connected_fake(denied("get", "nodes/proxy")).await;
    upsert_pods(&fake);
    fake.serve_metrics_api(
        Vec::new(),
        vec![pod_metrics("shop", "web-0", "250m", "100Mi")],
    );
    let usage = core.node_pods_usage(&id, "n1").await.unwrap();
    assert_eq!(usage.summary, KubeletSummary::Forbidden);
    assert_eq!(usage.cpu_memory_from, CpuMemorySource::MetricsServer);
    assert_eq!(usage.timestamp, "2026-11-09T10:00:00Z");
    let web = pod_named(&usage, "web-0");
    assert_eq!(web.cpu.used, Some(0.25));
    assert_eq!(web.memory.used, Some(100.0 * MIB_F));
    assert_eq!(web.disk.used, None);
    // metrics-server is no Prometheus: the GPU Pod shows its allocation.
    assert_eq!(usage.gpu_from, GpuSource::NoPrometheus);
}

#[tokio::test]
async fn without_the_kubelet_or_metrics_server_the_pods_keep_their_specs_and_the_reason() {
    for (failure, kind) in [
        (None, "noMetricsServer"),
        (Some(403), "metricsServerForbidden"),
        (Some(503), "metricsServerFailed"),
    ] {
        let (core, fake, id, _home) = connected_fake(denied("get", "nodes/proxy")).await;
        upsert_pods(&fake);
        if let Some(code) = failure {
            fake.fail_metrics_api_with(code);
        }
        let usage = core.node_pods_usage(&id, "n1").await.unwrap();
        let source = serde_json::to_value(&usage.cpu_memory_from).unwrap();
        assert_eq!(source["kind"], kind, "{failure:?}");
        if kind == "metricsServerFailed" {
            assert!(
                source["message"].as_str().is_some_and(|m| !m.is_empty()),
                "{source}"
            );
        }
        assert!(usage
            .pods
            .iter()
            .all(|p| p.cpu.used.is_none() && p.memory.used.is_none() && p.disk.used.is_none()));
        assert_eq!(pod_named(&usage, "web-0").cpu.request, Some(0.5));
    }
}

#[tokio::test]
async fn metrics_set_to_none_asks_the_cluster_nothing() {
    let (core, fake, id, _home) = connected_fake(FakeKubeConfig::default()).await;
    upsert_pods(&fake);
    serve_summary(&fake, summary(json!([])));
    save_provider(&core, &id, MetricsProviderSetting::Off);
    let usage = core.node_pods_usage(&id, "n1").await.unwrap();
    assert_eq!(usage.state, NodePodsState::MetricsOff);
    assert!(usage.pods.is_empty());
    assert_eq!(fake.request_count(SUMMARY_PATH), 0);
    assert!(!fake
        .list_field_selectors("/api/v1/pods")
        .iter()
        .any(|selector| selector
            .as_deref()
            .is_some_and(|s| s.contains("spec.nodeName"))));
}

#[tokio::test]
async fn a_name_that_is_no_path_segment_is_refused() {
    let (core, fake, id, _home) = connected_fake(FakeKubeConfig::default()).await;
    let err = core.node_pods_usage(&id, "a/b").await.unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(
        fake.request_count("/api/v1/nodes/a/b/proxy/stats/summary"),
        0
    );
}

#[tokio::test]
async fn a_forbidden_pods_list_fails_the_call() {
    let (core, fake, id, _home) = connected_fake(denied("list", "pods")).await;
    serve_summary(&fake, summary(json!([])));
    let err = core.node_pods_usage(&id, "n1").await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
}

fn pinned_prometheus() -> MetricsProviderSetting {
    MetricsProviderSetting::Prometheus {
        namespace: "monitoring".to_owned(),
        service: "prom".to_owned(),
        port: 9090,
        scheme: None,
        path_prefix: None,
        tenant: None,
        matcher: None,
    }
}

fn vector(result: Value) -> ProxyReply {
    ProxyReply::json(
        200,
        json!({ "status": "success", "data": { "resultType": "vector", "result": result } }),
    )
}

/// A dcgm-exporter series for one GPU of `train`, labelled as a ServiceMonitor with
/// `honorLabels: false` labels it: the workload in `exported_*`, the exporter's own Pod in `pod`.
fn dcgm_series(name: &str, gpu: &str, value: &str) -> Value {
    json!({
        "metric": {
            "__name__": name,
            "gpu": gpu,
            "namespace": "gpu-operator",
            "pod": "dcgm-exporter-x",
            "exported_namespace": "ml",
            "exported_pod": "train",
        },
        "value": [1_764_842_400.0, value],
    })
}

#[tokio::test]
async fn dcgm_series_give_a_gpu_pod_its_utilization_and_vram() {
    let (core, fake, id, _home) = connected_fake(FakeKubeConfig::default()).await;
    upsert_pods(&fake);
    fake.upsert(
        "pods",
        pod(
            "ml",
            "eval",
            "uid-eval",
            "n1",
            json!({ "limits": { "nvidia.com/gpu": "1" } }),
        ),
    );
    serve_summary(&fake, summary(json!([])));
    fake.serve_proxy("monitoring", "prom:9090", |request| {
        assert_eq!(request.path, "/api/v1/query");
        vector(json!([
            dcgm_series("DCGM_FI_DEV_GPU_UTIL", "0", "50"),
            dcgm_series("DCGM_FI_DEV_GPU_UTIL", "1", "100"),
            dcgm_series("DCGM_FI_DEV_FB_USED", "0", "1024"),
        ]))
    });
    save_provider(&core, &id, pinned_prometheus());
    let usage = core.node_pods_usage(&id, "n1").await.unwrap();
    assert_eq!(usage.gpu_from, GpuSource::Dcgm);
    assert_eq!(
        pod_named(&usage, "train").gpu,
        Some(GpuUsage {
            allocated: 1.0,
            resource: "nvidia.com/gpu".into(),
            utilization: Some(0.75),
            memory_bytes: Some(1024.0 * MIB_F),
        })
    );
    // Prometheus had no series for `eval`: it keeps its allocation alone.
    assert_eq!(
        pod_named(&usage, "eval")
            .gpu
            .as_ref()
            .map(|gpu| gpu.utilization),
        Some(None)
    );
    let queries = fake.proxy_requests("monitoring", "prom:9090");
    assert_eq!(queries.len(), 1);
    assert!(
        queries[0].params["query"].contains("DCGM_FI_DEV_FB_USED_BYTES"),
        "{:?}",
        queries[0].params
    );
}

#[tokio::test]
async fn a_failed_dcgm_query_keeps_the_allocation_and_prometheus_words() {
    let (core, fake, id, _home) = connected_fake(FakeKubeConfig::default()).await;
    upsert_pods(&fake);
    serve_summary(&fake, summary(json!([])));
    fake.serve_proxy("monitoring", "prom:9090", |_| {
        ProxyReply::json(
            500,
            json!({ "status": "error", "errorType": "execution", "error": "query timed out" }),
        )
    });
    save_provider(&core, &id, pinned_prometheus());
    let usage = core.node_pods_usage(&id, "n1").await.unwrap();
    assert_eq!(
        usage.gpu_from,
        GpuSource::DcgmFailed {
            message: "query timed out".into()
        }
    );
    let train = pod_named(&usage, "train").gpu.as_ref().unwrap();
    assert_eq!((train.allocated, train.utilization), (1.0, None));
    // The kubelet's part of the answer does not depend on Prometheus.
    assert_eq!(usage.summary, KubeletSummary::Ok);
}

#[tokio::test]
async fn without_a_gpu_pod_prometheus_is_not_asked() {
    let (core, fake, id, _home) = connected_fake(FakeKubeConfig::default()).await;
    fake.upsert("pods", pod("shop", "web-0", "uid-web", "n1", json!({})));
    serve_summary(&fake, summary(json!([])));
    fake.serve_proxy("monitoring", "prom:9090", |_| vector(json!([])));
    save_provider(&core, &id, pinned_prometheus());
    let usage = core.node_pods_usage(&id, "n1").await.unwrap();
    assert_eq!(usage.gpu_from, GpuSource::NoGpuPods);
    assert!(fake.proxy_requests("monitoring", "prom:9090").is_empty());
}

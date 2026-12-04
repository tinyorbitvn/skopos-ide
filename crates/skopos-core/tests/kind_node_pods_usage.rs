//! `node_pods_usage` against the skopos-e2e kind cluster (`make test-kind`).

mod support;

use std::time::{Duration, Instant};

use k8s_openapi::api::core::v1::Pod;
use kube::Api;
use serde_json::json;
use skopos_core::metrics::{CpuMemorySource, KubeletSummary, NodePodsState};
use support::{connected_kind, create_pod, in_namespace, wait_running, TEST_IMAGE};

const NS: &str = "skopos-test-node-pods";
const MIB: f64 = 1_048_576.0;

/// A Pod that writes 20 MiB into an emptyDir shows its disk, CPU and memory use against its
/// spec, and a static Pod on the control plane shows its numbers.
#[tokio::test]
#[ignore = "needs the skopos-e2e kind cluster"]
async fn a_pod_on_kind_shows_its_use_against_its_spec() {
    let (core, id, _home) = connected_kind().await;
    let client = core.cluster_client(&id).unwrap();
    in_namespace(&client, NS, async {
        create_pod(
            &client,
            NS,
            json!({
                "apiVersion": "v1",
                "kind": "Pod",
                "metadata": { "name": "filler", "namespace": NS },
                "spec": {
                    "terminationGracePeriodSeconds": 0,
                    "containers": [{
                        "name": "main",
                        "image": TEST_IMAGE,
                        "command": ["/bin/sh", "-c",
                            "head -c 20971520 /dev/zero > /data/fill && exec /agnhost pause"],
                        "resources": {
                            "requests": { "cpu": "10m", "memory": "32Mi", "ephemeral-storage": "64Mi" },
                            "limits": { "memory": "128Mi", "ephemeral-storage": "256Mi" },
                        },
                        "volumeMounts": [{ "name": "data", "mountPath": "/data" }],
                    }],
                    "volumes": [{ "name": "data", "emptyDir": {} }],
                },
            }),
        )
        .await;
        wait_running(&client, NS, "filler").await;
        let pods: Api<Pod> = Api::namespaced(client.clone(), NS);
        let node = pods
            .get("filler")
            .await
            .unwrap()
            .spec
            .and_then(|spec| spec.node_name)
            .expect("a running Pod has a node");

        // The kubelet aggregates volume use about once a minute.
        let started = Instant::now();
        loop {
            let usage = core.node_pods_usage(&id, &node).await.unwrap();
            assert_eq!(usage.state, NodePodsState::Ready);
            assert_eq!(usage.summary, KubeletSummary::Ok);
            assert_eq!(usage.cpu_memory_from, CpuMemorySource::Kubelet);
            let filler = usage
                .pods
                .iter()
                .find(|p| p.namespace == NS && p.name == "filler")
                .expect("the Pod is listed");
            assert_eq!(filler.cpu.request, Some(0.01));
            assert_eq!(filler.cpu.limit, None);
            assert_eq!(filler.memory.request, Some(32.0 * MIB));
            assert_eq!(filler.memory.limit, Some(128.0 * MIB));
            assert_eq!(filler.disk.limit, Some(256.0 * MIB));
            let measured = filler.cpu.used.is_some()
                && filler.memory.used.is_some_and(|m| m > 0.0)
                && filler.disk.used.is_some_and(|d| d >= 20.0 * MIB);
            if measured {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(180),
                "not measured in time: {filler:?}"
            );
            tokio::time::sleep(Duration::from_secs(5)).await;
        }

        // The API server is a static Pod: the kubelet lists it under its mirror hash.
        let control = core
            .node_pods_usage(&id, "skopos-e2e-control-plane")
            .await
            .unwrap();
        let apiserver = control
            .pods
            .iter()
            .find(|p| p.name.starts_with("kube-apiserver-"))
            .expect("the API server's mirror Pod is listed");
        assert!(
            apiserver.cpu.used.is_some_and(|c| c > 0.0)
                && apiserver.memory.used.is_some_and(|m| m > 0.0),
            "{apiserver:?}"
        );
    })
    .await;
}

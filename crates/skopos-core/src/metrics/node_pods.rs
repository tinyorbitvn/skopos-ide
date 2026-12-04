//! One node's Pods with what each uses, asks for and may use at most (`node_pods_usage`,
//! spec §6). Use comes from the node's kubelet Summary, or from metrics-server when the
//! Summary is forbidden; requests and limits from the Pods' specs.

use std::collections::BTreeMap;
use std::time::Duration;

use http::Request;
use k8s_openapi::jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;
use ts_rs::TS;

use super::dcgm;
use super::detect::PrometheusApi;
use super::disk::NODE_TIMEOUT;
use super::pod_resources::{pod_resources, Bounds, PodResources};
use super::prometheus::{Sample, Transport};
use super::templates::dcgm_query;
use super::{MetricsProvider, NoProviderChoice, UsageItem, UsageOf, UsageSnapshot};
use crate::app_core::AppCore;
use crate::cluster::get_raw;
use crate::error::{CoreResult, ErrorCode, IpcError};
use crate::kubeconfig::ClusterId;
use crate::resources::{invalid, is_path_segment, selector_value};

/// The annotation on a static Pod's mirror that holds the UID the kubelet knows it by.
const MIRROR_ANNOTATION: &str = "kubernetes.io/config.mirror";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum NodePodsState {
    Ready,
    /// The person set this cluster's metrics to None: nothing was asked.
    MetricsOff,
}

/// What the node's kubelet Summary gave.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export)]
pub enum KubeletSummary {
    Ok,
    /// 403 on nodes/proxy.
    Forbidden,
    /// Any other failure, in the API server's or the kubelet's words.
    Failed {
        message: String,
    },
}

/// Where CPU and memory use came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export)]
pub enum CpuMemorySource {
    /// The kubelet Summary, which gives disk too (or nothing, when it failed).
    Kubelet,
    /// metrics-server, because the Summary was forbidden. No disk.
    MetricsServer,
    /// The Summary was forbidden and metrics.k8s.io is not served.
    NoMetricsServer,
    /// The Summary and metrics.k8s.io were both forbidden.
    MetricsServerForbidden,
    /// The Summary was forbidden and metrics-server failed.
    MetricsServerFailed { message: String },
}

/// Where GPU use came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(export)]
pub enum GpuSource {
    /// dcgm-exporter's series were read; a GPU Pod without series has no `utilization`.
    Dcgm,
    /// No Pod on the node is allocated a GPU, so nothing was asked.
    NoGpuPods,
    /// The provider is metrics-server, or none was found.
    NoPrometheus,
    /// The DCGM query failed.
    DcgmFailed { message: String },
}

/// One resource of one Pod: what it uses, asks for and may use at most. Any may be missing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UsageAmount {
    pub used: Option<f64>,
    pub request: Option<f64>,
    pub limit: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GpuUsage {
    /// GPUs allocated by the Pod's limits (or requests).
    pub allocated: f64,
    /// The first GPU resource name the Pod uses, such as `nvidia.com/gpu`.
    pub resource: String,
    /// 0 to 1, from dcgm-exporter; `null` without its series.
    pub utilization: Option<f64>,
    /// The framebuffer in use, from dcgm-exporter.
    pub memory_bytes: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PodUsage {
    pub namespace: String,
    pub name: String,
    /// `metadata.uid`: a Pod recreated under the same name is another Pod.
    pub uid: String,
    /// Cores.
    pub cpu: UsageAmount,
    /// Bytes.
    pub memory: UsageAmount,
    /// Bytes of ephemeral storage.
    pub disk: UsageAmount,
    /// `null` when the Pod is allocated no GPU.
    pub gpu: Option<GpuUsage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NodePodsUsage {
    /// RFC 3339: the newest sample, or now.
    pub timestamp: String,
    pub state: NodePodsState,
    pub summary: KubeletSummary,
    pub cpu_memory_from: CpuMemorySource,
    pub gpu_from: GpuSource,
    /// Sorted by namespace, then name.
    pub pods: Vec<PodUsage>,
}

impl NodePodsUsage {
    /// The answer when the person set this cluster's metrics to None.
    fn metrics_off() -> Self {
        Self {
            timestamp: Timestamp::now().to_string(),
            state: NodePodsState::MetricsOff,
            summary: KubeletSummary::Ok,
            cpu_memory_from: CpuMemorySource::Kubelet,
            gpu_from: GpuSource::NoGpuPods,
            pods: Vec::new(),
        }
    }
}

/// One Pod's entry of a kubelet Summary.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PodStats {
    pub(crate) uid: String,
    pub(crate) cpu_cores: Option<f64>,
    pub(crate) memory_bytes: Option<f64>,
    pub(crate) disk_bytes: Option<f64>,
    /// The newer of the CPU and memory sample times.
    pub(crate) time: Option<Timestamp>,
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| n.is_finite() && *n >= 0.0)
}

fn usable(n: f64) -> Option<f64> {
    (n.is_finite() && n >= 0.0).then_some(n)
}

/// Each Pod entry of a stats summary that names its UID, or `None` when the body is not a
/// summary. A field the kubelet left out is `None` for that Pod only.
pub(crate) fn parse_pod_stats(body: &[u8]) -> Option<Vec<PodStats>> {
    let summary: Value = serde_json::from_slice(body).ok()?;
    if !summary.is_object() {
        return None;
    }
    let pods = summary["pods"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    Some(
        pods.iter()
            .filter_map(|pod| {
                let uid = pod["podRef"]["uid"]
                    .as_str()
                    .filter(|uid| !uid.is_empty())?;
                let time = ["cpu", "memory"]
                    .iter()
                    .filter_map(|key| pod[*key]["time"].as_str()?.parse::<Timestamp>().ok())
                    .max();
                Some(PodStats {
                    uid: uid.to_owned(),
                    cpu_cores: number(&pod["cpu"]["usageNanoCores"]).map(|n| n / 1e9),
                    memory_bytes: number(&pod["memory"]["workingSetBytes"]),
                    disk_bytes: number(&pod["ephemeral-storage"]["usedBytes"]),
                    time,
                })
            })
            .collect(),
    )
}

/// One Pod of the node's list: its names and what its spec asks for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Listed {
    pub(crate) namespace: String,
    pub(crate) name: String,
    pub(crate) uid: String,
    /// The UID the kubelet knows the Pod by: a static Pod's mirror annotation, else `uid`.
    pub(crate) kubelet_uid: String,
    pub(crate) resources: PodResources,
}

/// The Pods of a list answer. An item without a namespace, name or UID is left out.
pub(crate) fn listed(list: &Value) -> Vec<Listed> {
    let text = |value: &Value| value.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    list["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|pod| {
            let metadata = &pod["metadata"];
            let uid = text(&metadata["uid"])?;
            Some(Listed {
                namespace: text(&metadata["namespace"])?,
                name: text(&metadata["name"])?,
                kubelet_uid: text(&metadata["annotations"][MIRROR_ANNOTATION])
                    .unwrap_or_else(|| uid.clone()),
                uid,
                resources: pod_resources(pod),
            })
        })
        .collect()
}

/// What measured the Pods' use.
#[derive(Clone, Copy)]
pub(crate) enum Measured<'a> {
    Kubelet(&'a [PodStats]),
    MetricsServer(&'a [UsageItem]),
    Nothing,
}

fn with_use(bounds: Bounds, used: Option<f64>) -> UsageAmount {
    UsageAmount {
        used,
        request: bounds.request,
        limit: bounds.limit,
    }
}

/// Each listed Pod with its use, joined by the kubelet's UID (by namespace and name for
/// metrics-server, which has none), sorted by namespace and name. Pods only in the Summary are
/// dropped. A GPU Pod shows its allocation; `utilization` stays `None` here.
pub(crate) fn assemble(listed: Vec<Listed>, measured: Measured<'_>) -> Vec<PodUsage> {
    let by_uid: BTreeMap<&str, &PodStats> = match measured {
        Measured::Kubelet(stats) => stats.iter().map(|s| (s.uid.as_str(), s)).collect(),
        _ => BTreeMap::new(),
    };
    let by_name: BTreeMap<(&str, &str), &UsageItem> = match measured {
        Measured::MetricsServer(items) => items
            .iter()
            .filter_map(|item| Some(((item.namespace.as_deref()?, item.name.as_str()), item)))
            .collect(),
        _ => BTreeMap::new(),
    };
    let mut pods: Vec<PodUsage> = listed
        .into_iter()
        .map(|pod| {
            let (cpu, memory, disk) = if let Some(s) = by_uid.get(pod.kubelet_uid.as_str()) {
                (s.cpu_cores, s.memory_bytes, s.disk_bytes)
            } else if let Some(item) = by_name.get(&(pod.namespace.as_str(), pod.name.as_str())) {
                (usable(item.cpu_cores), usable(item.memory_bytes), None)
            } else {
                (None, None, None)
            };
            let resources = pod.resources;
            PodUsage {
                cpu: with_use(resources.cpu, cpu),
                memory: with_use(resources.memory, memory),
                disk: with_use(resources.disk, disk),
                gpu: resources.gpu.map(|(allocated, resource)| GpuUsage {
                    allocated,
                    resource,
                    utilization: None,
                    memory_bytes: None,
                }),
                namespace: pod.namespace,
                name: pod.name,
                uid: pod.uid,
            }
        })
        .collect();
    pods.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    pods
}

/// What the node's kubelet gave.
enum KubeletRead {
    Stats(Vec<PodStats>),
    Forbidden,
    Failed(String),
}

/// The API server's or the kubelet's own words for a failed answer.
fn status_message(code: u16, body: &[u8]) -> String {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| value["message"].as_str().map(str::to_owned))
        .or_else(|| {
            let text = String::from_utf8_lossy(body).trim().to_owned();
            (!text.is_empty()).then_some(text)
        })
        .unwrap_or_else(|| format!("HTTP {code}"))
}

/// The node's stats summary through the API server's node proxy, within `timeout`. The
/// arguments are owned, so the future is `Send` for any lifetime (tauri's commands need it).
async fn read_kubelet(client: kube::Client, node: String, timeout: Duration) -> KubeletRead {
    let path = format!("/api/v1/nodes/{node}/proxy/stats/summary");
    match tokio::time::timeout(timeout, get_raw(&client, &path)).await {
        Err(_elapsed) => KubeletRead::Failed(format!("timed out after {timeout:?}")),
        Ok(Err(err)) => KubeletRead::Failed(err.message),
        Ok(Ok(raw)) if raw.status.as_u16() == 403 => KubeletRead::Forbidden,
        Ok(Ok(raw)) if raw.status.is_success() => match parse_pod_stats(&raw.body) {
            Some(stats) => KubeletRead::Stats(stats),
            None => KubeletRead::Failed("the answer is not a stats summary".to_owned()),
        },
        Ok(Ok(raw)) => KubeletRead::Failed(status_message(raw.status.as_u16(), &raw.body)),
    }
}

/// The Pods bound to `node`, from the API server's watch cache (`resourceVersion=0`), within
/// `limit`. Owned arguments, as for `read_kubelet`.
async fn list_pods(client: kube::Client, node: String, limit: Duration) -> CoreResult<Value> {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair(
            "fieldSelector",
            &format!("spec.nodeName={}", selector_value(&node)),
        )
        .append_pair("resourceVersion", "0")
        .finish();
    let request = Request::get(format!("/api/v1/pods?{query}"))
        .body(Vec::new())
        .map_err(|e| {
            IpcError::new(
                ErrorCode::Internal,
                format!("could not build the Pods request: {e}"),
            )
        })?;
    tokio::time::timeout(limit, client.request::<Value>(request))
        .await
        .map_err(|_| {
            IpcError::new(
                ErrorCode::Unreachable,
                format!("the Pods list did not answer within {limit:?}"),
            )
        })?
        .map_err(IpcError::from)
}

impl AppCore {
    /// The Pods bound to `node`, each with its CPU, memory and disk use (and its GPUs) against
    /// its requests and limits (spec §6). A kubelet that fails or is forbidden is reported in
    /// the answer; the call fails only for a node name that is no path segment, a cluster that
    /// is not connected, or a Pods list that fails.
    pub async fn node_pods_usage(&self, id: &ClusterId, node: &str) -> CoreResult<NodePodsUsage> {
        self.node_pods_usage_within(id, node, NODE_TIMEOUT).await
    }

    /// `node_pods_usage` with a chosen time limit for the kubelet.
    pub async fn node_pods_usage_within(
        &self,
        id: &ClusterId,
        node: &str,
        timeout: Duration,
    ) -> CoreResult<NodePodsUsage> {
        if !is_path_segment(node) {
            return Err(invalid(format!("{node:?} is not a node name")));
        }
        let client = self.cluster_client(id)?;
        // A detection that fails is taken as no Prometheus: the kubelet is still read.
        let chosen = self.chosen_provider(id, false).await.ok();
        let off = matches!(
            chosen.as_ref().map(|chosen| &chosen.provider),
            Some(MetricsProvider::Off {
                chosen_by: NoProviderChoice::Setting
            })
        );
        if off {
            return Ok(NodePodsUsage::metrics_off());
        }
        let limit = self.metrics().limits().usage;
        let (kubelet, list) = futures::future::join(
            read_kubelet(client.clone(), node.to_owned(), timeout),
            list_pods(client, node.to_owned(), limit),
        )
        .await;
        let on_node = listed(&list?);
        let (summary, cpu_memory_from, mut pods, timestamp) = match kubelet {
            KubeletRead::Stats(stats) => {
                let newest = stats.iter().filter_map(|s| s.time).max();
                (
                    KubeletSummary::Ok,
                    CpuMemorySource::Kubelet,
                    assemble(on_node, Measured::Kubelet(&stats)),
                    newest.map(|time| time.to_string()),
                )
            }
            KubeletRead::Failed(message) => (
                KubeletSummary::Failed { message },
                CpuMemorySource::Kubelet,
                assemble(on_node, Measured::Nothing),
                None,
            ),
            KubeletRead::Forbidden => {
                let (source, snapshot) = self.metrics_server_fallback(id).await;
                let pods = match &snapshot {
                    Some(snapshot) => assemble(on_node, Measured::MetricsServer(&snapshot.items)),
                    None => assemble(on_node, Measured::Nothing),
                };
                (
                    KubeletSummary::Forbidden,
                    source,
                    pods,
                    snapshot.map(|snapshot| snapshot.timestamp),
                )
            }
        };
        let api = chosen.and_then(|chosen| chosen.api);
        let gpu_from = self.gpu_source(id, api, &mut pods).await;
        Ok(NodePodsUsage {
            timestamp: timestamp.unwrap_or_else(|| Timestamp::now().to_string()),
            state: NodePodsState::Ready,
            summary,
            cpu_memory_from,
            gpu_from,
            pods,
        })
    }

    /// metrics-server's CPU and memory for every Pod, asked when the kubelet is forbidden
    /// (spec §6.4). metrics.k8s.io lists by namespace only, so this asks for the whole cluster.
    async fn metrics_server_fallback(
        &self,
        id: &ClusterId,
    ) -> (CpuMemorySource, Option<UsageSnapshot>) {
        match self.metrics_usage(id, UsageOf::Pods, None).await {
            Ok(snapshot) => (CpuMemorySource::MetricsServer, Some(snapshot)),
            Err(err) => {
                let source = match err.code {
                    ErrorCode::NotFound => CpuMemorySource::NoMetricsServer,
                    ErrorCode::Forbidden => CpuMemorySource::MetricsServerForbidden,
                    _ => CpuMemorySource::MetricsServerFailed {
                        message: err.message,
                    },
                };
                (source, None)
            }
        }
    }

    /// Where GPU use comes from, with dcgm-exporter's readings put on the GPU Pods when
    /// Prometheus is in use and a Pod on the node has a GPU (spec §6.5).
    async fn gpu_source(
        &self,
        id: &ClusterId,
        api: Option<PrometheusApi>,
        pods: &mut [PodUsage],
    ) -> GpuSource {
        if !pods.iter().any(|pod| pod.gpu.is_some()) {
            return GpuSource::NoGpuPods;
        }
        let Some(api) = api else {
            return GpuSource::NoPrometheus;
        };
        match self.dcgm_samples(id, &api).await {
            Ok(samples) => {
                dcgm::apply(pods, &dcgm::readings(&samples));
                GpuSource::Dcgm
            }
            Err(err) => GpuSource::DcgmFailed {
                message: err.message,
            },
        }
    }

    /// Every dcgm-exporter series Prometheus has now, through the provider's transport, with
    /// the cluster label and tenant every other query uses.
    async fn dcgm_samples(&self, id: &ClusterId, api: &PrometheusApi) -> CoreResult<Vec<Sample>> {
        let client = self.cluster_client(id)?;
        let remote;
        let transport = match api {
            PrometheusApi::ServiceProxy(endpoint) => Transport::ServiceProxy {
                client: &client,
                endpoint,
            },
            PrometheusApi::Remote(endpoint) => {
                remote = self.remote(id, endpoint).await?;
                Transport::Remote(&remote)
            }
        };
        let limit = self.metrics().limits().query;
        transport
            .query_instant(&dcgm_query(transport.matcher()), limit)
            .await
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const SUMMARY: &[u8] = include_bytes!("testdata/node-pods-summary.json");
    const MIB: f64 = 1_048_576.0;

    fn at(text: &str) -> Option<Timestamp> {
        text.parse().ok()
    }

    fn pod(namespace: &str, name: &str, uid: &str, annotations: Value, resources: Value) -> Value {
        json!({
            "metadata": { "namespace": namespace, "name": name, "uid": uid, "annotations": annotations },
            "spec": { "nodeName": "n1", "containers": [{ "name": "c", "resources": resources }] },
        })
    }

    fn list(items: Vec<Value>) -> Value {
        json!({ "items": items })
    }

    #[test]
    fn a_summary_gives_each_pod_with_a_uid_and_leaves_missing_fields_empty() {
        let stats = parse_pod_stats(SUMMARY).unwrap();
        assert_eq!(
            stats,
            [
                PodStats {
                    uid: "uid-web-0".into(),
                    cpu_cores: Some(0.25),
                    memory_bytes: Some(128.0 * MIB),
                    disk_bytes: Some(20.0 * MIB),
                    time: at("2026-12-04T10:00:05Z"),
                },
                PodStats {
                    uid: "3c1d066dcbd3f9058c64129a566af2be".into(),
                    cpu_cores: Some(1.5),
                    memory_bytes: Some(512.0 * MIB),
                    disk_bytes: Some(4096.0),
                    time: at("2026-12-04T10:00:02Z"),
                },
                PodStats {
                    uid: "uid-half".into(),
                    cpu_cores: None,
                    memory_bytes: None,
                    disk_bytes: None,
                    time: at("2026-12-04T09:59:00Z"),
                },
            ]
        );
    }

    #[test]
    fn a_body_that_is_no_summary_is_unusable_but_a_summary_without_pods_is_empty() {
        for body in ["not json", "", "[]", "42"] {
            assert!(parse_pod_stats(body.as_bytes()).is_none(), "{body}");
        }
        for body in ["{}", r#"{"pods":null}"#, r#"{"pods":[]}"#] {
            assert_eq!(parse_pod_stats(body.as_bytes()), Some(Vec::new()), "{body}");
        }
    }

    #[test]
    fn pods_join_the_summary_by_uid_and_a_static_pod_by_its_mirror_hash() {
        let on_node = listed(&list(vec![
            pod(
                "shop",
                "web-0",
                "uid-web-0",
                json!({}),
                json!({
                    "requests": { "cpu": "500m", "memory": "64Mi" },
                    "limits": { "memory": "256Mi", "ephemeral-storage": "1Gi" },
                }),
            ),
            pod(
                "kube-system",
                "kube-apiserver-n1",
                "5e50ea26-f68c-49d3-a82b-4021e2b6956b",
                json!({ "kubernetes.io/config.mirror": "3c1d066dcbd3f9058c64129a566af2be" }),
                json!({ "requests": { "cpu": "250m" } }),
            ),
        ]));
        let stats = parse_pod_stats(SUMMARY).unwrap();
        let pods = assemble(on_node, Measured::Kubelet(&stats));
        assert_eq!(pods[0].name, "kube-apiserver-n1");
        assert_eq!(pods[0].uid, "5e50ea26-f68c-49d3-a82b-4021e2b6956b");
        assert_eq!(
            pods[0].cpu,
            UsageAmount {
                used: Some(1.5),
                request: Some(0.25),
                limit: None
            }
        );
        assert_eq!(
            pods[1].cpu,
            UsageAmount {
                used: Some(0.25),
                request: Some(0.5),
                limit: None
            }
        );
        assert_eq!(
            pods[1].memory,
            UsageAmount {
                used: Some(128.0 * MIB),
                request: Some(64.0 * MIB),
                limit: Some(256.0 * MIB),
            }
        );
        assert_eq!(
            pods[1].disk,
            UsageAmount {
                used: Some(20.0 * MIB),
                request: None,
                limit: Some(1024.0 * MIB)
            }
        );
        assert_eq!(pods[1].gpu, None);
    }

    #[test]
    fn a_pod_recreated_under_the_same_name_gets_none_of_the_old_numbers() {
        let on_node = listed(&list(vec![pod(
            "shop",
            "web-0",
            "uid-new",
            json!({}),
            json!({}),
        )]));
        let stats = parse_pod_stats(SUMMARY).unwrap();
        let pods = assemble(on_node, Measured::Kubelet(&stats));
        assert_eq!(pods[0].uid, "uid-new");
        assert_eq!(pods[0].cpu, UsageAmount::default());
        assert_eq!(pods[0].disk, UsageAmount::default());
    }

    #[test]
    fn metrics_server_numbers_join_by_namespace_and_name_without_disk() {
        let on_node = listed(&list(vec![pod(
            "shop",
            "web-0",
            "uid-web-0",
            json!({}),
            json!({}),
        )]));
        let items = [
            UsageItem {
                namespace: Some("shop".into()),
                name: "web-0".into(),
                cpu_cores: 0.5,
                memory_bytes: 1024.0,
            },
            UsageItem {
                namespace: Some("other".into()),
                name: "web-0".into(),
                cpu_cores: 9.0,
                memory_bytes: 9.0,
            },
        ];
        let pods = assemble(on_node, Measured::MetricsServer(&items));
        assert_eq!(pods[0].cpu.used, Some(0.5));
        assert_eq!(pods[0].memory.used, Some(1024.0));
        assert_eq!(pods[0].disk.used, None);
    }

    #[test]
    fn list_items_without_names_or_uid_are_left_out_and_gpu_pods_show_their_allocation() {
        let on_node = listed(&list(vec![
            json!({ "metadata": { "namespace": "a", "name": "no-uid" } }),
            json!({ "metadata": { "name": "no-namespace", "uid": "u" } }),
            pod(
                "ml",
                "train",
                "uid-train",
                json!({}),
                json!({ "limits": { "nvidia.com/gpu": "2" } }),
            ),
        ]));
        assert_eq!(on_node.len(), 1);
        let pods = assemble(on_node, Measured::Nothing);
        assert_eq!(
            pods[0].gpu,
            Some(GpuUsage {
                allocated: 2.0,
                resource: "nvidia.com/gpu".into(),
                utilization: None,
                memory_bytes: None,
            })
        );
        assert_eq!(pods[0].cpu, UsageAmount::default());
    }

    #[test]
    fn a_failed_answer_keeps_the_servers_words() {
        assert_eq!(
            status_message(
                500,
                br#"{"kind":"Status","message":"error trying to reach service: dial tcp: i/o timeout"}"#
            ),
            "error trying to reach service: dial tcp: i/o timeout"
        );
        assert_eq!(status_message(502, b"  bad gateway \n"), "bad gateway");
        assert_eq!(status_message(500, b""), "HTTP 500");
    }

    #[test]
    fn the_answer_names_its_fields_and_kinds_in_camel_case() {
        let usage = NodePodsUsage {
            timestamp: "2026-12-04T10:00:00Z".into(),
            state: NodePodsState::Ready,
            summary: KubeletSummary::Failed {
                message: "m".into(),
            },
            cpu_memory_from: CpuMemorySource::MetricsServerFailed {
                message: "x".into(),
            },
            gpu_from: GpuSource::DcgmFailed {
                message: "q".into(),
            },
            pods: vec![PodUsage {
                namespace: "ml".into(),
                name: "train".into(),
                uid: "u".into(),
                cpu: UsageAmount::default(),
                memory: UsageAmount::default(),
                disk: UsageAmount::default(),
                gpu: Some(GpuUsage {
                    allocated: 1.0,
                    resource: "nvidia.com/gpu".into(),
                    utilization: None,
                    memory_bytes: None,
                }),
            }],
        };
        let wire = serde_json::to_value(&usage).unwrap();
        assert_eq!(wire["state"], "ready");
        assert_eq!(wire["summary"], json!({ "kind": "failed", "message": "m" }));
        assert_eq!(
            wire["cpuMemoryFrom"],
            json!({ "kind": "metricsServerFailed", "message": "x" })
        );
        assert_eq!(
            wire["gpuFrom"],
            json!({ "kind": "dcgmFailed", "message": "q" })
        );
        assert_eq!(wire["pods"][0]["gpu"]["memoryBytes"], Value::Null);
        assert_eq!(
            wire["pods"][0]["cpu"],
            json!({ "used": null, "request": null, "limit": null })
        );
        assert_eq!(
            serde_json::to_value(NodePodsState::MetricsOff).unwrap(),
            "metricsOff"
        );
        assert_eq!(
            serde_json::to_value(KubeletSummary::Ok).unwrap(),
            json!({ "kind": "ok" })
        );
    }
}

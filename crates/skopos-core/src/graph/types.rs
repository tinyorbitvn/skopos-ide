//! What the graph sends to the interface (spec E §4.3 to §4.5, O §4.2).

use serde::Serialize;
use ts_rs::TS;

/// How a node is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum GraphStatus {
    Nominal,
    Warning,
    Critical,
    Neutral,
}

/// What an edge means. It points from the first object named to the second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum GraphRel {
    Owns,
    Selects,
    Routes,
    Mounts,
    Env,
    RunsAs,
    Claims,
    Class,
    Binds,
    Grants,
    Manages,
    Project,
    /// A claim's volume (map layouts spec §4.2).
    Volume,
    /// An autoscaler's target.
    Scales,
    /// An Ingress's or Gateway's certificate Secret.
    Tls,
    /// A class's controller Service (map layouts spec §4.3).
    Controller,
}

/// An object, a referenced object that does not exist, or a load balancer address. `id` is
/// `‹Kind›/‹namespace›/‹name›`, with an empty namespace for cluster-scoped objects. `kind` is the
/// Kubernetes kind, or `LoadBalancer`. `created` is the `creationTimestamp`. `facts` are
/// `[label, value]` pairs in the order spec E §4.6 gives. Fields carry no doc comments, so the
/// generated type stays on one line.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct GraphNode {
    pub id: String,
    pub kind: String,
    pub group: String,
    pub plural: String,
    pub namespace: String,
    pub name: String,
    pub created: Option<String>,
    pub status: GraphStatus,
    pub status_text: Option<String>,
    pub facts: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, TS)]
#[ts(export)]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
    pub rel: GraphRel,
}

/// What a namespace is to the map (map layouts spec §4.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum NamespaceRole {
    Application,
    Platform,
}

/// Why a namespace is platform: the cluster's settings, the built-in list, or a class
/// controller it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum PlatformBy {
    Setting,
    BuiltIn,
    Controller,
}

/// A namespace that holds a node (map layouts spec §4.4). `deployedBy` holds the ids of the
/// Application nodes whose in-cluster destination it is, sorted. Fields carry no doc
/// comments, so the generated type stays on one line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct GraphNamespace {
    pub namespace: String,
    pub nodes: u32,
    pub role: NamespaceRole,
    pub platform_by: Option<PlatformBy>,
    pub deployed_by: Vec<String>,
}

/// What a subscriber receives. A snapshot replaces everything it holds: `namespaces` gives every
/// namespace of the whole graph that holds a node, by name, with its role, and `missing` the plurals of the
/// kinds that could not be listed. A failure is the subscription's last event.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum GraphEvent {
    Snapshot {
        nodes: Vec<GraphNode>,
        edges: Vec<GraphEdge>,
        namespaces: Vec<GraphNamespace>,
        missing: Vec<String>,
        #[serde(rename = "gatewayApi")]
        gateway_api: bool,
    },
    Failure {
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn events_serialize_as_the_interface_reads_them() {
        let event = GraphEvent::Snapshot {
            nodes: vec![GraphNode {
                id: "Pod/a/web".into(),
                kind: "Pod".into(),
                group: String::new(),
                plural: "pods".into(),
                namespace: "a".into(),
                name: "web".into(),
                created: None,
                status: GraphStatus::Nominal,
                status_text: Some("Running".into()),
                facts: vec![("Ready".into(), "1/1".into())],
            }],
            edges: vec![GraphEdge {
                from: "Pod/a/web".into(),
                to: "ServiceAccount/a/web".into(),
                rel: GraphRel::RunsAs,
            }],
            namespaces: vec![GraphNamespace {
                namespace: "a".into(),
                nodes: 1,
                role: NamespaceRole::Platform,
                platform_by: Some(PlatformBy::BuiltIn),
                deployed_by: vec!["Application/argocd/a".into()],
            }],
            missing: vec!["secrets".into()],
            gateway_api: true,
        };
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            json!({
                "type": "snapshot",
                "nodes": [{
                    "id": "Pod/a/web", "kind": "Pod", "group": "", "plural": "pods",
                    "namespace": "a", "name": "web", "created": null, "status": "nominal",
                    "statusText": "Running", "facts": [["Ready", "1/1"]],
                }],
                "edges": [{ "from": "Pod/a/web", "to": "ServiceAccount/a/web", "rel": "runsAs" }],
                "namespaces": [{ "namespace": "a", "nodes": 1, "role": "platform", "platformBy": "builtIn", "deployedBy": ["Application/argocd/a"] }],
                "missing": ["secrets"],
                "gatewayApi": true,
            })
        );
        assert_eq!(
            serde_json::to_value(GraphEvent::Failure {
                message: "m".into()
            })
            .unwrap(),
            json!({ "type": "failure", "message": "m" })
        );
    }

    #[test]
    fn access_relations_serialize_as_the_interface_reads_them() {
        assert_eq!(
            serde_json::to_value([GraphRel::Binds, GraphRel::Grants]).unwrap(),
            json!(["binds", "grants"])
        );
    }

    #[test]
    fn argo_cd_relations_serialize_as_the_interface_reads_them() {
        assert_eq!(
            serde_json::to_value([GraphRel::Manages, GraphRel::Project]).unwrap(),
            json!(["manages", "project"])
        );
    }

    #[test]
    fn map_layout_relations_serialize_as_the_interface_reads_them() {
        assert_eq!(
            serde_json::to_value([
                GraphRel::Volume,
                GraphRel::Scales,
                GraphRel::Tls,
                GraphRel::Controller
            ])
            .unwrap(),
            json!(["volume", "scales", "tls", "controller"])
        );
    }
}

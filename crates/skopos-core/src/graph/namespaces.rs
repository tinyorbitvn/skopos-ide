//! What each namespace is to the resource map (map layouts spec §4.4, §4.5): its node count,
//! whether it is platform or application and why, and the Applications that deploy into it.

use std::collections::{BTreeMap, BTreeSet};

use super::build::Store;
use super::classes::ClassController;
use super::kinds::Kind;
use super::types::{GraphNamespace, GraphNode, NamespaceRole, PlatformBy};

/// Namespaces that are platform wherever they are found, besides any `kube-` one (§4.5).
const BUILT_IN: [&str; 16] = [
    "cert-manager",
    "monitoring",
    "observability",
    "argocd",
    "flux-system",
    "ingress-nginx",
    "istio-system",
    "linkerd",
    "calico-system",
    "tigera-operator",
    "metallb-system",
    "local-path-storage",
    "gatekeeper-system",
    "kyverno",
    "external-dns",
    "velero",
];

/// The first rule of §4.5 that applies, else application.
pub(super) fn role_of(
    namespace: &str,
    controller_namespaces: &BTreeSet<String>,
) -> (NamespaceRole, Option<PlatformBy>) {
    if namespace.starts_with("kube-") || BUILT_IN.contains(&namespace) {
        return (NamespaceRole::Platform, Some(PlatformBy::BuiltIn));
    }
    if controller_namespaces.contains(namespace) {
        return (NamespaceRole::Platform, Some(PlatformBy::Controller));
    }
    (NamespaceRole::Application, None)
}

/// One record per namespace that holds a node, by name.
pub(super) fn namespace_records(
    store: &Store,
    nodes: &BTreeMap<String, GraphNode>,
    controllers: &[ClassController],
) -> Vec<GraphNamespace> {
    // A controller next to an Ingress or Gateway of its own class leaves its namespace alone.
    let controller_namespaces: BTreeSet<String> = controllers
        .iter()
        .filter(|c| !c.entry_namespaces.contains(&c.service_namespace))
        .map(|c| c.service_namespace.clone())
        .collect();
    let mut counts: BTreeMap<&str, u32> = BTreeMap::new();
    for node in nodes.values().filter(|node| !node.namespace.is_empty()) {
        *counts.entry(node.namespace.as_str()).or_default() += 1;
    }
    let mut deployed: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for application in store.items(Kind::Application) {
        let id = application.id();
        if let (Some(namespace), true) = (&application.destination, nodes.contains_key(&id)) {
            deployed.entry(namespace.as_str()).or_default().push(id);
        }
    }
    counts
        .into_iter()
        .map(|(namespace, count)| {
            let (role, platform_by) = role_of(namespace, &controller_namespaces);
            let mut deployed_by = deployed.remove(namespace).unwrap_or_default();
            deployed_by.sort();
            GraphNamespace {
                namespace: namespace.to_owned(),
                nodes: count,
                role,
                platform_by,
                deployed_by,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::graph::types::{NamespaceRole, PlatformBy};

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn the_platform_rule_takes_built_ins_then_controllers() {
        let controllers = set(&["edge"]);
        let role = |name: &str| role_of(name, &controllers);
        assert_eq!(
            role("kube-flannel"),
            (NamespaceRole::Platform, Some(PlatformBy::BuiltIn))
        );
        assert_eq!(
            role("kube-system"),
            (NamespaceRole::Platform, Some(PlatformBy::BuiltIn))
        );
        assert_eq!(
            role("local-path-storage"),
            (NamespaceRole::Platform, Some(PlatformBy::BuiltIn))
        );
        assert_eq!(
            role("edge"),
            (NamespaceRole::Platform, Some(PlatformBy::Controller))
        );
        assert_eq!(role("shop"), (NamespaceRole::Application, None));
        assert_eq!(
            role("kube"),
            (NamespaceRole::Application, None),
            "only the kube- prefix"
        );
    }
}

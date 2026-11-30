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

/// The cluster's own lists (§4.6). A name in `application` wins over the same name in
/// `platform`; a name that matches no namespace changes nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NamespaceOverrides {
    pub platform: BTreeSet<String>,
    pub application: BTreeSet<String>,
}

impl NamespaceOverrides {
    /// The two lists of the cluster's settings, without blank entries.
    pub(crate) fn from_settings(settings: &crate::prefs::ClusterSettings) -> Self {
        let clean = |names: &[String]| {
            names
                .iter()
                .map(|n| n.trim().to_owned())
                .filter(|n| !n.is_empty())
                .collect()
        };
        Self {
            platform: clean(&settings.platform_namespaces),
            application: clean(&settings.application_namespaces),
        }
    }
}

/// The first rule of §4.5 that applies, else application.
pub(super) fn role_of(
    namespace: &str,
    overrides: &NamespaceOverrides,
    controller_namespaces: &BTreeSet<String>,
) -> (NamespaceRole, Option<PlatformBy>) {
    if overrides.application.contains(namespace) {
        return (NamespaceRole::Application, None);
    }
    if overrides.platform.contains(namespace) {
        return (NamespaceRole::Platform, Some(PlatformBy::Setting));
    }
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
    overrides: &NamespaceOverrides,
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
            let (role, platform_by) = role_of(namespace, overrides, &controller_namespaces);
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
    fn overrides_come_from_the_cluster_settings() {
        let settings = crate::prefs::ClusterSettings {
            platform_namespaces: vec!["tools".into(), " ".into()],
            application_namespaces: vec!["kube-flannel".into()],
            ..Default::default()
        };
        let overrides = NamespaceOverrides::from_settings(&settings);
        assert_eq!(overrides.platform, set(&["tools"]));
        assert_eq!(overrides.application, set(&["kube-flannel"]));
    }

    #[test]
    fn the_platform_rule_takes_settings_then_built_ins_then_controllers() {
        let overrides = NamespaceOverrides {
            platform: set(&["tools", "both", "nowhere"]),
            application: set(&["kube-flannel", "both"]),
        };
        let controllers = set(&["edge"]);
        let role = |name: &str| role_of(name, &overrides, &controllers);
        assert_eq!(
            role("tools"),
            (NamespaceRole::Platform, Some(PlatformBy::Setting))
        );
        assert_eq!(
            role("both"),
            (NamespaceRole::Application, None),
            "application wins"
        );
        assert_eq!(role("kube-flannel"), (NamespaceRole::Application, None));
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

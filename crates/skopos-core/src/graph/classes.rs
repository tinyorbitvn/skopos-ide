//! The Service each IngressClass's and GatewayClass's controller runs behind (map layouts
//! spec §4.3). A class names its controller only by a string, so it is placed by address: the
//! one LoadBalancer Service that holds an address its Ingresses or Gateways report.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::build::Store;
use super::kinds::Kind;
use super::types::{GraphEdge, GraphRel};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClassController {
    pub class: String,
    pub service: String,
    pub service_namespace: String,
    /// The namespaces of the class's Ingresses and Gateways.
    pub entry_namespaces: BTreeSet<String>,
}

pub(crate) fn class_controllers(
    store: &Store,
    edges: &BTreeSet<GraphEdge>,
) -> Vec<ClassController> {
    let entries: HashMap<String, (&str, &[String])> = store
        .items(Kind::Ingress)
        .chain(store.items(Kind::Gateway))
        .map(|item| {
            (
                item.id(),
                (item.namespace.as_str(), item.addresses.as_slice()),
            )
        })
        .collect();
    let mut classes: BTreeMap<&str, (BTreeSet<&str>, BTreeSet<String>)> = BTreeMap::new();
    for edge in edges.iter().filter(|e| e.rel == GraphRel::Class) {
        let class_kind = edge.to.split('/').next().unwrap_or_default();
        if class_kind != Kind::IngressClass.name() && class_kind != Kind::GatewayClass.name() {
            continue;
        }
        let Some((namespace, addresses)) = entries.get(&edge.from) else {
            continue;
        };
        let (found, namespaces) = classes.entry(edge.to.as_str()).or_default();
        found.extend(addresses.iter().map(String::as_str));
        namespaces.insert((*namespace).to_owned());
    }
    let balancers: Vec<_> = store
        .items(Kind::Service)
        .filter(|service| !service.addresses.is_empty())
        .collect();
    classes
        .into_iter()
        .filter_map(|(class, (addresses, entry_namespaces))| {
            let mut matches = balancers
                .iter()
                .filter(|s| s.addresses.iter().any(|a| addresses.contains(a.as_str())));
            let service = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            Some(ClassController {
                class: class.to_owned(),
                service: service.id(),
                service_namespace: service.namespace.clone(),
                entry_namespaces,
            })
        })
        .collect()
}

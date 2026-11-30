//! The whole graph from what the store holds (spec E §4.4 to §4.6, O §4.3), and one
//! subscription's view of it (E §4.7, O §4.5).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::classes::class_controllers;
use super::extract::{extract, node_id, Item, Netpol, Target};
use super::kinds::Kind;
use super::namespaces::{namespace_records, NamespaceOverrides};
use super::types::{GraphEdge, GraphEvent, GraphNamespace, GraphNode, GraphRel, GraphStatus};
use crate::netpol::{Index, PolicySource};
use crate::resources::{WatchEvent, WatchStatus};

const LOAD_BALANCER: &str = "LoadBalancer";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    /// Its first list has not finished.
    Waiting,
    Listed,
    /// Forbidden, or no longer served, with why (network policies spec §3.2).
    Missing(String),
}

/// Why a kind cannot be listed: the watch hub's message, else what its status says.
fn missing_reason(status: WatchStatus, message: Option<String>) -> String {
    message
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| {
            if status == WatchStatus::Forbidden {
                "listing is forbidden".to_owned()
            } else {
                "the cluster no longer serves it".to_owned()
            }
        })
}

struct KindState {
    phase: Phase,
    /// Keyed by namespace and name.
    objects: HashMap<(String, String), Item>,
}

/// What the graph has read of each kind it reads.
pub(crate) struct Store {
    kinds: BTreeMap<Kind, KindState>,
}

fn key(item: &Item) -> (String, String) {
    (item.namespace.clone(), item.name.clone())
}

impl Store {
    /// `kinds` are the kinds the cluster serves. The others are never read.
    pub(crate) fn new(kinds: &[Kind]) -> Self {
        let kinds = kinds
            .iter()
            .map(|kind| {
                let state = KindState {
                    phase: Phase::Waiting,
                    objects: HashMap::new(),
                };
                (*kind, state)
            })
            .collect();
        Self { kinds }
    }

    /// Every kind has finished its first list, or cannot be listed (spec E §4.3).
    pub(crate) fn ready(&self) -> bool {
        self.kinds
            .values()
            .all(|state| state.phase != Phase::Waiting)
    }

    pub(crate) fn apply(&mut self, kind: Kind, event: WatchEvent) {
        let Some(state) = self.kinds.get_mut(&kind) else {
            return;
        };
        match event {
            // Only the forwarder to the webview cuts a snapshot, so none arrives here.
            WatchEvent::SnapshotPart { .. } => {}
            WatchEvent::Snapshot { items } => {
                state.objects = items
                    .iter()
                    .filter_map(|row| extract(kind, &row.to_value()))
                    .map(|item| (key(&item), item))
                    .collect();
                state.phase = Phase::Listed;
            }
            WatchEvent::Batch { upserts, deletes } => {
                for row in &upserts {
                    if let Some(item) = extract(kind, &row.to_value()) {
                        state.objects.insert(key(&item), item);
                    }
                }
                for deleted in deletes {
                    let namespace = if kind.namespaced() {
                        deleted.namespace.unwrap_or_default()
                    } else {
                        String::new()
                    };
                    state.objects.remove(&(namespace, deleted.name));
                }
            }
            // Both are final: the hub sends nothing more for this kind.
            WatchEvent::Status {
                status: status @ (WatchStatus::Forbidden | WatchStatus::NotServed),
                message,
            } => {
                state.objects.clear();
                state.phase = Phase::Missing(missing_reason(status, message));
            }
            WatchEvent::Status { .. } => {}
        }
    }

    pub(crate) fn items(&self, kind: Kind) -> impl Iterator<Item = &Item> {
        self.kinds
            .get(&kind)
            .into_iter()
            .flat_map(|state| state.objects.values())
    }

    fn get(&self, target: &Target) -> Option<&Item> {
        self.kinds
            .get(&target.kind)?
            .objects
            .get(&(target.namespace.clone(), target.name.clone()))
    }

    /// Listed. A kind that is forbidden, gone or not served is not.
    pub(crate) fn listable(&self, kind: Kind) -> bool {
        self.kinds
            .get(&kind)
            .is_some_and(|state| state.phase == Phase::Listed)
    }

    /// Whether the store was made with `kind`: the cluster serves it, though it may be
    /// forbidden.
    pub(crate) fn serves(&self, kind: Kind) -> bool {
        self.kinds.contains_key(&kind)
    }

    /// The plurals of the kinds that could not be listed, by name.
    pub(crate) fn missing(&self) -> Vec<String> {
        self.missing_reasons()
            .into_iter()
            .map(|(kind, _)| kind.plural().to_owned())
            .collect()
    }

    /// The kinds that could not be listed, by plural, each with why (network policies spec
    /// §3.2).
    pub(crate) fn missing_reasons(&self) -> Vec<(Kind, String)> {
        let mut missing: Vec<(Kind, String)> = self
            .kinds
            .iter()
            .filter_map(|(kind, state)| match &state.phase {
                Phase::Missing(reason) => Some((*kind, reason.clone())),
                _ => None,
            })
            .collect();
        missing.sort_by_key(|(kind, _)| kind.plural());
        missing
    }

    /// Spec E §4.3: any of the three Gateway API kinds is served at `v1`.
    fn gateway_api(&self) -> bool {
        self.kinds.keys().any(|kind| kind.is_gateway_api())
    }
}

/// The whole graph, as the builder publishes it. Nodes are sorted by id, edges by
/// (from, to, rel).
#[derive(Debug, Clone)]
pub(crate) struct Built {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub namespaces: Vec<GraphNamespace>,
    pub missing: Vec<String>,
    pub gateway_api: bool,
    /// Which published graph this is: set by `Graph::publish`, `0` until then. Subscribers
    /// compare it instead of the graphs.
    pub generation: u64,
}

/// Two builds are equal when they hold the same graph. `generation` says when a build was
/// published, not what it holds, so it is left out: a rebuild that changed nothing must
/// still compare equal to the last one.
impl PartialEq for Built {
    fn eq(&self, other: &Self) -> bool {
        self.nodes == other.nodes
            && self.edges == other.edges
            && self.namespaces == other.namespaces
            && self.missing == other.missing
            && self.gateway_api == other.gateway_api
    }
}

fn edge(from: &str, to: &str, rel: GraphRel) -> GraphEdge {
    GraphEdge {
        from: from.to_owned(),
        to: to.to_owned(),
        rel,
    }
}

fn node_of(item: &Item) -> GraphNode {
    GraphNode {
        id: item.id(),
        kind: item.kind.name().to_owned(),
        group: item.kind.group().to_owned(),
        plural: item.kind.plural().to_owned(),
        namespace: item.namespace.clone(),
        name: item.name.clone(),
        created: item.created.clone(),
        status: item.status,
        status_text: item.status_text.clone(),
        facts: item.facts.clone(),
    }
}

/// A referenced object that does not exist (spec E §4.4). "Not found" only when its kind is
/// listed, since otherwise the graph cannot tell.
fn absent(target: &Target, listable: bool) -> GraphNode {
    let (status, status_text) = if listable {
        (GraphStatus::Critical, Some("Not found".to_owned()))
    } else {
        (GraphStatus::Neutral, None)
    };
    GraphNode {
        id: target.id(),
        kind: target.kind.name().to_owned(),
        group: target.kind.group().to_owned(),
        plural: target.kind.plural().to_owned(),
        namespace: target.namespace.clone(),
        name: target.name.clone(),
        created: None,
        status,
        status_text,
        facts: Vec::new(),
    }
}

fn load_balancer(address: &str) -> GraphNode {
    GraphNode {
        id: node_id(LOAD_BALANCER, "", address),
        kind: LOAD_BALANCER.to_owned(),
        group: String::new(),
        plural: String::new(),
        namespace: String::new(),
        name: address.to_owned(),
        created: None,
        status: GraphStatus::Neutral,
        status_text: None,
        facts: vec![("Address".to_owned(), address.to_owned())],
    }
}

/// Adds the node of the object `target` names, unless there is one: the object, which joins
/// `reached`, or a node for its absence (spec E §4.4). Returns the node's id.
fn reach<'a>(
    store: &'a Store,
    target: &Target,
    nodes: &mut BTreeMap<String, GraphNode>,
    reached: &mut Vec<&'a Item>,
) -> String {
    let id = target.id();
    if !nodes.contains_key(&id) {
        let node = match store.get(target) {
            Some(found) => {
                reached.push(found);
                node_of(found)
            }
            None => absent(target, store.listable(target.kind)),
        };
        nodes.insert(id.clone(), node);
    }
    id
}

/// The graph kind of a parsed policy.
fn policy_kind(source: PolicySource) -> Kind {
    match source {
        PolicySource::Kubernetes => Kind::NetworkPolicy,
        PolicySource::Cilium => Kind::CiliumNetworkPolicy,
        PolicySource::CiliumClusterwide => Kind::CiliumClusterwideNetworkPolicy,
    }
}

/// Network policies spec §3.3: a `selects` edge from each policy to each Pod a rule of it
/// selects, through one `netpol::Index` built from the store's Pods, Namespaces and policies.
/// A policy that selects no Pod is flagged while Pods are listed, but never a host policy,
/// which selects none by design.
fn policy_edges(
    store: &Store,
    nodes: &mut BTreeMap<String, GraphNode>,
    edges: &mut BTreeSet<GraphEdge>,
    pods_listable: bool,
) {
    let policies: Vec<_> = Kind::ALL
        .into_iter()
        .filter(|kind| kind.is_policy())
        .flat_map(|kind| store.items(kind))
        .filter_map(|item| match &item.netpol {
            Netpol::Policy(policy) => Some(policy.clone()),
            _ => None,
        })
        .collect();
    if policies.is_empty() {
        return;
    }
    let pods = store
        .items(Kind::Pod)
        .filter_map(|item| match &item.netpol {
            Netpol::Pod(pod) => Some(pod.clone()),
            _ => None,
        })
        .collect();
    let namespaces = store
        .items(Kind::Namespace)
        .filter_map(|item| match &item.netpol {
            Netpol::Namespace(namespace) => Some(namespace.clone()),
            _ => None,
        })
        .collect();
    let index = Index::new(policies, pods, namespaces);
    for (at, policy) in index.policies().iter().enumerate() {
        let id = node_id(
            policy_kind(policy.id.source).name(),
            &policy.id.namespace,
            &policy.id.name,
        );
        let selected = index.selected_pods(at);
        for pod in selected.iter().filter_map(|pod| index.pods().get(*pod)) {
            let pod = node_id(Kind::Pod.name(), &pod.namespace, &pod.name);
            if nodes.contains_key(&pod) {
                edges.insert(edge(&id, &pod, GraphRel::Selects));
            }
        }
        if selected.is_empty() && pods_listable && !policy.is_host() {
            if let Some(node) = nodes.get_mut(&id) {
                node.status = GraphStatus::Warning;
                node.status_text = Some("Selects no Pods".to_owned());
            }
        }
    }
}

/// Spec E §4.5 and map layouts spec §4.2: an object's references become edges, adding the
/// nodes they reach. A link of an Application, or a claim's volume, to a kind the cluster does
/// not serve is not drawn: nothing says the object exists. A StorageClass or IngressClass that
/// is not in the store is not drawn either: Kubernetes allows a class name with no object (a
/// static volume's class, the legacy Ingress annotation), so its absence is no fault.
fn follow<'a>(
    store: &'a Store,
    item: &Item,
    nodes: &mut BTreeMap<String, GraphNode>,
    edges: &mut BTreeSet<GraphEdge>,
    reached: &mut Vec<&'a Item>,
) {
    let id = item.id();
    for reference in &item.refs {
        let target = &reference.target;
        let optional = matches!(
            reference.rel,
            GraphRel::Manages | GraphRel::Project | GraphRel::Volume
        );
        if optional && !store.serves(target.kind) {
            continue;
        }
        let class_object = matches!(target.kind, Kind::StorageClass | Kind::IngressClass);
        if class_object && store.get(target).is_none() {
            continue;
        }
        let other = reach(store, target, nodes, reached);
        let (from, to) = if reference.inbound {
            (&other, &id)
        } else {
            (&id, &other)
        };
        edges.insert(edge(from, to, reference.rel));
    }
}

/// The whole graph (spec E §4.4 to §4.6, O §4.3), with the policies' `selects` edges and an
/// Application's `manages` and `project` edges (network policies spec §3.3).
pub(crate) fn build(store: &Store, overrides: &NamespaceOverrides) -> Built {
    let mut pods_by_namespace: HashMap<&str, Vec<&Item>> = HashMap::new();
    let mut pod_owners = HashSet::new();
    for pod in store.items(Kind::Pod) {
        pods_by_namespace
            .entry(pod.namespace.as_str())
            .or_default()
            .push(pod);
        if let Some((kind, name)) = &pod.owner {
            pod_owners.insert(node_id(kind, &pod.namespace, name));
        }
    }

    // Every object of a kind that is always shown, but a ReplicaSet scaled to zero that owns no
    // Pod, so a Deployment's old revisions do not crowd the map. Bindings and roles are shown
    // only on a ServiceAccount's access chain (spec O §4.3). Namespaces are read for their
    // labels and are never nodes.
    let mut nodes: BTreeMap<String, GraphNode> = BTreeMap::new();
    let mut members: Vec<&Item> = Vec::new();
    let shown = |kind: &Kind| !kind.is_leaf() && !kind.is_access() && *kind != Kind::Namespace;
    for kind in Kind::ALL.into_iter().filter(shown) {
        for item in store.items(kind) {
            let id = item.id();
            if item.scaled_to_zero && !pod_owners.contains(&id) {
                continue;
            }
            // Map layouts spec §4.1: a bound volume is a node only when its claim is.
            if item.bound_volume {
                continue;
            }
            nodes.insert(id, node_of(item));
            members.push(item);
        }
    }

    let pods_listable = store.listable(Kind::Pod);
    let mut edges = BTreeSet::new();
    // The objects shown because an edge reaches them: ConfigMaps, Secrets, ServiceAccounts and
    // claims, then bindings and roles.
    let mut reached: Vec<&Item> = Vec::new();
    for item in &members {
        let id = item.id();
        if let Some((kind, name)) = &item.owner {
            let owner = node_id(kind, &item.namespace, name);
            if nodes.contains_key(&owner) {
                edges.insert(edge(&owner, &id, GraphRel::Owns));
            }
        }
        if let Some(selector) = &item.selector {
            let mut any_ready = false;
            let pods = pods_by_namespace.get(item.namespace.as_str());
            for pod in pods.into_iter().flatten() {
                if selector.iter().all(|(k, v)| pod.labels.get(k) == Some(v)) {
                    edges.insert(edge(&id, &pod.id(), GraphRel::Selects));
                    any_ready |= pod.ready;
                }
            }
            if !any_ready && pods_listable {
                if let Some(node) = nodes.get_mut(&id) {
                    node.status = GraphStatus::Warning;
                    node.status_text = Some("No ready Pods".to_owned());
                }
            }
        }
        follow(store, item, &mut nodes, &mut edges, &mut reached);
        for address in &item.addresses {
            let balancer = node_id(LOAD_BALANCER, "", address);
            nodes
                .entry(balancer.clone())
                .or_insert_with(|| load_balancer(address));
            edges.insert(edge(&balancer, &id, GraphRel::Routes));
        }
    }
    policy_edges(store, &mut nodes, &mut edges, pods_listable);

    // Map layouts spec §4.2: a claim shown because a Pod claims it brings its volume, and a
    // volume its class. `reached` grows while this runs.
    let mut next = 0;
    while next < reached.len() {
        let item = reached[next];
        if matches!(
            item.kind,
            Kind::PersistentVolumeClaim | Kind::PersistentVolume
        ) {
            follow(store, item, &mut nodes, &mut edges, &mut reached);
        }
        next += 1;
    }

    // Map layouts spec §4.2: an Ingress that names no class takes the one default class.
    let defaults: Vec<&Item> = store
        .items(Kind::IngressClass)
        .filter(|c| c.default_class)
        .collect();
    if let [default] = defaults.as_slice() {
        for ingress in store.items(Kind::Ingress) {
            if !ingress.refs.iter().any(|r| r.rel == GraphRel::Class) {
                edges.insert(edge(&ingress.id(), &default.id(), GraphRel::Class));
            }
        }
    }
    let controllers = class_controllers(store, &edges);
    for controller in &controllers {
        edges.insert(edge(
            &controller.class,
            &controller.service,
            GraphRel::Controller,
        ));
    }

    // Spec O §4.3: after every other kind, so the ServiceAccount nodes are settled whatever
    // order objects arrive in. A binding of a ServiceAccount node is a node, with `binds` edges
    // to those nodes only, and the role it grants is a node too. RBAC never makes a
    // ServiceAccount a node.
    let bindings = store
        .items(Kind::RoleBinding)
        .chain(store.items(Kind::ClusterRoleBinding));
    for binding in bindings {
        let accounts: Vec<String> = binding
            .refs
            .iter()
            .filter(|r| r.rel == GraphRel::Binds)
            .map(|r| r.target.id())
            .filter(|account| nodes.contains_key(account))
            .collect();
        if accounts.is_empty() {
            continue;
        }
        let id = binding.id();
        nodes.insert(id.clone(), node_of(binding));
        reached.push(binding);
        for account in &accounts {
            edges.insert(edge(&id, account, GraphRel::Binds));
        }
        for grant in binding.refs.iter().filter(|r| r.rel == GraphRel::Grants) {
            let role = reach(store, &grant.target, &mut nodes, &mut reached);
            edges.insert(edge(&id, &role, GraphRel::Grants));
        }
    }

    // Spec E §4.5: any object's owner edge, so a claim a StatefulSet owns shows that too.
    for item in reached {
        if let Some((kind, name)) = &item.owner {
            let owner = node_id(kind, &item.namespace, name);
            if nodes.contains_key(&owner) {
                edges.insert(edge(&owner, &item.id(), GraphRel::Owns));
            }
        }
    }

    let namespaces = namespace_records(store, &nodes, &controllers, overrides);
    Built {
        nodes: nodes.into_values().collect(),
        edges: edges.into_iter().collect(),
        namespaces,
        missing: store.missing(),
        gateway_api: store.gateway_api(),
        generation: 0,
    }
}

/// The ids of the nodes of `kind`.
fn ids_of(built: &Built, kind: Kind) -> HashSet<&str> {
    built
        .nodes
        .iter()
        .filter(|node| node.kind == kind.name())
        .map(|node| node.id.as_str())
        .collect()
}

/// What one subscription sees (spec E §4.7, O §4.5). `None` is the whole graph. Otherwise: the
/// nodes in those namespaces, then, until nothing is added, every node joined to the view by a
/// `routes`, `class` or `volume` edge, every binding of a ServiceAccount in the view and every role of a
/// binding in the view, and the edges between them. A GatewayClass, IngressClass, StorageClass or LoadBalancer is brought
/// in but not expanded from, and so is the Service a class's controller runs behind, so a shared class or address does not pull in the whole cluster.
/// Then, once (network policies spec §3.3, C14), a CiliumClusterwideNetworkPolicy that selects
/// a node in the view, an Application that manages one, and that Application's AppProject and
/// ApplicationSet join. None of them is expanded from.
/// Counts, missing kinds and the Gateway API flag always describe the whole graph.
/// With no namespaces it clones the whole graph; the hub calls it once per generation and shares the result.
pub(crate) fn view(built: &Built, namespaces: Option<&[String]>) -> GraphEvent {
    let (nodes, edges) = match namespaces {
        None => (built.nodes.clone(), built.edges.clone()),
        Some(namespaces) => {
            let mut members: HashSet<&str> = built
                .nodes
                .iter()
                .filter(|node| namespaces.contains(&node.namespace))
                .map(|node| node.id.as_str())
                .collect();
            let joins: Vec<&GraphEdge> = built
                .edges
                .iter()
                .filter(|edge| {
                    matches!(
                        edge.rel,
                        GraphRel::Routes | GraphRel::Class | GraphRel::Volume
                    )
                })
                .collect();
            // A GatewayClass, IngressClass, StorageClass or LoadBalancer joins the view but never
            // widens it: it is shared by every object of the class or behind the address.
            let ends: HashSet<&str> = built
                .nodes
                .iter()
                .filter(|node| {
                    node.kind == LOAD_BALANCER
                        || node.kind == "GatewayClass"
                        || node.kind == Kind::StorageClass.name()
                        || node.kind == Kind::IngressClass.name()
                })
                .map(|node| node.id.as_str())
                .collect();
            // Access joins go one way, as (from, to): a ServiceAccount brings in the bindings
            // that bind it, and a binding the role it grants. A role brings in nothing, and a
            // binding no other ServiceAccount.
            let leads: Vec<(&str, &str)> = built
                .edges
                .iter()
                .filter_map(|edge| match edge.rel {
                    GraphRel::Binds => Some((edge.to.as_str(), edge.from.as_str())),
                    GraphRel::Grants => Some((edge.from.as_str(), edge.to.as_str())),
                    _ => None,
                })
                .collect();
            loop {
                let before = members.len();
                for join in &joins {
                    let (from, to) = (join.from.as_str(), join.to.as_str());
                    if members.contains(from) && !ends.contains(from) {
                        members.insert(to);
                    }
                    if members.contains(to) && !ends.contains(to) {
                        members.insert(from);
                    }
                }
                for (from, to) in &leads {
                    if members.contains(from) {
                        members.insert(to);
                    }
                }
                if members.len() == before {
                    break;
                }
            }
            // Network policies spec §3.3: one pass, whose additions are never expanded from.
            let cluster_policies = ids_of(built, Kind::CiliumClusterwideNetworkPolicy);
            let applications = ids_of(built, Kind::Application);
            let sets = ids_of(built, Kind::ApplicationSet);
            let mut joined: HashSet<&str> = HashSet::new();
            let mut managing: HashSet<&str> = HashSet::new();
            // Map layouts spec §4.7: a class in the view brings in its controller Service,
            // which is not expanded from.
            for edge in &built.edges {
                if edge.rel == GraphRel::Controller && members.contains(edge.from.as_str()) {
                    joined.insert(edge.to.as_str());
                }
            }
            for edge in &built.edges {
                let (from, to) = (edge.from.as_str(), edge.to.as_str());
                if !members.contains(to) {
                    continue;
                }
                match edge.rel {
                    GraphRel::Selects if cluster_policies.contains(from) => {
                        joined.insert(from);
                    }
                    GraphRel::Manages if applications.contains(from) => {
                        joined.insert(from);
                        managing.insert(from);
                    }
                    _ => {}
                }
            }
            for edge in &built.edges {
                let (from, to) = (edge.from.as_str(), edge.to.as_str());
                match edge.rel {
                    GraphRel::Project if managing.contains(from) => {
                        joined.insert(to);
                    }
                    GraphRel::Owns if managing.contains(to) && sets.contains(from) => {
                        joined.insert(from);
                    }
                    _ => {}
                }
            }
            members.extend(joined);
            let nodes = built
                .nodes
                .iter()
                .filter(|node| members.contains(node.id.as_str()))
                .cloned()
                .collect();
            let edges = built
                .edges
                .iter()
                .filter(|e| members.contains(e.from.as_str()) && members.contains(e.to.as_str()))
                .cloned()
                .collect();
            (nodes, edges)
        }
    };
    GraphEvent::Snapshot {
        nodes,
        edges,
        namespaces: built.namespaces.clone(),
        missing: built.missing.clone(),
        gateway_api: built.gateway_api,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use serde_json::{json, Value};

    use std::collections::BTreeSet;

    use super::*;
    use crate::graph::types::{GraphNamespace, NamespaceRole, PlatformBy};
    use crate::resources::{ObjectKey, Row};

    /// The `(namespace, nodes)` pairs of a build.
    fn counts_of(built: &Built) -> Vec<(&str, u32)> {
        built
            .namespaces
            .iter()
            .map(|n| (n.namespace.as_str(), n.nodes))
            .collect()
    }

    fn row(object: &Value) -> Row {
        Row::new(object).unwrap()
    }

    /// A store of `kinds`, where each kind in `forbidden` failed and every other one listed
    /// what `objects` holds of it.
    fn store_of(kinds: &[Kind], forbidden: &[Kind], objects: &[(Kind, Value)]) -> Store {
        let mut store = Store::new(kinds);
        for kind in kinds {
            if forbidden.contains(kind) {
                let status = WatchEvent::Status {
                    status: WatchStatus::Forbidden,
                    message: None,
                };
                store.apply(*kind, status);
                continue;
            }
            let items = objects
                .iter()
                .filter(|(k, _)| k == kind)
                .map(|(_, o)| row(o))
                .collect();
            store.apply(*kind, WatchEvent::Snapshot { items });
        }
        store
    }

    fn built(objects: &[(Kind, Value)]) -> Built {
        build(
            &store_of(&Kind::ALL, &[], objects),
            &NamespaceOverrides::default(),
        )
    }

    fn ids(built: &Built) -> Vec<&str> {
        built.nodes.iter().map(|n| n.id.as_str()).collect()
    }

    fn node<'a>(built: &'a Built, id: &str) -> &'a GraphNode {
        built
            .nodes
            .iter()
            .find(|n| n.id == id)
            .unwrap_or_else(|| panic!("no {id} in {:?}", ids(built)))
    }

    fn has_edge(built: &Built, from: &str, to: &str, rel: GraphRel) -> bool {
        built
            .edges
            .iter()
            .any(|e| e.from == from && e.to == to && e.rel == rel)
    }

    fn meta(namespace: &str, name: &str) -> Value {
        json!({ "name": name, "namespace": namespace })
    }

    fn owned(namespace: &str, name: &str, kind: &str, owner: &str) -> Value {
        json!({
            "name": name,
            "namespace": namespace,
            "ownerReferences": [{ "kind": kind, "name": owner, "controller": true }],
        })
    }

    fn pod(metadata: Value, labels: Value, ready: bool) -> Value {
        let mut metadata = metadata;
        metadata["labels"] = labels;
        json!({
            "metadata": metadata,
            "spec": { "serviceAccountName": "web", "containers": [{ "name": "app" }] },
            "status": {
                "phase": "Running",
                "conditions": [{ "type": "Ready", "status": if ready { "True" } else { "False" } }],
                "containerStatuses": [{ "name": "app", "ready": ready, "state": { "running": {} } }],
            },
        })
    }

    #[test]
    fn the_store_waits_for_every_kind_then_follows_changes() {
        let mut store = Store::new(&[Kind::Pod, Kind::Secret]);
        assert!(!store.ready());
        store.apply(
            Kind::Pod,
            WatchEvent::Status {
                status: WatchStatus::Syncing,
                message: None,
            },
        );
        store.apply(
            Kind::Pod,
            WatchEvent::Snapshot {
                items: vec![row(&pod(meta("a", "p1"), json!({}), true))],
            },
        );
        assert!(!store.ready(), "secrets have not listed yet");
        store.apply(
            Kind::Secret,
            WatchEvent::Status {
                status: WatchStatus::Forbidden,
                message: Some("no".into()),
            },
        );
        assert!(store.ready());

        store.apply(
            Kind::Pod,
            WatchEvent::Batch {
                upserts: vec![row(&pod(meta("a", "p2"), json!({}), true))],
                deletes: vec![ObjectKey {
                    namespace: Some("a".into()),
                    name: "p1".into(),
                }],
            },
        );
        let graph = build(&store, &NamespaceOverrides::default());
        assert!(ids(&graph).contains(&"Pod/a/p2"));
        assert!(!ids(&graph).contains(&"Pod/a/p1"));
        assert_eq!(graph.missing, ["secrets"]);
        assert!(!graph.gateway_api);

        store.apply(
            Kind::Pod,
            WatchEvent::Status {
                status: WatchStatus::NotServed,
                message: None,
            },
        );
        let graph = build(&store, &NamespaceOverrides::default());
        assert!(graph.nodes.is_empty());
        assert_eq!(graph.missing, ["pods", "secrets"]);
    }

    #[test]
    fn owners_need_a_controller_reference_and_a_node() {
        let graph = built(&[
            (
                Kind::Deployment,
                json!({ "metadata": meta("a", "web"), "spec": { "replicas": 1 } }),
            ),
            (
                Kind::ReplicaSet,
                json!({ "metadata": owned("a", "web-1", "Deployment", "web"), "spec": { "replicas": 1 } }),
            ),
            (
                Kind::Pod,
                pod(
                    owned("a", "web-1-x", "ReplicaSet", "web-1"),
                    json!({}),
                    true,
                ),
            ),
            (
                Kind::Pod,
                pod(owned("a", "static", "Node", "node-1"), json!({}), true),
            ),
            (
                Kind::Pod,
                pod(
                    json!({ "name": "loose", "namespace": "a", "ownerReferences": [{ "kind": "ReplicaSet", "name": "web-1" }] }),
                    json!({}),
                    true,
                ),
            ),
        ]);
        let owns: Vec<_> = graph
            .edges
            .iter()
            .filter(|e| e.rel == GraphRel::Owns)
            .map(|e| (e.from.as_str(), e.to.as_str()))
            .collect();
        assert_eq!(
            owns,
            [
                ("Deployment/a/web", "ReplicaSet/a/web-1"),
                ("ReplicaSet/a/web-1", "Pod/a/web-1-x"),
            ]
        );
    }

    #[test]
    fn a_shown_claim_keeps_its_owner_edge() {
        let claim = |name: &str| {
            (
                Kind::PersistentVolumeClaim,
                json!({ "metadata": owned("a", name, "StatefulSet", "db") }),
            )
        };
        let graph = built(&[
            (Kind::StatefulSet, json!({ "metadata": meta("a", "db") })),
            claim("data-db-0"),
            claim("data-db-1"),
            (
                Kind::Pod,
                json!({
                    "metadata": owned("a", "db-0", "StatefulSet", "db"),
                    "spec": { "volumes": [{ "persistentVolumeClaim": { "claimName": "data-db-0" } }] },
                }),
            ),
        ]);
        assert!(has_edge(
            &graph,
            "StatefulSet/a/db",
            "Pod/a/db-0",
            GraphRel::Owns
        ));
        assert!(has_edge(
            &graph,
            "Pod/a/db-0",
            "PersistentVolumeClaim/a/data-db-0",
            GraphRel::Claims
        ));
        assert!(has_edge(
            &graph,
            "StatefulSet/a/db",
            "PersistentVolumeClaim/a/data-db-0",
            GraphRel::Owns
        ));
        assert!(
            !ids(&graph).contains(&"PersistentVolumeClaim/a/data-db-1"),
            "no edge points at it"
        );
    }

    #[test]
    fn a_replica_set_scaled_to_zero_that_owns_no_pod_is_left_out() {
        let replica_set = |name: &str, replicas: i64| {
            (
                Kind::ReplicaSet,
                json!({ "metadata": owned("a", name, "Deployment", "web"), "spec": { "replicas": replicas } }),
            )
        };
        let graph = built(&[
            (Kind::Deployment, json!({ "metadata": meta("a", "web") })),
            replica_set("old", 0),
            replica_set("draining", 0),
            replica_set("current", 1),
            (
                Kind::Pod,
                pod(
                    owned("a", "draining-x", "ReplicaSet", "draining"),
                    json!({}),
                    false,
                ),
            ),
        ]);
        let ids = ids(&graph);
        assert!(!ids.contains(&"ReplicaSet/a/old"));
        assert!(ids.contains(&"ReplicaSet/a/draining"));
        assert!(ids.contains(&"ReplicaSet/a/current"));
        assert!(has_edge(
            &graph,
            "Deployment/a/web",
            "ReplicaSet/a/draining",
            GraphRel::Owns
        ));
    }

    #[test]
    fn a_service_selects_pods_of_its_namespace_and_says_when_none_is_ready() {
        let service = |name: &str, selector: Value| {
            (
                Kind::Service,
                json!({ "metadata": meta("a", name), "spec": { "selector": selector } }),
            )
        };
        let graph = built(&[
            service("web", json!({ "app": "web" })),
            service("up", json!({ "app": "up" })),
            service("bare", json!({})),
            (
                Kind::Pod,
                pod(meta("a", "p1"), json!({ "app": "web" }), false),
            ),
            (
                Kind::Pod,
                pod(meta("a", "p2"), json!({ "app": "web", "tier": "x" }), false),
            ),
            (
                Kind::Pod,
                pod(meta("a", "p3"), json!({ "app": "other" }), true),
            ),
            (
                Kind::Pod,
                pod(meta("b", "p4"), json!({ "app": "web" }), true),
            ),
            (
                Kind::Pod,
                pod(meta("a", "u1"), json!({ "app": "up" }), true),
            ),
        ]);
        let selects: Vec<_> = graph
            .edges
            .iter()
            .filter(|e| e.rel == GraphRel::Selects)
            .map(|e| (e.from.as_str(), e.to.as_str()))
            .collect();
        assert_eq!(
            selects,
            [
                ("Service/a/up", "Pod/a/u1"),
                ("Service/a/web", "Pod/a/p1"),
                ("Service/a/web", "Pod/a/p2"),
            ]
        );
        let web = node(&graph, "Service/a/web");
        assert_eq!(
            (web.status, web.status_text.as_deref()),
            (GraphStatus::Warning, Some("No ready Pods"))
        );
        assert_eq!(node(&graph, "Service/a/up").status, GraphStatus::Nominal);
        assert_eq!(node(&graph, "Service/a/bare").status, GraphStatus::Nominal);
    }

    #[test]
    fn a_service_is_not_blamed_when_pods_cannot_be_listed() {
        let graph = build(
            &store_of(
                &Kind::ALL,
                &[Kind::Pod],
                &[(
                    Kind::Service,
                    json!({ "metadata": meta("a", "web"), "spec": { "selector": { "app": "web" } } }),
                )],
            ),
            &NamespaceOverrides::default(),
        );
        assert_eq!(node(&graph, "Service/a/web").status, GraphStatus::Nominal);
    }

    #[test]
    fn references_become_nodes_and_absent_objects_are_marked() {
        let kinds: Vec<Kind> = Kind::ALL
            .into_iter()
            .filter(|k| *k != Kind::PersistentVolumeClaim)
            .collect();
        let graph = build(
            &store_of(
                &kinds,
                &[Kind::Secret],
                &[
                    (
                        Kind::ConfigMap,
                        json!({ "metadata": meta("a", "present"), "data": { "k": "v" } }),
                    ),
                    (Kind::ConfigMap, json!({ "metadata": meta("a", "lonely") })),
                    (
                        Kind::Pod,
                        json!({
                            "metadata": meta("a", "p"),
                            "spec": {
                                "serviceAccountName": "web",
                                "volumes": [
                                    { "configMap": { "name": "present" } },
                                    { "configMap": { "name": "absent" } },
                                    { "secret": { "secretName": "s" } },
                                    { "persistentVolumeClaim": { "claimName": "data" } },
                                ],
                                "containers": [{ "name": "app" }],
                            },
                        }),
                    ),
                ],
            ),
            &NamespaceOverrides::default(),
        );

        let present = node(&graph, "ConfigMap/a/present");
        assert_eq!(
            (present.status, present.status_text.as_deref()),
            (GraphStatus::Neutral, None)
        );
        assert_eq!(present.facts, [("Keys".to_owned(), "1".to_owned())]);
        let absent = node(&graph, "ConfigMap/a/absent");
        assert_eq!(
            (absent.status, absent.status_text.as_deref()),
            (GraphStatus::Critical, Some("Not found"))
        );
        assert!(absent.facts.is_empty());
        let account = node(&graph, "ServiceAccount/a/web");
        assert_eq!(account.status_text.as_deref(), Some("Not found"));
        for hidden in ["Secret/a/s", "PersistentVolumeClaim/a/data"] {
            let node = node(&graph, hidden);
            assert_eq!(
                (node.status, node.status_text.as_deref()),
                (GraphStatus::Neutral, None),
                "{hidden}"
            );
            assert!(node.facts.is_empty(), "{hidden}");
            assert!(node.created.is_none(), "{hidden}");
        }
        assert_eq!(
            (
                node(&graph, "Secret/a/s").group.as_str(),
                node(&graph, "Secret/a/s").plural.as_str()
            ),
            ("", "secrets")
        );
        assert!(
            !ids(&graph).contains(&"ConfigMap/a/lonely"),
            "a ConfigMap no edge points at is not shown"
        );
        assert_eq!(
            graph.missing,
            ["secrets"],
            "a kind that is not served is not missing"
        );
        for (to, rel) in [
            ("ConfigMap/a/present", GraphRel::Mounts),
            ("ConfigMap/a/absent", GraphRel::Mounts),
            ("Secret/a/s", GraphRel::Mounts),
            ("PersistentVolumeClaim/a/data", GraphRel::Claims),
            ("ServiceAccount/a/web", GraphRel::RunsAs),
        ] {
            assert!(has_edge(&graph, "Pod/a/p", to, rel), "{to}");
        }
    }

    #[test]
    fn routes_and_load_balancers() {
        let graph = built(&[
            (
                Kind::Ingress,
                json!({
                    "metadata": meta("a", "web"),
                    "spec": { "defaultBackend": { "service": { "name": "web" } } },
                    "status": { "loadBalancer": { "ingress": [{ "ip": "10.0.0.9" }] } },
                }),
            ),
            (
                Kind::Service,
                json!({
                    "metadata": meta("a", "web"),
                    "spec": { "type": "LoadBalancer" },
                    "status": { "loadBalancer": { "ingress": [{ "ip": "10.0.0.9" }] } },
                }),
            ),
            (Kind::GatewayClass, json!({ "metadata": { "name": "cls" } })),
            (
                Kind::Gateway,
                json!({
                    "metadata": meta("a", "edge"),
                    "spec": { "gatewayClassName": "cls" },
                    "status": { "addresses": [{ "value": "10.0.0.10" }] },
                }),
            ),
            (
                Kind::HttpRoute,
                json!({
                    "metadata": meta("a", "r"),
                    "spec": { "parentRefs": [{ "name": "edge" }], "rules": [{ "backendRefs": [{ "name": "web", "port": 80 }] }] },
                }),
            ),
            (
                Kind::HttpRoute,
                json!({ "metadata": meta("a", "orphan"), "spec": { "parentRefs": [{ "name": "gone" }] } }),
            ),
        ]);
        let balancer = node(&graph, "LoadBalancer//10.0.0.9");
        assert_eq!(
            (
                balancer.kind.as_str(),
                balancer.group.as_str(),
                balancer.plural.as_str(),
                balancer.namespace.as_str(),
                balancer.name.as_str()
            ),
            ("LoadBalancer", "", "", "", "10.0.0.9")
        );
        assert_eq!(
            (balancer.status, balancer.created.as_deref()),
            (GraphStatus::Neutral, None)
        );
        assert_eq!(
            balancer.facts,
            [("Address".to_owned(), "10.0.0.9".to_owned())]
        );
        for (from, to, rel) in [
            ("LoadBalancer//10.0.0.9", "Ingress/a/web", GraphRel::Routes),
            ("LoadBalancer//10.0.0.9", "Service/a/web", GraphRel::Routes),
            (
                "LoadBalancer//10.0.0.10",
                "Gateway/a/edge",
                GraphRel::Routes,
            ),
            ("Ingress/a/web", "Service/a/web", GraphRel::Routes),
            ("Gateway/a/edge", "GatewayClass//cls", GraphRel::Class),
            ("Gateway/a/edge", "HTTPRoute/a/r", GraphRel::Routes),
            ("HTTPRoute/a/r", "Service/a/web", GraphRel::Routes),
            ("Gateway/a/gone", "HTTPRoute/a/orphan", GraphRel::Routes),
        ] {
            assert!(has_edge(&graph, from, to, rel), "{from} {rel:?} {to}");
        }
        let gone = node(&graph, "Gateway/a/gone");
        assert_eq!(
            (gone.status, gone.status_text.as_deref()),
            (GraphStatus::Critical, Some("Not found"))
        );
        assert!(graph.gateway_api);
        let in_a =
            u32::try_from(graph.nodes.iter().filter(|n| n.namespace == "a").count()).unwrap();
        assert_eq!(counts_of(&graph), [("a", in_a)]);
    }

    #[test]
    fn edges_appear_once_and_in_order() {
        let graph = built(&[
            (
                Kind::Ingress,
                json!({
                    "metadata": meta("a", "web"),
                    "spec": {
                        "defaultBackend": { "service": { "name": "web" } },
                        "rules": [{ "http": { "paths": [{ "backend": { "service": { "name": "web" } } }] } }],
                    },
                }),
            ),
            (
                Kind::Pod,
                json!({
                    "metadata": meta("a", "p"),
                    "spec": {
                        "volumes": [{ "secret": { "secretName": "s" } }],
                        "containers": [{ "name": "app", "envFrom": [{ "secretRef": { "name": "s" } }] }],
                    },
                }),
            ),
        ]);
        let mut sorted = graph.edges.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(graph.edges, sorted);
        let to_secret = graph.edges.iter().filter(|e| e.to == "Secret/a/s").count();
        assert_eq!(to_secret, 2, "one mounts edge and one env edge");
        let mut node_ids = ids(&graph);
        node_ids.sort_unstable();
        assert_eq!(ids(&graph), node_ids);
    }

    #[test]
    fn namespaces_cover_every_namespace_by_name() {
        let graph = built(&[
            (Kind::Deployment, json!({ "metadata": meta("b", "x") })),
            (Kind::Deployment, json!({ "metadata": meta("a", "y") })),
            (Kind::Deployment, json!({ "metadata": meta("a", "z") })),
            (Kind::GatewayClass, json!({ "metadata": { "name": "cls" } })),
        ]);
        assert_eq!(counts_of(&graph), [("a", 2), ("b", 1)]);
    }

    fn record<'a>(built: &'a Built, namespace: &str) -> &'a GraphNamespace {
        built
            .namespaces
            .iter()
            .find(|n| n.namespace == namespace)
            .unwrap_or_else(|| panic!("no record of {namespace}"))
    }

    #[test]
    fn namespaces_carry_their_role_and_the_applications_that_deploy_into_them() {
        let graph = built(&[
            ingress_class("nginx", false),
            ingress("shop", "web", Some("nginx"), Some("10.0.0.9")),
            balancer_service("edge", "controller", "10.0.0.9"),
            // Its own class: a class's addresses are pooled, so sharing `nginx` would give it two
            // matching Services and no controller at all.
            ingress_class("mesh-class", false),
            ingress("mesh", "gw", Some("mesh-class"), Some("10.0.0.7")),
            balancer_service("mesh", "data-plane", "10.0.0.7"),
            (
                Kind::Deployment,
                json!({ "metadata": meta("kube-system", "coredns") }),
            ),
            (
                Kind::Application,
                json!({ "metadata": meta("argocd", "shop"), "spec": { "destination": { "server": "https://kubernetes.default.svc", "namespace": "shop" } } }),
            ),
            (
                Kind::Application,
                json!({ "metadata": meta("argocd", "shop-extras"), "spec": { "destination": { "name": "in-cluster", "namespace": "shop" } } }),
            ),
        ]);
        let shop = record(&graph, "shop");
        assert_eq!(
            (shop.role, shop.platform_by),
            (NamespaceRole::Application, None)
        );
        assert_eq!(
            shop.deployed_by,
            ["Application/argocd/shop", "Application/argocd/shop-extras"]
        );
        assert_eq!(
            record(&graph, "edge").platform_by,
            Some(PlatformBy::Controller)
        );
        assert_eq!(
            (
                record(&graph, "mesh").role,
                record(&graph, "mesh").platform_by
            ),
            (NamespaceRole::Application, None),
            "a controller beside its own class's Ingress stays an application namespace"
        );
        assert_eq!(
            record(&graph, "kube-system").platform_by,
            Some(PlatformBy::BuiltIn)
        );
        assert_eq!(
            record(&graph, "argocd").platform_by,
            Some(PlatformBy::BuiltIn)
        );
        assert!(graph.namespaces.iter().all(|n| !n.namespace.is_empty()));
        assert!(graph
            .namespaces
            .windows(2)
            .all(|w| w[0].namespace < w[1].namespace));
    }

    #[test]
    fn settings_override_the_role_in_a_build() {
        let objects = [(Kind::Deployment, json!({ "metadata": meta("tools", "ci") }))];
        let overrides = NamespaceOverrides {
            platform: ["tools".to_owned()].into(),
            application: BTreeSet::new(),
        };
        let graph = build(&store_of(&Kind::ALL, &[], &objects), &overrides);
        assert_eq!(
            record(&graph, "tools").platform_by,
            Some(PlatformBy::Setting)
        );
    }

    fn shared_gateway() -> Built {
        let route = |namespace: &str, name: &str, backend: &str| {
            (
                Kind::HttpRoute,
                json!({
                    "metadata": meta(namespace, name),
                    "spec": {
                        "parentRefs": [{ "name": "shared", "namespace": "infra" }],
                        "rules": [{ "backendRefs": [{ "name": backend, "port": 80 }] }],
                    },
                }),
            )
        };
        let service = |namespace: &str, name: &str, app: &str| {
            (
                Kind::Service,
                json!({ "metadata": meta(namespace, name), "spec": { "selector": { "app": app } } }),
            )
        };
        built(&[
            (Kind::GatewayClass, json!({ "metadata": { "name": "cls" } })),
            (
                Kind::Gateway,
                json!({
                    "metadata": meta("infra", "shared"),
                    "spec": { "gatewayClassName": "cls" },
                    "status": { "addresses": [{ "value": "10.0.0.9" }] },
                }),
            ),
            route("a", "ra", "svc-a"),
            route("b", "rb", "svc-b"),
            service("a", "svc-a", "a"),
            service("b", "svc-b", "b"),
            (Kind::Pod, pod(meta("a", "pa"), json!({ "app": "a" }), true)),
            (Kind::Pod, pod(meta("b", "pb"), json!({ "app": "b" }), true)),
        ])
    }

    fn snapshot_ids(event: &GraphEvent) -> (Vec<&str>, Vec<(&str, &str)>) {
        let GraphEvent::Snapshot { nodes, edges, .. } = event else {
            panic!("a snapshot");
        };
        (
            nodes.iter().map(|n| n.id.as_str()).collect(),
            edges
                .iter()
                .map(|e| (e.from.as_str(), e.to.as_str()))
                .collect(),
        )
    }

    #[test]
    fn a_shared_class_or_address_does_not_widen_a_namespace_view() {
        let gateway = |namespace: &str, name: &str, address: &str| {
            (
                Kind::Gateway,
                json!({
                    "metadata": { "namespace": namespace, "name": name },
                    "spec": { "gatewayClassName": "cls" },
                    "status": { "addresses": [{ "value": address }] },
                }),
            )
        };
        let graph = built(&[
            (Kind::GatewayClass, json!({ "metadata": { "name": "cls" } })),
            gateway("a", "ga", "10.0.0.1"),
            gateway("b", "gb", "10.0.0.2"),
            (
                Kind::Service,
                json!({ "metadata": { "namespace": "b", "name": "sb" } }),
            ),
        ]);
        let event = view(&graph, Some(&["a".to_owned()][..]));
        let (nodes, _) = snapshot_ids(&event);
        assert!(nodes.contains(&"Gateway/a/ga"));
        assert!(nodes.contains(&"GatewayClass//cls"));
        assert!(nodes.contains(&"LoadBalancer//10.0.0.1"));
        assert!(!nodes.contains(&"Gateway/b/gb"));
        assert!(!nodes.contains(&"LoadBalancer//10.0.0.2"));
        assert!(!nodes.contains(&"Service/b/sb"));
    }

    #[test]
    fn a_namespace_view_follows_routes_and_classes_but_never_reaches_other_pods() {
        let graph = shared_gateway();
        let event = view(&graph, Some(&["a".to_owned()][..]));
        let (nodes, edges) = snapshot_ids(&event);
        assert_eq!(
            nodes,
            [
                "Gateway/infra/shared",
                "GatewayClass//cls",
                "HTTPRoute/a/ra",
                "HTTPRoute/b/rb",
                "LoadBalancer//10.0.0.9",
                "Pod/a/pa",
                "Service/a/svc-a",
                "Service/b/svc-b",
                "ServiceAccount/a/web",
            ]
        );
        assert!(edges.contains(&("HTTPRoute/b/rb", "Service/b/svc-b")));
        assert!(!edges.contains(&("Service/b/svc-b", "Pod/b/pb")));
        let GraphEvent::Snapshot {
            namespaces,
            missing,
            gateway_api,
            ..
        } = &event
        else {
            unreachable!()
        };
        assert_eq!(
            namespaces, &graph.namespaces,
            "namespaces describe the whole graph"
        );
        assert_eq!((missing.len(), *gateway_api), (0, true));

        let GraphEvent::Snapshot { nodes, edges, .. } = view(&graph, None) else {
            unreachable!()
        };
        assert_eq!((nodes, edges), (graph.nodes.clone(), graph.edges.clone()));

        for filter in [vec![], vec!["nowhere".to_owned()]] {
            let event = view(&graph, Some(filter.as_slice()));
            let (nodes, edges) = snapshot_ids(&event);
            assert!(nodes.is_empty() && edges.is_empty(), "{filter:?}");
            let GraphEvent::Snapshot { namespaces, .. } = &event else {
                unreachable!()
            };
            assert_eq!(namespaces, &graph.namespaces);
        }
    }

    fn binding(
        kind: Kind,
        namespace: &str,
        name: &str,
        role: (&str, &str),
        accounts: &[(&str, &str)],
    ) -> (Kind, Value) {
        let subjects: Vec<Value> = accounts
            .iter()
            .map(|(namespace, name)| json!({ "kind": "ServiceAccount", "namespace": namespace, "name": name }))
            .collect();
        (
            kind,
            json!({
                "metadata": meta(namespace, name),
                "roleRef": { "apiGroup": "rbac.authorization.k8s.io", "kind": role.0, "name": role.1 },
                "subjects": subjects,
            }),
        )
    }

    fn role(kind: Kind, namespace: &str, name: &str) -> (Kind, Value) {
        (
            kind,
            json!({
                "metadata": meta(namespace, name),
                "rules": [{ "apiGroups": [""], "resources": ["configmaps"], "verbs": ["get", "list"] }],
            }),
        )
    }

    #[test]
    fn rbac_never_makes_a_service_account_a_node() {
        let graph = built(&[
            (
                Kind::ServiceAccount,
                json!({ "metadata": meta("a", "idle") }),
            ),
            binding(
                Kind::RoleBinding,
                "a",
                "idle",
                ("Role", "idle"),
                &[("a", "idle")],
            ),
            role(Kind::Role, "a", "idle"),
            binding(
                Kind::ClusterRoleBinding,
                "",
                "idle",
                ("ClusterRole", "view"),
                &[("a", "idle")],
            ),
            role(Kind::ClusterRole, "", "view"),
        ]);
        assert!(graph.nodes.is_empty(), "{:?}", ids(&graph));
        assert!(graph.edges.is_empty());
        assert!(graph.namespaces.is_empty());
    }

    /// A Pod in `namespace` that runs as ServiceAccount `web`.
    fn runs_as_web(namespace: &str, name: &str) -> (Kind, Value) {
        (Kind::Pod, pod(meta(namespace, name), json!({}), true))
    }

    fn account(namespace: &str, name: &str) -> (Kind, Value) {
        (
            Kind::ServiceAccount,
            json!({ "metadata": meta(namespace, name) }),
        )
    }

    #[test]
    fn a_binding_of_a_service_account_node_is_a_node_and_so_is_its_role() {
        let mut reader = role(Kind::Role, "a", "reader");
        reader.1["metadata"] = owned("a", "reader", "Deployment", "web");
        let graph = built(&[
            (Kind::Deployment, json!({ "metadata": meta("a", "web") })),
            runs_as_web("a", "p"),
            account("a", "web"),
            binding(
                Kind::RoleBinding,
                "a",
                "reader",
                ("Role", "reader"),
                &[("a", "web")],
            ),
            reader,
            binding(
                Kind::ClusterRoleBinding,
                "",
                "web-view",
                ("ClusterRole", "view"),
                &[("a", "web")],
            ),
            role(Kind::ClusterRole, "", "view"),
        ]);
        for (from, to, rel) in [
            (
                "RoleBinding/a/reader",
                "ServiceAccount/a/web",
                GraphRel::Binds,
            ),
            ("RoleBinding/a/reader", "Role/a/reader", GraphRel::Grants),
            (
                "ClusterRoleBinding//web-view",
                "ServiceAccount/a/web",
                GraphRel::Binds,
            ),
            (
                "ClusterRoleBinding//web-view",
                "ClusterRole//view",
                GraphRel::Grants,
            ),
            ("Deployment/a/web", "Role/a/reader", GraphRel::Owns),
        ] {
            assert!(has_edge(&graph, from, to, rel), "{from} {rel:?} {to}");
        }
        let reader = node(&graph, "Role/a/reader");
        assert_eq!(
            (
                reader.group.as_str(),
                reader.plural.as_str(),
                reader.status,
                reader.status_text.as_deref()
            ),
            (
                "rbac.authorization.k8s.io",
                "roles",
                GraphStatus::Neutral,
                None
            )
        );
        assert_eq!(
            reader.facts,
            [("configmaps".to_owned(), "get, list".to_owned())]
        );
        assert_eq!(
            node(&graph, "RoleBinding/a/reader").facts,
            [
                ("Role".to_owned(), "Role reader".to_owned()),
                ("Subjects".to_owned(), "1 ServiceAccount".to_owned()),
            ]
        );
        assert_eq!(
            counts_of(&graph),
            [("a", 5)],
            "the Deployment, Pod, ServiceAccount, RoleBinding and Role, not the cluster-scoped ones"
        );
    }

    #[test]
    fn a_binding_of_two_service_accounts_one_a_node_gets_one_binds_edge() {
        let graph = built(&[
            runs_as_web("a", "p"),
            account("a", "web"),
            account("a", "idle"),
            binding(
                Kind::RoleBinding,
                "a",
                "both",
                ("ClusterRole", "view"),
                &[("a", "web"), ("a", "idle")],
            ),
        ]);
        let binds: Vec<_> = graph
            .edges
            .iter()
            .filter(|e| e.rel == GraphRel::Binds)
            .map(|e| (e.from.as_str(), e.to.as_str()))
            .collect();
        assert_eq!(binds, [("RoleBinding/a/both", "ServiceAccount/a/web")]);
        assert!(!ids(&graph).contains(&"ServiceAccount/a/idle"));
    }

    #[test]
    fn a_granted_role_that_does_not_exist_is_marked_as_any_absent_object() {
        let graph = build(
            &store_of(
                &Kind::ALL,
                &[Kind::ClusterRole],
                &[
                    runs_as_web("a", "p"),
                    account("a", "web"),
                    binding(
                        Kind::RoleBinding,
                        "a",
                        "gone",
                        ("Role", "gone"),
                        &[("a", "web")],
                    ),
                    binding(
                        Kind::ClusterRoleBinding,
                        "",
                        "edit",
                        ("ClusterRole", "edit"),
                        &[("a", "web")],
                    ),
                ],
            ),
            &NamespaceOverrides::default(),
        );
        let gone = node(&graph, "Role/a/gone");
        assert_eq!(
            (gone.status, gone.status_text.as_deref()),
            (GraphStatus::Critical, Some("Not found"))
        );
        assert!(gone.facts.is_empty());
        let edit = node(&graph, "ClusterRole//edit");
        assert_eq!(
            (edit.status, edit.status_text.as_deref()),
            (GraphStatus::Neutral, None)
        );
        assert!(edit.facts.is_empty());
        assert_eq!(graph.missing, ["clusterroles"]);
        assert!(has_edge(
            &graph,
            "ClusterRoleBinding//edit",
            "ClusterRole//edit",
            GraphRel::Grants
        ));
    }

    #[test]
    fn a_binding_of_a_service_account_that_is_not_found_is_a_node() {
        let graph = built(&[
            runs_as_web("a", "p"),
            binding(
                Kind::RoleBinding,
                "a",
                "reader",
                ("Role", "reader"),
                &[("a", "web")],
            ),
        ]);
        assert_eq!(
            node(&graph, "ServiceAccount/a/web").status_text.as_deref(),
            Some("Not found")
        );
        assert!(has_edge(
            &graph,
            "RoleBinding/a/reader",
            "ServiceAccount/a/web",
            GraphRel::Binds
        ));
    }

    #[test]
    fn the_access_chain_does_not_depend_on_the_order_objects_arrive_in() {
        let objects = [
            runs_as_web("a", "p"),
            account("a", "web"),
            account("a", "idle"),
            binding(
                Kind::RoleBinding,
                "a",
                "reader",
                ("Role", "reader"),
                &[("a", "web"), ("a", "idle")],
            ),
            binding(
                Kind::RoleBinding,
                "a",
                "idle",
                ("Role", "idle"),
                &[("a", "idle")],
            ),
            role(Kind::Role, "a", "reader"),
            role(Kind::Role, "a", "idle"),
            binding(
                Kind::ClusterRoleBinding,
                "",
                "web-view",
                ("ClusterRole", "view"),
                &[("a", "web")],
            ),
            role(Kind::ClusterRole, "", "view"),
        ];
        let listed = build(
            &store_of(&Kind::ALL, &[], &objects),
            &NamespaceOverrides::default(),
        );
        let mut arrived = Store::new(&Kind::ALL);
        for kind in Kind::ALL.iter().rev() {
            arrived.apply(*kind, WatchEvent::Snapshot { items: vec![] });
        }
        for (kind, object) in objects.iter().rev() {
            let upserts = vec![row(object)];
            let deletes = vec![];
            arrived.apply(*kind, WatchEvent::Batch { upserts, deletes });
        }
        assert_eq!(build(&arrived, &NamespaceOverrides::default()), listed);
        assert_eq!(
            ids(&listed),
            [
                "ClusterRole//view",
                "ClusterRoleBinding//web-view",
                "Pod/a/p",
                "Role/a/reader",
                "RoleBinding/a/reader",
                "ServiceAccount/a/web",
            ]
        );
    }

    #[test]
    fn a_namespace_view_brings_in_bindings_and_roles_one_way() {
        let graph = built(&[
            runs_as_web("a", "p"),
            account("a", "web"),
            runs_as_web("b", "q"),
            account("b", "web"),
            binding(
                Kind::RoleBinding,
                "b",
                "shared",
                ("Role", "reader"),
                &[("a", "web"), ("b", "web")],
            ),
            binding(
                Kind::RoleBinding,
                "b",
                "other",
                ("Role", "reader"),
                &[("b", "web")],
            ),
            role(Kind::Role, "b", "reader"),
            binding(
                Kind::ClusterRoleBinding,
                "",
                "web-view",
                ("ClusterRole", "view"),
                &[("a", "web")],
            ),
            role(Kind::ClusterRole, "", "view"),
        ]);

        let event = view(&graph, Some(&["a".to_owned()][..]));
        let (nodes, edges) = snapshot_ids(&event);
        assert_eq!(
            nodes,
            [
                "ClusterRole//view",
                "ClusterRoleBinding//web-view",
                "Pod/a/p",
                "Role/b/reader",
                "RoleBinding/b/shared",
                "ServiceAccount/a/web",
            ],
            "a role brings in no other binding, and a binding no other ServiceAccount"
        );
        assert_eq!(
            edges,
            [
                ("ClusterRoleBinding//web-view", "ClusterRole//view"),
                ("ClusterRoleBinding//web-view", "ServiceAccount/a/web"),
                ("Pod/a/p", "ServiceAccount/a/web"),
                ("RoleBinding/b/shared", "Role/b/reader"),
                ("RoleBinding/b/shared", "ServiceAccount/a/web"),
            ]
        );

        let event = view(&graph, Some(&["b".to_owned()][..]));
        let (nodes, edges) = snapshot_ids(&event);
        assert!(!nodes.contains(&"ServiceAccount/a/web"));
        assert!(!nodes.contains(&"ClusterRoleBinding//web-view"));
        assert!(edges.contains(&("RoleBinding/b/shared", "ServiceAccount/b/web")));
        assert!(!edges.contains(&("RoleBinding/b/shared", "ServiceAccount/a/web")));
    }

    /// Review Focus 2: even from objects that still hold them, no value reaches a snapshot.
    #[test]
    fn no_secret_or_env_value_reaches_a_snapshot() {
        let graph = built(&[
            (
                Kind::Secret,
                json!({ "metadata": meta("a", "s"), "type": "Opaque", "data": { "token": "c2VjcmV0LXZhbHVl" }, "stringData": { "raw": "raw-secret-value" } }),
            ),
            (
                Kind::Pod,
                json!({
                    "metadata": meta("a", "p"),
                    "spec": { "containers": [{
                        "name": "app",
                        "env": [{ "name": "PLAIN", "value": "plain-env-value" }],
                        "envFrom": [{ "secretRef": { "name": "s" } }],
                    }] },
                }),
            ),
        ]);
        let text = serde_json::to_string(&view(&graph, None)).unwrap();
        for value in ["c2VjcmV0LXZhbHVl", "raw-secret-value", "plain-env-value"] {
            assert!(!text.contains(value), "{value} in {text}");
        }
        assert_eq!(
            node(&graph, "Secret/a/s").facts,
            [
                ("Type".to_owned(), "Opaque".to_owned()),
                ("Keys".to_owned(), "1".to_owned()),
            ]
        );
    }

    /// Review Focus 5: one build of a large cluster stays well inside the 2 s interval.
    #[test]
    fn a_large_cluster_builds_quickly() {
        let mut objects = Vec::new();
        for n in 0..20 {
            let namespace = format!("ns-{n}");
            objects.push((
                Kind::Deployment,
                json!({ "metadata": meta(&namespace, "web") }),
            ));
            objects.push((
                Kind::ReplicaSet,
                json!({ "metadata": owned(&namespace, "web-1", "Deployment", "web") }),
            ));
            for s in 0..10 {
                let app = format!("app-{s}");
                objects.push((Kind::Service, json!({ "metadata": meta(&namespace, &app), "spec": { "selector": { "app": app } } })));
            }
            for p in 0..100 {
                let labels = json!({ "app": format!("app-{}", p % 10) });
                objects.push((
                    Kind::Pod,
                    pod(
                        owned(&namespace, &format!("web-1-{p}"), "ReplicaSet", "web-1"),
                        labels,
                        true,
                    ),
                ));
            }
        }
        let store = store_of(&Kind::ALL, &[], &objects);
        let started = Instant::now();
        let graph = build(&store, &NamespaceOverrides::default());
        let took = started.elapsed();
        assert_eq!(
            graph
                .edges
                .iter()
                .filter(|e| e.rel == GraphRel::Selects)
                .count(),
            2_000
        );
        assert!(took.as_millis() < 2_000, "{took:?}");
    }

    #[test]
    fn the_store_keeps_why_a_kind_cannot_be_listed() {
        let mut store = Store::new(&[
            Kind::Pod,
            Kind::Secret,
            Kind::NetworkPolicy,
            Kind::CiliumNetworkPolicy,
            Kind::Application,
        ]);
        let fail = |status, message: Option<&str>| WatchEvent::Status {
            status,
            message: message.map(str::to_owned),
        };
        let denied = "secrets is forbidden: User \"dev\" cannot list resource \"secrets\"";
        store.apply(Kind::Pod, WatchEvent::Snapshot { items: Vec::new() });
        store.apply(Kind::Secret, fail(WatchStatus::Forbidden, Some(denied)));
        store.apply(
            Kind::CiliumNetworkPolicy,
            fail(WatchStatus::Forbidden, None),
        );
        store.apply(Kind::NetworkPolicy, fail(WatchStatus::NotServed, Some("")));
        store.apply(
            Kind::Application,
            fail(
                WatchStatus::NotServed,
                Some("the cluster no longer serves applications"),
            ),
        );

        assert!(store.ready());
        assert_eq!(
            store.missing_reasons(),
            [
                (
                    Kind::Application,
                    "the cluster no longer serves applications".to_owned()
                ),
                (Kind::CiliumNetworkPolicy, "listing is forbidden".to_owned()),
                (
                    Kind::NetworkPolicy,
                    "the cluster no longer serves it".to_owned()
                ),
                (Kind::Secret, denied.to_owned()),
            ]
        );
        assert_eq!(
            store.missing(),
            [
                "applications",
                "ciliumnetworkpolicies",
                "networkpolicies",
                "secrets"
            ]
        );
        assert!(store.listable(Kind::Pod));
        assert!(!store.listable(Kind::Secret));
        assert!(
            store.serves(Kind::Secret),
            "a forbidden kind is still served"
        );
        assert!(
            !store.serves(Kind::CiliumClusterwideNetworkPolicy),
            "the store was not made with it"
        );
    }

    #[test]
    fn a_namespace_is_read_but_never_a_node() {
        let built = built(&[
            (
                Kind::Namespace,
                json!({ "metadata": { "name": "a", "labels": { "team": "x" } } }),
            ),
            (
                Kind::Pod,
                pod(meta("a", "web"), json!({ "app": "web" }), true),
            ),
        ]);
        assert_eq!(ids(&built), ["Pod/a/web", "ServiceAccount/a/web"]);
        assert_eq!(counts_of(&built), [("a", 2)]);
    }

    /// A policy object of `kind`; `namespace` is "" for a cluster-wide one.
    fn policy(kind: Kind, namespace: &str, name: &str, spec: Value) -> (Kind, Value) {
        (
            kind,
            json!({ "metadata": meta(namespace, name), "spec": spec }),
        )
    }

    /// Every edge as `(from, to, rel)`, in order.
    fn all_edges(built: &Built) -> Vec<(&str, &str, GraphRel)> {
        built
            .edges
            .iter()
            .map(|e| (e.from.as_str(), e.to.as_str(), e.rel))
            .collect()
    }

    fn status_of<'a>(built: &'a Built, id: &str) -> (GraphStatus, Option<&'a str>) {
        let node = node(built, id);
        (node.status, node.status_text.as_deref())
    }

    #[test]
    fn policies_select_their_pods_across_namespaces() {
        let built = built(&[
            (
                Kind::Pod,
                pod(meta("a", "web"), json!({ "app": "web" }), true),
            ),
            (
                Kind::Pod,
                pod(meta("a", "api"), json!({ "app": "api" }), true),
            ),
            (
                Kind::Pod,
                pod(meta("b", "web"), json!({ "app": "web" }), true),
            ),
            policy(
                Kind::NetworkPolicy,
                "a",
                "web-only",
                json!({ "podSelector": { "matchLabels": { "app": "web" } }, "policyTypes": ["Ingress"] }),
            ),
            policy(
                Kind::CiliumNetworkPolicy,
                "b",
                "all",
                json!({ "endpointSelector": {}, "ingress": [{ "fromEntities": ["cluster"] }] }),
            ),
            policy(
                Kind::CiliumClusterwideNetworkPolicy,
                "",
                "every-web",
                json!({
                    "endpointSelector": { "matchLabels": { "app": "web" } },
                    "ingress": [{ "fromEntities": ["cluster"] }],
                }),
            ),
        ]);
        let selects: Vec<_> = all_edges(&built)
            .into_iter()
            .filter(|(_, _, rel)| *rel == GraphRel::Selects)
            .collect();
        assert_eq!(
            selects,
            [
                (
                    "CiliumClusterwideNetworkPolicy//every-web",
                    "Pod/a/web",
                    GraphRel::Selects
                ),
                (
                    "CiliumClusterwideNetworkPolicy//every-web",
                    "Pod/b/web",
                    GraphRel::Selects
                ),
                ("CiliumNetworkPolicy/b/all", "Pod/b/web", GraphRel::Selects),
                ("NetworkPolicy/a/web-only", "Pod/a/web", GraphRel::Selects),
            ]
        );
        for id in [
            "CiliumClusterwideNetworkPolicy//every-web",
            "CiliumNetworkPolicy/b/all",
            "NetworkPolicy/a/web-only",
        ] {
            assert_eq!(status_of(&built, id), (GraphStatus::Neutral, None), "{id}");
        }
    }

    #[test]
    fn a_policy_that_selects_no_pod_is_flagged_while_pods_can_be_listed() {
        let objects = [
            (
                Kind::Pod,
                pod(meta("a", "web"), json!({ "app": "web" }), true),
            ),
            policy(
                Kind::NetworkPolicy,
                "a",
                "nothing",
                json!({ "podSelector": { "matchLabels": { "app": "none" } } }),
            ),
            policy(
                Kind::NetworkPolicy,
                "b",
                "empty-namespace",
                json!({ "podSelector": {} }),
            ),
        ];
        let listed = built(&objects);
        for id in ["NetworkPolicy/a/nothing", "NetworkPolicy/b/empty-namespace"] {
            assert_eq!(
                status_of(&listed, id),
                (GraphStatus::Warning, Some("Selects no Pods")),
                "{id}"
            );
        }

        let unknown = build(
            &store_of(&Kind::ALL, &[Kind::Pod], &objects),
            &NamespaceOverrides::default(),
        );
        for id in ["NetworkPolicy/a/nothing", "NetworkPolicy/b/empty-namespace"] {
            assert_eq!(
                status_of(&unknown, id),
                (GraphStatus::Neutral, None),
                "{id}: the graph cannot tell without Pods"
            );
        }
    }

    #[test]
    fn a_host_policy_selects_nothing_and_is_not_flagged() {
        let built = built(&[
            (
                Kind::Pod,
                pod(meta("a", "web"), json!({ "app": "web" }), true),
            ),
            policy(
                Kind::CiliumClusterwideNetworkPolicy,
                "",
                "nodes",
                json!({
                    "nodeSelector": { "matchLabels": { "role": "worker" } },
                    "ingress": [{ "fromEntities": ["cluster"] }],
                }),
            ),
        ]);
        assert_eq!(
            status_of(&built, "CiliumClusterwideNetworkPolicy//nodes"),
            (GraphStatus::Neutral, Some("Host policy"))
        );
        assert!(
            !built
                .edges
                .iter()
                .any(|e| e.from == "CiliumClusterwideNetworkPolicy//nodes"),
            "{:?}",
            built.edges
        );
    }

    #[test]
    fn namespaces_are_never_nodes_but_lend_their_labels_to_policies() {
        let built = built(&[
            (
                Kind::Namespace,
                json!({ "metadata": { "name": "a", "labels": { "team": "x" } } }),
            ),
            (
                Kind::Namespace,
                json!({ "metadata": { "name": "b", "labels": { "team": "y" } } }),
            ),
            (
                Kind::Pod,
                pod(meta("a", "web"), json!({ "app": "web" }), true),
            ),
            (
                Kind::Pod,
                pod(meta("b", "web"), json!({ "app": "web" }), true),
            ),
            policy(
                Kind::CiliumClusterwideNetworkPolicy,
                "",
                "team-x",
                json!({
                    "endpointSelector": { "matchLabels": {
                        "k8s:io.cilium.k8s.namespace.labels.team": "x",
                    } },
                    "ingress": [{ "fromEntities": ["cluster"] }],
                }),
            ),
        ]);
        assert!(
            !ids(&built).iter().any(|id| id.starts_with("Namespace/")),
            "{:?}",
            ids(&built)
        );
        let from_policy: Vec<_> = all_edges(&built)
            .into_iter()
            .filter(|(from, _, _)| *from == "CiliumClusterwideNetworkPolicy//team-x")
            .collect();
        assert_eq!(
            from_policy,
            [(
                "CiliumClusterwideNetworkPolicy//team-x",
                "Pod/a/web",
                GraphRel::Selects
            )]
        );
        assert_eq!(
            counts_of(&built),
            [("a", 2), ("b", 2)],
            "a Pod and its ServiceAccount each"
        );
    }

    /// An Application in `argocd` of the ApplicationSet `apps`, managing `resources`, each
    /// `(group, kind, namespace, name)`.
    fn application(
        name: &str,
        project: &str,
        resources: &[(&str, &str, &str, &str)],
    ) -> (Kind, Value) {
        let resources: Vec<Value> = resources
            .iter()
            .map(|(group, kind, namespace, name)| {
                json!({ "group": group, "kind": kind, "namespace": namespace, "name": name })
            })
            .collect();
        (
            Kind::Application,
            json!({
                "metadata": owned("argocd", name, "ApplicationSet", "apps"),
                "spec": {
                    "project": project,
                    "destination": { "server": "https://kubernetes.default.svc", "namespace": "a" },
                },
                "status": {
                    "health": { "status": "Healthy" },
                    "sync": { "status": "Synced" },
                    "resources": resources,
                },
            }),
        )
    }

    /// The AppProject `team` and the ApplicationSet `apps`, both in `argocd`.
    fn argo_cd_parents() -> [(Kind, Value); 2] {
        [
            (
                Kind::AppProject,
                json!({
                    "metadata": meta("argocd", "team"),
                    "spec": { "destinations": [], "sourceRepos": [] },
                }),
            ),
            (
                Kind::ApplicationSet,
                json!({ "metadata": meta("argocd", "apps"), "status": { "conditions": [] } }),
            ),
        ]
    }

    #[test]
    fn applications_manage_their_objects_with_their_project_and_set() {
        let mut objects = vec![
            (
                Kind::Deployment,
                json!({ "metadata": meta("a", "web"), "spec": { "replicas": 1 } }),
            ),
            (
                Kind::ConfigMap,
                json!({ "metadata": meta("a", "settings") }),
            ),
            application(
                "shop",
                "team",
                &[
                    ("apps", "Deployment", "a", "web"),
                    ("", "ConfigMap", "a", "settings"),
                    ("", "Service", "a", "gone"),
                    ("gateway.networking.k8s.io", "Gateway", "a", "edge"),
                    ("argoproj.io", "Application", "argocd", "child"),
                    ("", "Namespace", "", "a"),
                ],
            ),
            application("child", "team", &[]),
        ];
        objects.extend(argo_cd_parents());
        // The cluster serves no Gateway API kind.
        let kinds: Vec<Kind> = Kind::ALL
            .into_iter()
            .filter(|kind| !kind.is_gateway_api())
            .collect();
        let built = build(
            &store_of(&kinds, &[], &objects),
            &NamespaceOverrides::default(),
        );

        assert_eq!(
            ids(&built),
            [
                "AppProject/argocd/team",
                "Application/argocd/child",
                "Application/argocd/shop",
                "ApplicationSet/argocd/apps",
                "ConfigMap/a/settings",
                "Deployment/a/web",
                "Service/a/gone",
            ],
            "a Gateway is not invented and a Namespace is not drawn"
        );
        assert_eq!(
            all_edges(&built),
            [
                (
                    "Application/argocd/child",
                    "AppProject/argocd/team",
                    GraphRel::Project
                ),
                (
                    "Application/argocd/shop",
                    "AppProject/argocd/team",
                    GraphRel::Project
                ),
                (
                    "Application/argocd/shop",
                    "Application/argocd/child",
                    GraphRel::Manages
                ),
                (
                    "Application/argocd/shop",
                    "ConfigMap/a/settings",
                    GraphRel::Manages
                ),
                (
                    "Application/argocd/shop",
                    "Deployment/a/web",
                    GraphRel::Manages
                ),
                (
                    "Application/argocd/shop",
                    "Service/a/gone",
                    GraphRel::Manages
                ),
                (
                    "ApplicationSet/argocd/apps",
                    "Application/argocd/child",
                    GraphRel::Owns
                ),
                (
                    "ApplicationSet/argocd/apps",
                    "Application/argocd/shop",
                    GraphRel::Owns
                ),
            ]
        );
        assert_eq!(
            status_of(&built, "Service/a/gone"),
            (GraphStatus::Critical, Some("Not found"))
        );
        assert_eq!(
            status_of(&built, "Application/argocd/shop"),
            (GraphStatus::Nominal, Some("Healthy · Synced"))
        );
        assert!(node(&built, "Application/argocd/shop")
            .facts
            .contains(&("Other resources".to_owned(), "1 (Namespace)".to_owned())));
        assert_eq!(
            status_of(&built, "ApplicationSet/argocd/apps"),
            (GraphStatus::Nominal, None)
        );
    }

    /// C14: a namespace with a Pod, a cluster-wide policy selecting it, and an Application in
    /// `argocd` managing its Deployment, with its project and ApplicationSet. A second
    /// Application that manages nothing in view stays out.
    #[test]
    fn a_namespace_view_brings_in_a_cluster_policy_and_the_applications_that_manage_it() {
        let mut objects = vec![
            (
                Kind::Deployment,
                json!({ "metadata": meta("shop", "web"), "spec": { "replicas": 1 } }),
            ),
            (
                Kind::ReplicaSet,
                json!({
                    "metadata": owned("shop", "web-1", "Deployment", "web"),
                    "spec": { "replicas": 1 },
                    "status": { "replicas": 1, "readyReplicas": 1, "availableReplicas": 1 },
                }),
            ),
            (
                Kind::Pod,
                pod(
                    owned("shop", "web-1-a", "ReplicaSet", "web-1"),
                    json!({ "app": "web" }),
                    true,
                ),
            ),
            policy(
                Kind::CiliumClusterwideNetworkPolicy,
                "",
                "scrape",
                json!({
                    "endpointSelector": { "matchLabels": { "app": "web" } },
                    "ingress": [{ "fromEntities": ["cluster"] }],
                }),
            ),
            application("shop", "team", &[("apps", "Deployment", "shop", "web")]),
            application(
                "other",
                "team",
                &[("apps", "Deployment", "elsewhere", "api")],
            ),
        ];
        objects.extend(argo_cd_parents());
        let built = built(&objects);

        let GraphEvent::Snapshot { nodes, edges, .. } =
            view(&built, Some(&["shop".to_owned()][..]))
        else {
            panic!("a view is a snapshot");
        };
        let nodes: Vec<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(
            nodes,
            [
                "AppProject/argocd/team",
                "Application/argocd/shop",
                "ApplicationSet/argocd/apps",
                "CiliumClusterwideNetworkPolicy//scrape",
                "Deployment/shop/web",
                "Pod/shop/web-1-a",
                "ReplicaSet/shop/web-1",
                "ServiceAccount/shop/web",
            ]
        );
        let edges: Vec<_> = edges
            .iter()
            .map(|e| (e.from.as_str(), e.to.as_str(), e.rel))
            .collect();
        assert_eq!(
            edges,
            [
                (
                    "Application/argocd/shop",
                    "AppProject/argocd/team",
                    GraphRel::Project
                ),
                (
                    "Application/argocd/shop",
                    "Deployment/shop/web",
                    GraphRel::Manages
                ),
                (
                    "ApplicationSet/argocd/apps",
                    "Application/argocd/shop",
                    GraphRel::Owns
                ),
                (
                    "CiliumClusterwideNetworkPolicy//scrape",
                    "Pod/shop/web-1-a",
                    GraphRel::Selects
                ),
                (
                    "Deployment/shop/web",
                    "ReplicaSet/shop/web-1",
                    GraphRel::Owns
                ),
                (
                    "Pod/shop/web-1-a",
                    "ServiceAccount/shop/web",
                    GraphRel::RunsAs
                ),
                ("ReplicaSet/shop/web-1", "Pod/shop/web-1-a", GraphRel::Owns),
            ]
        );
        assert!(
            ids(&built).contains(&"Application/argocd/other"),
            "the whole graph still has it"
        );
    }

    fn claiming_pod(namespace: &str, name: &str, claim: &str) -> (Kind, Value) {
        (
            Kind::Pod,
            json!({
                "metadata": meta(namespace, name),
                "spec": { "volumes": [{ "name": "data", "persistentVolumeClaim": { "claimName": claim } }] },
            }),
        )
    }

    fn volume(name: &str, phase: &str, claim: Option<(&str, &str)>) -> (Kind, Value) {
        let claim_ref =
            claim.map(|(namespace, name)| json!({ "namespace": namespace, "name": name }));
        (
            Kind::PersistentVolume,
            json!({
                "metadata": { "name": name },
                "spec": { "storageClassName": "fast", "claimRef": claim_ref },
                "status": { "phase": phase },
            }),
        )
    }

    #[test]
    fn a_claimed_volume_and_its_class_join_the_claim() {
        let graph = built(&[
            claiming_pod("a", "db-0", "data-db-0"),
            claiming_pod("a", "db-1", "new"),
            (
                Kind::PersistentVolumeClaim,
                json!({ "metadata": meta("a", "data-db-0"), "spec": { "storageClassName": "fast", "volumeName": "pv-1" }, "status": { "phase": "Bound" } }),
            ),
            (
                Kind::PersistentVolumeClaim,
                json!({ "metadata": meta("a", "new"), "spec": { "storageClassName": "fast" }, "status": { "phase": "Pending" } }),
            ),
            volume("pv-1", "Bound", Some(("a", "data-db-0"))),
            volume("pv-2", "Bound", Some(("b", "other"))),
            volume("pv-3", "Available", None),
            (
                Kind::StorageClass,
                json!({ "metadata": { "name": "fast" }, "provisioner": "example.com/disk" }),
            ),
        ]);
        let claim = "PersistentVolumeClaim/a/data-db-0";
        assert!(has_edge(
            &graph,
            claim,
            "PersistentVolume//pv-1",
            GraphRel::Volume
        ));
        assert!(has_edge(
            &graph,
            "PersistentVolume//pv-1",
            "StorageClass//fast",
            GraphRel::Class
        ));
        assert!(!has_edge(
            &graph,
            claim,
            "StorageClass//fast",
            GraphRel::Class
        ));
        assert!(has_edge(
            &graph,
            "PersistentVolumeClaim/a/new",
            "StorageClass//fast",
            GraphRel::Class
        ));
        assert!(has_edge(
            &graph,
            "PersistentVolume//pv-3",
            "StorageClass//fast",
            GraphRel::Class
        ));
        assert!(
            !ids(&graph).contains(&"PersistentVolume//pv-2"),
            "a bound volume whose claim is not drawn is left out"
        );
        assert_eq!(
            node(&graph, "PersistentVolume//pv-1").status,
            GraphStatus::Nominal
        );
    }

    #[test]
    fn storage_refs_to_unlisted_or_unserved_kinds() {
        let objects = [
            claiming_pod("a", "db-0", "data"),
            (
                Kind::PersistentVolumeClaim,
                json!({ "metadata": meta("a", "data"), "spec": { "storageClassName": "fast", "volumeName": "pv-1" }, "status": { "phase": "Bound" } }),
            ),
        ];
        // Forbidden: the volume is a node without "Not found", and the claim keeps its fact.
        let forbidden = build(
            &store_of(
                &Kind::ALL,
                &[Kind::PersistentVolume, Kind::StorageClass],
                &objects,
            ),
            &NamespaceOverrides::default(),
        );
        let pv = node(&forbidden, "PersistentVolume//pv-1");
        assert_eq!(
            (pv.status, pv.status_text.as_deref()),
            (GraphStatus::Neutral, None)
        );
        assert!(node(&forbidden, "PersistentVolumeClaim/a/data")
            .facts
            .contains(&("Volume".to_owned(), "pv-1".to_owned())));
        assert!(forbidden.missing.contains(&"persistentvolumes".to_owned()));
        assert!(!ids(&forbidden).contains(&"StorageClass//fast"));
        // Not served (a fake or a trimmed discovery): no node and no edge for the volume.
        let unserved = build(
            &store_of(&[Kind::Pod, Kind::PersistentVolumeClaim], &[], &objects),
            &NamespaceOverrides::default(),
        );
        assert!(!ids(&unserved).contains(&"PersistentVolume//pv-1"));
        assert!(unserved.edges.iter().all(|e| e.rel != GraphRel::Volume));
    }

    #[test]
    fn an_autoscaler_and_tls_secrets_link_in_their_namespace() {
        let graph = built(&[
            (Kind::Deployment, json!({ "metadata": meta("a", "web") })),
            (
                Kind::HorizontalPodAutoscaler,
                json!({ "metadata": meta("a", "web"), "spec": { "scaleTargetRef": { "apiVersion": "apps/v1", "kind": "Deployment", "name": "web" }, "maxReplicas": 3 } }),
            ),
            (
                Kind::Ingress,
                json!({ "metadata": meta("a", "web"), "spec": { "ingressClassName": "nginx", "tls": [{ "secretName": "web-tls" }] } }),
            ),
            (
                Kind::Secret,
                json!({ "metadata": meta("a", "web-tls"), "type": "kubernetes.io/tls" }),
            ),
            (
                Kind::IngressClass,
                json!({ "metadata": { "name": "nginx" }, "spec": { "controller": "k8s.io/ingress-nginx" } }),
            ),
        ]);
        assert!(has_edge(
            &graph,
            "HorizontalPodAutoscaler/a/web",
            "Deployment/a/web",
            GraphRel::Scales
        ));
        assert!(has_edge(
            &graph,
            "Ingress/a/web",
            "Secret/a/web-tls",
            GraphRel::Tls
        ));
        assert!(has_edge(
            &graph,
            "Ingress/a/web",
            "IngressClass//nginx",
            GraphRel::Class
        ));
    }

    fn ingress(
        namespace: &str,
        name: &str,
        class: Option<&str>,
        address: Option<&str>,
    ) -> (Kind, Value) {
        let status = address.map(|a| {
            if a.parse::<std::net::IpAddr>().is_ok() {
                json!({ "loadBalancer": { "ingress": [{ "ip": a }] } })
            } else {
                json!({ "loadBalancer": { "ingress": [{ "hostname": a }] } })
            }
        });
        (
            Kind::Ingress,
            json!({ "metadata": meta(namespace, name), "spec": { "ingressClassName": class }, "status": status }),
        )
    }

    fn ingress_class(name: &str, default: bool) -> (Kind, Value) {
        (
            Kind::IngressClass,
            json!({
                "metadata": { "name": name, "annotations": { "ingressclass.kubernetes.io/is-default-class": if default { "true" } else { "false" } } },
                "spec": { "controller": "example.com/c" },
            }),
        )
    }

    fn balancer_service(namespace: &str, name: &str, address: &str) -> (Kind, Value) {
        (
            Kind::Service,
            json!({
                "metadata": meta(namespace, name),
                "spec": { "type": "LoadBalancer", "selector": { "app": name } },
                "status": { "loadBalancer": { "ingress": [{ "ip": address }] } },
            }),
        )
    }

    #[test]
    fn a_class_name_with_no_object_gives_no_edge() {
        let graph = built(&[
            claiming_pod("a", "db-0", "static"),
            (
                Kind::PersistentVolumeClaim,
                json!({ "metadata": meta("a", "static"), "spec": { "storageClassName": "manual" }, "status": { "phase": "Pending" } }),
            ),
            (
                Kind::PersistentVolume,
                json!({ "metadata": { "name": "pv-m" }, "spec": { "storageClassName": "manual" }, "status": { "phase": "Available" } }),
            ),
            ingress_class("other", true),
            (
                Kind::Ingress,
                json!({ "metadata": { "name": "legacy", "namespace": "a", "annotations": { "kubernetes.io/ingress.class": "nginx" } } }),
            ),
            ingress("a", "named", Some("gone"), None),
        ]);
        let classes: Vec<&GraphEdge> = graph
            .edges
            .iter()
            .filter(|e| e.rel == GraphRel::Class)
            .collect();
        assert!(classes.is_empty(), "{classes:?}");
        for id in [
            "StorageClass//manual",
            "IngressClass//nginx",
            "IngressClass//gone",
        ] {
            assert!(!ids(&graph).contains(&id), "{id} is not drawn");
        }
        assert!(node(&graph, "Ingress/a/legacy")
            .facts
            .contains(&("Class".to_owned(), "nginx".to_owned())));
    }

    #[test]
    fn an_ingress_without_a_class_takes_the_one_default() {
        let one = built(&[
            ingress_class("nginx", true),
            ingress_class("other", false),
            ingress("a", "web", None, None),
        ]);
        assert!(has_edge(
            &one,
            "Ingress/a/web",
            "IngressClass//nginx",
            GraphRel::Class
        ));
        let two = built(&[
            ingress_class("nginx", true),
            ingress_class("other", true),
            ingress("a", "web", None, None),
        ]);
        assert!(two
            .edges
            .iter()
            .all(|e| !(e.from == "Ingress/a/web" && e.rel == GraphRel::Class)));
        let named = built(&[
            ingress_class("nginx", true),
            ingress_class("other", false),
            ingress("a", "web", Some("other"), None),
        ]);
        assert!(has_edge(
            &named,
            "Ingress/a/web",
            "IngressClass//other",
            GraphRel::Class
        ));
        assert!(!has_edge(
            &named,
            "Ingress/a/web",
            "IngressClass//nginx",
            GraphRel::Class
        ));
    }

    #[test]
    fn a_class_controller_needs_exactly_one_matching_service() {
        let matched = built(&[
            ingress_class("nginx", false),
            ingress("shop", "web", Some("nginx"), Some("10.0.0.9")),
            balancer_service("ingress-nginx", "controller", "10.0.0.9"),
        ]);
        assert!(has_edge(
            &matched,
            "IngressClass//nginx",
            "Service/ingress-nginx/controller",
            GraphRel::Controller
        ));

        let by_hostname = built(&[
            ingress_class("nginx", false),
            ingress("shop", "web", Some("nginx"), Some("lb.example.com")),
            balancer_service("ingress-nginx", "controller", "10.0.0.9"),
        ]);
        assert!(by_hostname
            .edges
            .iter()
            .all(|e| e.rel != GraphRel::Controller));

        let shared = built(&[
            ingress_class("nginx", false),
            ingress("shop", "web", Some("nginx"), Some("10.0.0.9")),
            balancer_service("ingress-nginx", "controller", "10.0.0.9"),
            balancer_service("other", "proxy", "10.0.0.9"),
        ]);
        assert!(shared.edges.iter().all(|e| e.rel != GraphRel::Controller));

        let gateway = built(&[
            (Kind::GatewayClass, json!({ "metadata": { "name": "eg" } })),
            (
                Kind::Gateway,
                json!({ "metadata": meta("shop", "edge"), "spec": { "gatewayClassName": "eg" }, "status": { "addresses": [{ "value": "10.0.0.5" }] } }),
            ),
            balancer_service("envoy-gateway-system", "envoy-shop-edge", "10.0.0.5"),
        ]);
        assert!(has_edge(
            &gateway,
            "GatewayClass//eg",
            "Service/envoy-gateway-system/envoy-shop-edge",
            GraphRel::Controller
        ));
    }

    #[test]
    fn a_namespace_view_brings_in_storage_classes_and_controllers_without_widening() {
        let graph = built(&[
            claiming_pod("a", "db-0", "data"),
            (
                Kind::PersistentVolumeClaim,
                json!({ "metadata": meta("a", "data"), "spec": { "storageClassName": "fast", "volumeName": "pv-1" }, "status": { "phase": "Bound" } }),
            ),
            volume("pv-1", "Bound", Some(("a", "data"))),
            volume("pv-9", "Available", None),
            (
                Kind::StorageClass,
                json!({ "metadata": { "name": "fast" } }),
            ),
            ingress_class("nginx", false),
            ingress("a", "web", Some("nginx"), Some("10.0.0.9")),
            ingress("b", "api", Some("nginx"), Some("10.0.0.9")),
            balancer_service("ingress-nginx", "controller", "10.0.0.9"),
        ]);
        let event = view(&graph, Some(&["a".to_owned()][..]));
        let (nodes, _) = snapshot_ids(&event);
        for id in [
            "PersistentVolume//pv-1",
            "StorageClass//fast",
            "IngressClass//nginx",
            "Service/ingress-nginx/controller",
        ] {
            assert!(nodes.contains(&id), "{id} joins the view");
        }
        assert!(
            !nodes.contains(&"PersistentVolume//pv-9"),
            "a shared class is not expanded"
        );
        assert!(
            !nodes.contains(&"Ingress/b/api"),
            "a shared ingress class is not expanded"
        );
    }
}

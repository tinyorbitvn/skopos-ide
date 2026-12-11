//! A fake Kubernetes API server for tests. It speaks just enough of the API
//! for a real `kube` client to connect, discover, list, watch and write.

pub mod discovery;
pub mod objects;
pub mod proxy;

mod authz;
mod identity;
mod request_log;
mod tokens;

use std::collections::{BTreeMap, VecDeque};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Form, Path as UrlPath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

pub use authz::IdentityDenyRule;
pub use identity::ClientIdentity;
use objects::{
    default_resources, field_selector_matches, label_selector_matches, merge_patch, parse_path,
    Target,
};
pub use objects::{DenyRule, FakeResource};
pub use request_log::{RecordedRequest, UNKNOWN_TOKEN};

#[derive(Clone, Default)]
pub struct FakeKubeConfig {
    /// Every request gets 401.
    pub unauthorized: bool,
    /// Sleep before answering /version.
    pub version_delay: Duration,
    /// GET /api/v1/namespaces gets 403.
    pub forbid_namespace_list: bool,
    /// GET /api/v1/pods gets 403; namespaced still works.
    pub forbid_cluster_wide_pods: bool,
    /// SelfSubjectAccessReview returns allowed=false.
    pub deny_all_access_reviews: bool,
    /// Defaults to ["default", "kube-system"] when empty.
    pub namespaces: Vec<String>,
    /// Defaults to "v1.37.0".
    pub git_version: Option<String>,
    /// Discovery answers in the legacy format even when asked for the aggregated one.
    pub no_aggregated_discovery: bool,
    /// Matching requests get a real 403 and a not-allowed access review.
    pub deny: Vec<DenyRule>,
    /// Like `deny`, but only for requests without a namespace (cluster-wide).
    /// The rule's `namespace` is ignored.
    pub deny_cluster_wide: Vec<DenyRule>,
    /// SelfSubjectAccessReview and SelfSubjectRulesReview answer 500.
    pub fail_access_reviews: bool,
    /// The fake signer issues no certificate after approval, as on a managed cluster that
    /// does not sign `kubernetes.io/kube-apiserver-client` requests.
    pub no_csr_signer: bool,
    /// SelfSubjectRulesReview lists no rules and says `incomplete`, as when a webhook
    /// authorizer grants access.
    pub incomplete_rules_reviews: bool,
}

/// A SelfSubjectAccessReview the fake answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessReview {
    pub verb: String,
    pub resource: String,
    pub namespace: Option<String>,
}

/// A write the fake received, for tests that check what the client sent.
#[derive(Clone, Debug)]
pub struct WriteRequest {
    pub query: BTreeMap<String, String>,
    /// `Null` when the body is not JSON.
    pub body: Value,
}

#[derive(Clone)]
struct WatchEvent {
    rv: u64,
    plural: String,
    namespace: String,
    kind: &'static str,
    object: Value,
}

struct State_ {
    rv: u64,
    uid: u64,
    resources: BTreeMap<String, FakeResource>,
    /// plural -> (namespace, name) -> object. Cluster-scoped objects use "" as namespace.
    objects: BTreeMap<String, BTreeMap<(String, String), Value>>,
    history: Vec<WatchEvent>,
    counts: BTreeMap<String, usize>,
    watch_counts: BTreeMap<String, usize>,
    /// path -> the field selector of each list of it, oldest first.
    list_field_selectors: BTreeMap<String, Vec<Option<String>>>,
    access_reviews: Vec<AccessReview>,
    fail: BTreeMap<String, u16>,
    fail_discovery: Option<u16>,
    /// How long `/apis` holds its answer before it sends it.
    discovery_delay: Duration,
    /// How long a list of one namespace's objects waits before it is answered.
    namespaced_list_delay: Duration,
    /// How long a create of each plural waits before it is answered.
    create_delays: BTreeMap<String, Duration>,
    /// The lists of one namespace's objects waiting to be answered now, and the most ever.
    namespaced_lists: usize,
    most_namespaced_lists: usize,
    /// (namespace, name) of a pod -> scripted eviction failure and the answers left.
    eviction_failures: BTreeMap<(String, String), (u16, Option<usize>)>,
    /// Whether an accepted eviction leaves the pod in place.
    hold_evicted_pods: bool,
    /// (method, path) -> the writes received, oldest first.
    writes: BTreeMap<(String, String), Vec<WriteRequest>>,
    /// (plural, name) -> the status writes to that object get instead, and how many more
    /// times, or `None` for always.
    write_failures: BTreeMap<(String, String), (u16, Option<usize>)>,
    /// (plural, name) -> a finalizer put back after every write, as an admission policy would.
    kept_finalizers: BTreeMap<(String, String), String>,
    /// (namespace, pod, container) -> what the `log` subresource serves.
    logs: BTreeMap<LogKey, Vec<FakeLogLine>>,
    /// (namespace, pod, container) -> the status every log request gets instead.
    log_failures: BTreeMap<LogKey, u16>,
    /// The query of every log request, oldest first.
    log_requests: Vec<BTreeMap<String, String>>,
    /// path -> how many metadata-only lists (`as=PartialObjectMetadataList`) reached it.
    metadata_lists: BTreeMap<String, usize>,
    /// The Services the proxy reaches.
    proxies: BTreeMap<ProxyKey, ProxyHandler>,
    /// Every request that passed the rights check, served or not, oldest first.
    proxy_requests: BTreeMap<ProxyKey, Vec<ProxyRequest>>,
    /// `None` until a test serves metrics.k8s.io: every request to it answers 404.
    metrics_api: Option<MetricsApi>,
    /// OpenAPI v3 documents by index key (`api/v1`, `apis/apps/v1`). While it is empty,
    /// `/openapi/v3` answers 404.
    openapi: BTreeMap<String, OpenApiDocument>,
    /// The status `/livez` answers.
    livez_status: u16,
    /// The status `/readyz` answers.
    readyz_status: u16,
    /// The checks `/readyz?verbose` lists, in order, as (name, passed).
    readyz_checks: Vec<(String, bool)>,
    /// Node name -> what the kubelet behind `/api/v1/nodes/{name}/proxy/...` answers.
    node_proxies: BTreeMap<String, ProxyHandler>,
    /// The bearer tokens the fake accepts (`tokens.rs`).
    tokens: tokens::TokenState,
    /// Every request, oldest first (`request_log.rs`).
    request_log: Vec<request_log::RecordedRequest>,
    /// Identity deny rules and the groups the server may impersonate (`authz.rs`).
    authz: authz::AuthzState,
}

/// A served OpenAPI v3 document and the hash its URL carries.
struct OpenApiDocument {
    hash: String,
    body: Vec<u8>,
}

type LogKey = (String, String, String);

/// One line of a container's log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FakeLogLine {
    /// Exactly as a kubelet writes it, for example `2026-01-01T00:00:00.000000001Z`.
    pub timestamp: String,
    pub text: String,
}

impl FakeLogLine {
    pub fn new(timestamp: &str, text: &str) -> Self {
        FakeLogLine {
            timestamp: timestamp.to_string(),
            text: text.to_string(),
        }
    }
}

/// A request that reached a Service through the API server's proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyRequest {
    pub method: String,
    /// What follows `/proxy`, such as `/api/v1/query`. Empty for the bare proxy path.
    pub path: String,
    /// The query string's parameters for a GET, the form body's otherwise.
    pub params: BTreeMap<String, String>,
    pub content_type: Option<String>,
    /// The `X-Scope-OrgID` header, where Mimir reads the tenant.
    pub tenant: Option<String>,
}

/// What the fake's metrics.k8s.io serves.
#[derive(Default)]
struct MetricsApi {
    nodes: Vec<Value>,
    pods: Vec<Value>,
    /// Every metrics.k8s.io request answers this status instead.
    failure: Option<u16>,
    /// How long a list waits before it answers.
    delay: Duration,
}

/// What a served Service answers.
#[derive(Debug, Clone)]
pub struct ProxyReply {
    pub status: u16,
    pub body: String,
    /// How long the Service waits before it answers.
    pub delay: Duration,
}

impl ProxyReply {
    pub fn json(status: u16, body: Value) -> Self {
        Self::text(status, &body.to_string())
    }

    pub fn text(status: u16, body: &str) -> Self {
        Self {
            status,
            body: body.to_owned(),
            delay: Duration::ZERO,
        }
    }

    pub fn after(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

type ProxyHandler = Arc<dyn Fn(&ProxyRequest) -> ProxyReply + Send + Sync>;
/// (namespace, the Service segment of the proxy path, such as `prom:9090`).
type ProxyKey = (String, String);

#[derive(Clone)]
enum LogFeed {
    Line(LogKey, FakeLogLine),
    /// Ends the open follow streams of this container, as its death would.
    End(LogKey),
}

struct Inner {
    cfg: FakeKubeConfig,
    state: Mutex<State_>,
    events: broadcast::Sender<WatchEvent>,
    /// `None` ends every watch, `Some(plural)` ends the watches of that plural.
    stop_watches: broadcast::Sender<Option<String>>,
    open_watches: AtomicUsize,
    log_feed: broadcast::Sender<LogFeed>,
    open_logs: AtomicUsize,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State_> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn emit(&self, st: &mut State_, kind: &'static str, plural: &str, ns: &str, object: Value) {
        let ev = WatchEvent {
            rv: st.rv,
            plural: plural.to_string(),
            namespace: ns.to_string(),
            kind,
            object,
        };
        st.history.push(ev.clone());
        // No receivers is fine.
        let _ = self.events.send(ev);
    }

    /// Stores `obj` (which must carry metadata.name) and emits ADDED or MODIFIED.
    /// Returns the stored object and whether it was created.
    fn commit(&self, st: &mut State_, res: &FakeResource, mut obj: Value) -> (Value, bool) {
        let name = obj
            .pointer("/metadata/name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let ns = if res.namespaced {
            obj.pointer("/metadata/namespace")
                .and_then(Value::as_str)
                .unwrap_or("default")
                .to_string()
        } else {
            String::new()
        };
        let key = (ns.clone(), name.clone());
        let existing = st
            .objects
            .get(&res.plural)
            .and_then(|m| m.get(&key))
            .cloned();
        st.rv += 1;
        let rv = st.rv;
        obj["apiVersion"] = json!(res.api_version());
        obj["kind"] = json!(res.kind);
        if !obj["metadata"].is_object() {
            obj["metadata"] = json!({});
        }
        if res.namespaced {
            obj["metadata"]["namespace"] = json!(ns);
        }
        let uid = existing
            .as_ref()
            .and_then(|e| e.pointer("/metadata/uid"))
            .or_else(|| obj.pointer("/metadata/uid"))
            .and_then(Value::as_str)
            .filter(|u| !u.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                st.uid += 1;
                format!("00000000-0000-4000-8000-{:012x}", st.uid)
            });
        let created_at = existing
            .as_ref()
            .and_then(|e| e.pointer("/metadata/creationTimestamp"))
            .or_else(|| obj.pointer("/metadata/creationTimestamp"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| "2026-01-01T00:00:00Z".to_string());
        obj["metadata"]["uid"] = json!(uid);
        obj["metadata"]["creationTimestamp"] = json!(created_at);
        obj["metadata"]["resourceVersion"] = json!(rv.to_string());
        let kept = st
            .kept_finalizers
            .get(&(res.plural.clone(), name.clone()))
            .cloned();
        if let Some(kept) = kept {
            let mut finalizers = obj["metadata"]["finalizers"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if !finalizers.iter().any(|f| f.as_str() == Some(kept.as_str())) {
                finalizers.push(json!(kept));
                obj["metadata"]["finalizers"] = json!(finalizers);
            }
        }
        st.objects
            .entry(res.plural.clone())
            .or_default()
            .insert(key, obj.clone());
        let created = existing.is_none();
        self.emit(
            st,
            if created { "ADDED" } else { "MODIFIED" },
            &res.plural,
            &ns,
            obj.clone(),
        );
        (obj, created)
    }

    fn remove(&self, st: &mut State_, plural: &str, ns: &str, name: &str) -> Option<Value> {
        let mut obj = st
            .objects
            .get_mut(plural)?
            .remove(&(ns.to_string(), name.to_string()))?;
        st.rv += 1;
        obj["metadata"]["resourceVersion"] = json!(st.rv.to_string());
        self.emit(st, "DELETED", plural, ns, obj.clone());
        Some(obj)
    }

    fn denied(&self, verb: &str, plural: &str, ns: Option<&str>) -> bool {
        self.cfg.deny.iter().any(|d| d.matches(verb, plural, ns))
            || (ns.is_none()
                && self
                    .cfg
                    .deny_cluster_wide
                    .iter()
                    .any(|d| d.verb == verb && d.plural == plural))
    }

    /// Whether any rule limits this user, so a review for `*` is denied.
    fn limited(&self) -> bool {
        self.cfg.deny_all_access_reviews
            || !self.cfg.deny.is_empty()
            || !self.cfg.deny_cluster_wide.is_empty()
            || self.cfg.forbid_namespace_list
            || self.cfg.forbid_cluster_wide_pods
    }
}

type Shared = Arc<Inner>;

pub struct FakeKube {
    inner: Shared,
    addr: SocketAddr,
    task: JoinHandle<()>,
}

impl FakeKube {
    pub async fn start(cfg: FakeKubeConfig) -> anyhow::Result<FakeKube> {
        let (events, _) = broadcast::channel(1024);
        let (stop_watches, _) = broadcast::channel(16);
        let (log_feed, _) = broadcast::channel(1024);
        let names: Vec<String> = if cfg.namespaces.is_empty() {
            vec!["default".into(), "kube-system".into()]
        } else {
            cfg.namespaces.clone()
        };
        let resources: BTreeMap<String, FakeResource> = default_resources()
            .into_iter()
            .map(|r| (r.plural.clone(), r))
            .collect();
        let inner = Arc::new(Inner {
            cfg,
            state: Mutex::new(State_ {
                rv: 100,
                uid: 0,
                resources,
                objects: BTreeMap::new(),
                history: Vec::new(),
                counts: BTreeMap::new(),
                watch_counts: BTreeMap::new(),
                list_field_selectors: BTreeMap::new(),
                access_reviews: Vec::new(),
                fail: BTreeMap::new(),
                fail_discovery: None,
                discovery_delay: Duration::ZERO,
                namespaced_list_delay: Duration::ZERO,
                create_delays: BTreeMap::new(),
                namespaced_lists: 0,
                most_namespaced_lists: 0,
                eviction_failures: BTreeMap::new(),
                hold_evicted_pods: false,
                writes: BTreeMap::new(),
                write_failures: BTreeMap::new(),
                kept_finalizers: BTreeMap::new(),
                logs: BTreeMap::new(),
                log_failures: BTreeMap::new(),
                log_requests: Vec::new(),
                metadata_lists: BTreeMap::new(),
                proxies: BTreeMap::new(),
                proxy_requests: BTreeMap::new(),
                metrics_api: None,
                openapi: BTreeMap::new(),
                livez_status: 200,
                readyz_status: 200,
                readyz_checks: ["ping", "log", "etcd", "informer-sync"]
                    .into_iter()
                    .map(|name| (name.to_owned(), true))
                    .collect(),
                node_proxies: BTreeMap::new(),
                tokens: tokens::TokenState::default(),
                request_log: Vec::new(),
                authz: authz::AuthzState::default(),
            }),
            events,
            stop_watches,
            open_watches: AtomicUsize::new(0),
            log_feed,
            open_logs: AtomicUsize::new(0),
        });
        let fake_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = fake_listener.local_addr()?;
        let app = router(inner.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(fake_listener, app).await;
        });
        let fake = FakeKube { inner, addr, task };
        for n in names {
            fake.upsert(
                "namespaces",
                json!({
                    "metadata": { "name": n },
                    "spec": {},
                    "status": { "phase": "Active" },
                }),
            );
        }
        Ok(fake)
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn write_kubeconfig(&self, path: &Path, context: &str) -> anyhow::Result<()> {
        let doc = json!({
            "apiVersion": "v1",
            "kind": "Config",
            "current-context": context,
            "clusters": [{ "name": context, "cluster": { "server": self.url() } }],
            "users": [{ "name": context, "user": { "token": "fake-token" } }],
            "contexts": [{ "name": context, "context": { "cluster": context, "user": context } }],
        });
        // JSON is valid YAML, so the kubeconfig parser accepts it.
        std::fs::write(path, serde_json::to_vec_pretty(&doc)?)?;
        Ok(())
    }

    /// Advertises a resource in discovery from now on and serves it.
    pub fn serve_resource(&self, r: FakeResource) {
        self.inner.lock().resources.insert(r.plural.clone(), r);
    }

    /// Removes the resource from discovery and drops its objects. Requests get
    /// 404 and open watches of it end.
    pub fn remove_resource(&self, plural: &str) {
        {
            let mut st = self.inner.lock();
            st.resources.remove(plural);
            st.objects.remove(plural);
            st.history.retain(|e| e.plural != plural);
            st.fail.remove(plural);
        }
        let _ = self.inner.stop_watches.send(Some(plural.to_string()));
    }

    /// Creates or replaces an object: sets uid and resourceVersion and emits
    /// ADDED or MODIFIED. Panics when the plural is not served.
    pub fn upsert(&self, plural: &str, obj: Value) {
        let mut st = self.inner.lock();
        let Some(res) = st.resources.get(plural).cloned() else {
            panic!("upsert: resource {plural} is not served");
        };
        self.inner.commit(&mut st, &res, obj);
    }

    /// Records a decision on a CertificateSigningRequest as another approver would, and lets
    /// the fake signer act on an approval. Panics when the request does not exist.
    pub fn decide_csr(&self, name: &str, condition: &str, message: &str) {
        let mut st = self.inner.lock();
        let res = st
            .resources
            .get("certificatesigningrequests")
            .cloned()
            .expect("certificatesigningrequests is not served");
        let mut csr = st
            .objects
            .get(&res.plural)
            .and_then(|m| m.get(&(String::new(), name.to_owned())))
            .cloned()
            .unwrap_or_else(|| panic!("no request {name}"));
        if !csr["status"].is_object() {
            csr["status"] = json!({});
        }
        if !csr["status"]["conditions"].is_array() {
            csr["status"]["conditions"] = json!([]);
        }
        if let Some(all) = csr["status"]["conditions"].as_array_mut() {
            all.push(json!({
                "type": condition,
                "status": "True",
                "reason": "DecidedInTest",
                "message": message,
                "lastUpdateTime": "2026-11-22T00:00:00Z",
            }));
        }
        if !self.inner.cfg.no_csr_signer {
            sign_if_approved(&mut csr);
        }
        self.inner.commit(&mut st, &res, csr);
    }

    /// Deletes an object and emits DELETED. Unknown objects are ignored.
    pub fn delete(&self, plural: &str, namespace: Option<&str>, name: &str) {
        let mut st = self.inner.lock();
        self.inner
            .remove(&mut st, plural, namespace.unwrap_or(""), name);
    }

    /// Makes every watch and list of `plural` answer with this HTTP status
    /// until cleared with `None`.
    pub fn fail_watches_with(&self, plural: &str, http_status: Option<u16>) {
        let mut st = self.inner.lock();
        match http_status {
            Some(code) => st.fail.insert(plural.to_string(), code),
            None => st.fail.remove(plural),
        };
    }

    /// Makes the discovery documents (`/api`, `/apis` and each group version)
    /// answer with this HTTP status until cleared with `None`.
    pub fn fail_discovery_with(&self, http_status: Option<u16>) {
        self.inner.lock().fail_discovery = http_status;
    }

    /// Makes `/apis` hold each answer for `delay` after it has been built, so a change
    /// made meanwhile is not in it. `Duration::ZERO` clears it.
    pub fn delay_discovery(&self, delay: Duration) {
        self.inner.lock().discovery_delay = delay;
    }

    /// Makes every list of one namespace's objects wait `delay` before it is answered, so a
    /// test can see how many a client asks for at one time. `Duration::ZERO` clears it.
    pub fn delay_namespaced_lists(&self, delay: Duration) {
        self.inner.lock().namespaced_list_delay = delay;
    }

    /// Makes every create of `plural` wait `delay` before it is answered, so a test can act
    /// while the create is in flight.
    pub fn delay_creates(&self, plural: &str, delay: Duration) {
        self.inner
            .lock()
            .create_delays
            .insert(plural.to_owned(), delay);
    }

    /// The most lists of one namespace's objects that waited to be answered at one time.
    pub fn most_namespaced_lists_at_once(&self) -> usize {
        self.inner.lock().most_namespaced_lists
    }

    /// Makes evicting the pod fail with `http_status`, `times` times or, for
    /// `None`, always.
    pub fn fail_evictions_with(
        &self,
        namespace: &str,
        name: &str,
        http_status: u16,
        times: Option<usize>,
    ) {
        self.inner.lock().eviction_failures.insert(
            (namespace.to_string(), name.to_string()),
            (http_status, times),
        );
    }

    /// With `true`, an accepted eviction answers 201 but leaves the pod in place.
    pub fn hold_evicted_pods(&self, hold: bool) {
        self.inner.lock().hold_evicted_pods = hold;
    }

    /// Adds a pod and emits a watch ADDED event.
    pub fn add_pod(&self, namespace: &str, name: &str) {
        self.upsert("pods", pod_json(namespace, name));
    }

    /// Removes a pod and emits a watch DELETED event.
    pub fn delete_pod(&self, namespace: &str, name: &str) {
        self.delete("pods", Some(namespace), name);
    }

    /// Closes open watch streams.
    pub fn drop_watches(&self) {
        let _ = self.inner.stop_watches.send(None);
    }

    /// Sends a 410 ERROR event on the open watches of `plural`, as a server does
    /// when their resourceVersion has expired. The stream stays open.
    pub fn expire_watches(&self, plural: &str) {
        let mut st = self.inner.lock();
        st.rv += 1;
        let ev = WatchEvent {
            rv: st.rv,
            plural: plural.to_string(),
            namespace: String::new(),
            kind: "ERROR",
            object: json!({
                "kind": "Status",
                "apiVersion": "v1",
                "metadata": {},
                "status": "Failure",
                "message": "too old resource version",
                "reason": "Expired",
                "code": 410,
            }),
        };
        // Not in the history: a watch that resumes must not see it again.
        let _ = self.inner.events.send(ev);
    }

    pub fn request_count(&self, path: &str) -> usize {
        self.inner.lock().counts.get(path).copied().unwrap_or(0)
    }

    /// The SelfSubjectAccessReviews answered so far, oldest first.
    pub fn access_reviews(&self) -> Vec<AccessReview> {
        self.inner.lock().access_reviews.clone()
    }

    /// How many metadata-only lists reached `path`.
    pub fn metadata_list_count(&self, path: &str) -> usize {
        self.inner
            .lock()
            .metadata_lists
            .get(path)
            .copied()
            .unwrap_or(0)
    }

    /// How many watch requests reached `path`, without its lists.
    pub fn watch_request_count(&self, path: &str) -> usize {
        self.inner
            .lock()
            .watch_counts
            .get(path)
            .copied()
            .unwrap_or(0)
    }

    /// The field selector of each list that reached `path`, oldest first: `None` for a
    /// list that asked for every object.
    pub fn list_field_selectors(&self, path: &str) -> Vec<Option<String>> {
        self.inner
            .lock()
            .list_field_selectors
            .get(path)
            .cloned()
            .unwrap_or_default()
    }

    /// The writes that reached `path` with this method, oldest first.
    pub fn writes(&self, method: &str, path: &str) -> Vec<WriteRequest> {
        self.inner
            .lock()
            .writes
            .get(&(method.to_string(), path.to_string()))
            .cloned()
            .unwrap_or_default()
    }

    /// How many watch streams are open right now.
    pub fn open_watch_count(&self) -> usize {
        self.inner.open_watches.load(Ordering::SeqCst)
    }

    /// Makes every write to one object answer with this HTTP status until cleared with `None`.
    pub fn fail_writes_to(&self, plural: &str, name: &str, http_status: Option<u16>) {
        let key = (plural.to_string(), name.to_string());
        let mut st = self.inner.lock();
        match http_status {
            Some(code) => st.write_failures.insert(key, (code, None)),
            None => st.write_failures.remove(&key),
        };
    }

    /// Makes the next `times` writes to one object answer with this HTTP status, then lets
    /// writes through again. A refused write is still recorded in `writes`.
    pub fn fail_next_writes_to(&self, plural: &str, name: &str, http_status: u16, times: usize) {
        let key = (plural.to_string(), name.to_string());
        self.inner
            .lock()
            .write_failures
            .insert(key, (http_status, Some(times)));
    }

    /// Puts `finalizer` back on one object after every write to it, as a mutating admission
    /// policy or a quick controller would.
    pub fn keep_finalizer(&self, plural: &str, name: &str, finalizer: &str) {
        let key = (plural.to_string(), name.to_string());
        self.inner
            .lock()
            .kept_finalizers
            .insert(key, finalizer.to_string());
    }

    /// Appends to a container's log, and to the follow streams open on it.
    pub fn add_log_lines(
        &self,
        namespace: &str,
        pod: &str,
        container: &str,
        lines: &[FakeLogLine],
    ) {
        let key = log_key(namespace, pod, container);
        let mut st = self.inner.lock();
        for line in lines {
            st.logs.entry(key.clone()).or_default().push(line.clone());
            // No receivers is fine.
            let _ = self
                .inner
                .log_feed
                .send(LogFeed::Line(key.clone(), line.clone()));
        }
    }

    /// Ends the open follow streams of a container with a clean end of stream, which is
    /// what a client sees when the container dies or the connection is dropped.
    pub fn end_log_streams(&self, namespace: &str, pod: &str, container: &str) {
        let _ = self
            .inner
            .log_feed
            .send(LogFeed::End(log_key(namespace, pod, container)));
    }

    /// Makes every log request for a container answer with this HTTP status until
    /// cleared with `None`.
    pub fn fail_logs_with(
        &self,
        namespace: &str,
        pod: &str,
        container: &str,
        http_status: Option<u16>,
    ) {
        let key = log_key(namespace, pod, container);
        let mut st = self.inner.lock();
        match http_status {
            Some(code) => st.log_failures.insert(key, code),
            None => st.log_failures.remove(&key),
        };
    }

    /// The query of every log request received, oldest first.
    pub fn log_requests(&self) -> Vec<BTreeMap<String, String>> {
        self.inner.lock().log_requests.clone()
    }

    /// How many log streams are open right now.
    pub fn open_log_count(&self) -> usize {
        self.inner.open_logs.load(Ordering::SeqCst)
    }

    /// Serves `handler` behind `/api/v1/namespaces/{namespace}/services/{service}/proxy`.
    /// `service` is the path segment as a client writes it: `name:port` or
    /// `scheme:name:port`. Any other Service answers 404.
    pub fn serve_proxy(
        &self,
        namespace: &str,
        service: &str,
        handler: impl Fn(&ProxyRequest) -> ProxyReply + Send + Sync + 'static,
    ) {
        self.inner.lock().proxies.insert(
            (namespace.to_owned(), service.to_owned()),
            Arc::new(handler),
        );
    }

    /// Serves `handler` behind `/api/v1/nodes/{node}/proxy/...`, the kubelet's API. A node
    /// with no handler answers 404.
    pub fn serve_node_proxy(
        &self,
        node: &str,
        handler: impl Fn(&ProxyRequest) -> ProxyReply + Send + Sync + 'static,
    ) {
        self.inner
            .lock()
            .node_proxies
            .insert(node.to_owned(), Arc::new(handler));
    }

    /// The status `/livez` answers (200 by default).
    pub fn set_livez_status(&self, code: u16) {
        self.inner.lock().livez_status = code;
    }

    /// The status `/readyz` answers, verbose or not (200 by default).
    pub fn set_readyz_status(&self, code: u16) {
        self.inner.lock().readyz_status = code;
    }

    /// The checks `/readyz?verbose` lists, in order, as (name, passed).
    pub fn set_readyz_checks(&self, checks: &[(&str, bool)]) {
        self.inner.lock().readyz_checks = checks
            .iter()
            .map(|(name, passed)| ((*name).to_owned(), *passed))
            .collect();
    }

    /// Serves metrics.k8s.io `v1beta1` with these NodeMetrics and PodMetrics objects.
    pub fn serve_metrics_api(&self, nodes: Vec<Value>, pods: Vec<Value>) {
        let mut st = self.inner.lock();
        let api = st.metrics_api.get_or_insert_with(MetricsApi::default);
        api.nodes = nodes;
        api.pods = pods;
    }

    /// Makes every metrics.k8s.io list wait `delay` before it answers, as a metrics-server
    /// under load does. `Duration::ZERO` clears it.
    pub fn delay_metrics_api(&self, delay: Duration) {
        self.inner
            .lock()
            .metrics_api
            .get_or_insert_with(MetricsApi::default)
            .delay = delay;
    }

    /// Every metrics.k8s.io request, the group's document included, answers `code`, as an
    /// APIService that is registered but unavailable does (503).
    pub fn fail_metrics_api_with(&self, code: u16) {
        self.inner
            .lock()
            .metrics_api
            .get_or_insert_with(MetricsApi::default)
            .failure = Some(code);
    }

    /// Serves `doc` as the OpenAPI v3 document of `group_version` (`v1` or `apps/v1`) at
    /// `/openapi/v3/‹key›?hash=‹hex of its SHA-256›`, and lists that URL in `/openapi/v3`.
    /// Serving a group version again replaces its document under a new hash.
    pub fn serve_openapi_v3(&self, group_version: &str, doc: Value) {
        let key = if group_version.contains('/') {
            format!("apis/{group_version}")
        } else {
            format!("api/{group_version}")
        };
        let body = serde_json::to_vec(&doc).expect("a JSON value always serializes");
        let hash = Sha256::digest(&body)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        self.inner
            .lock()
            .openapi
            .insert(key, OpenApiDocument { hash, body });
    }

    /// The requests that reached `service` in `namespace`, oldest first.
    pub fn proxy_requests(&self, namespace: &str, service: &str) -> Vec<ProxyRequest> {
        self.inner
            .lock()
            .proxy_requests
            .get(&(namespace.to_owned(), service.to_owned()))
            .cloned()
            .unwrap_or_default()
    }

    pub async fn shutdown(self) {
        self.task.abort();
    }
}

fn log_key(namespace: &str, pod: &str, container: &str) -> LogKey {
    (
        namespace.to_string(),
        pod.to_string(),
        container.to_string(),
    )
}

impl Drop for FakeKube {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn pod_json(namespace: &str, name: &str) -> Value {
    json!({
        "metadata": { "name": name, "namespace": namespace },
        "spec": { "containers": [{ "name": "main", "image": "registry.k8s.io/pause:3.10" }] },
        "status": { "phase": "Running" },
    })
}

fn status(code: u16, reason: &str, message: &str) -> Response {
    let body = json!({
        "kind": "Status",
        "apiVersion": "v1",
        "metadata": {},
        "status": "Failure",
        "message": message,
        "reason": reason,
        "code": code,
    });
    let mut resp = (
        StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(body),
    )
        .into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    resp
}

fn status_for_code(code: u16) -> Response {
    let reason = match code {
        400 => "BadRequest",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "NotFound",
        409 => "Conflict",
        410 => "Expired",
        429 => "TooManyRequests",
        500 => "InternalError",
        503 => "ServiceUnavailable",
        _ => "Failure",
    };
    status(
        code,
        reason,
        &format!("injected failure with status {code}"),
    )
}

fn not_found() -> Response {
    status(
        404,
        "NotFound",
        "the server could not find the requested resource",
    )
}

fn json_ok(v: Value) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], v.to_string()).into_response()
}

fn json_code(code: StatusCode, v: Value) -> Response {
    (
        code,
        [(header::CONTENT_TYPE, "application/json")],
        v.to_string(),
    )
        .into_response()
}

fn router(inner: Shared) -> Router {
    Router::new()
        .route("/version", get(version))
        .route("/api", get(api))
        .route("/apis", get(apis))
        .route("/api/v1", get(group_version_doc))
        .route("/apis/{group}/{version}", get(group_version_doc))
        .route(
            "/apis/authorization.k8s.io/v1/selfsubjectaccessreviews",
            post(access_review),
        )
        .route(
            "/apis/authorization.k8s.io/v1/selfsubjectrulesreviews",
            post(rules_review),
        )
        .route(
            "/apis/authentication.k8s.io/v1/selfsubjectreviews",
            post(identity::self_subject_review),
        )
        .route(
            "/api/v1/namespaces/{namespace}/services/{service}/proxy",
            any(service_proxy),
        )
        .route(
            "/api/v1/namespaces/{namespace}/services/{service}/proxy/{*rest}",
            any(service_proxy),
        )
        .route("/apis/metrics.k8s.io/v1beta1", get(metrics_document))
        .route("/apis/metrics.k8s.io/v1beta1/nodes", get(node_metrics))
        .route("/apis/metrics.k8s.io/v1beta1/pods", get(pod_metrics))
        .route(
            "/apis/metrics.k8s.io/v1beta1/namespaces/{namespace}/pods",
            get(namespaced_pod_metrics),
        )
        .route("/livez", get(livez))
        .route("/readyz", get(readyz))
        .route("/api/v1/nodes/{name}/proxy/{*rest}", get(node_proxy))
        .route("/openapi/v3", get(openapi_index))
        .route("/openapi/v3/{*key}", get(openapi_document))
        .fallback(generic)
        .layer(middleware::from_fn_with_state(
            inner.clone(),
            count_and_auth,
        ))
        .with_state(inner)
}

async fn metrics_document(State(s): State<Shared>) -> Response {
    metrics_answer(&s, None, None)
}

/// `/openapi/v3`: the URL of each served document, or 404 while none is served.
async fn openapi_index(State(s): State<Shared>) -> Response {
    let st = s.lock();
    if st.openapi.is_empty() {
        return not_found();
    }
    let paths: serde_json::Map<String, Value> = st
        .openapi
        .iter()
        .map(|(key, doc)| {
            (
                key.clone(),
                json!({ "serverRelativeURL": openapi_url(key, &doc.hash) }),
            )
        })
        .collect();
    json_ok(json!({ "paths": paths }))
}

/// One served document. Another `hash` is redirected to the current URL, as the API server
/// does for a document that changed.
async fn openapi_document(
    State(s): State<Shared>,
    UrlPath(key): UrlPath<String>,
    Query(params): Params,
) -> Response {
    let st = s.lock();
    let Some(doc) = st.openapi.get(&key) else {
        return not_found();
    };
    match params.get("hash") {
        Some(hash) if *hash != doc.hash => (
            StatusCode::MOVED_PERMANENTLY,
            [(header::LOCATION, openapi_url(&key, &doc.hash))],
        )
            .into_response(),
        _ => (
            [(header::CONTENT_TYPE, "application/json")],
            doc.body.clone(),
        )
            .into_response(),
    }
}

fn openapi_url(key: &str, hash: &str) -> String {
    format!("/openapi/v3/{key}?hash={hash}")
}

async fn node_metrics(State(s): State<Shared>) -> Response {
    metrics_list(&s, "nodes", None).await
}

async fn pod_metrics(State(s): State<Shared>) -> Response {
    metrics_list(&s, "pods", None).await
}

async fn namespaced_pod_metrics(
    State(s): State<Shared>,
    UrlPath(namespace): UrlPath<String>,
) -> Response {
    metrics_list(&s, "pods", Some(&namespace)).await
}

/// A metrics.k8s.io list, after the delay a test asked for.
async fn metrics_list(s: &Shared, plural: &str, namespace: Option<&str>) -> Response {
    let delay = {
        let st = s.lock();
        st.metrics_api
            .as_ref()
            .map_or(Duration::ZERO, |api| api.delay)
    };
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    metrics_answer(s, Some(plural), namespace)
}

/// metrics.k8s.io: the group's document when `plural` is `None`, else a list.
fn metrics_answer(s: &Shared, plural: Option<&str>, namespace: Option<&str>) -> Response {
    let st = s.lock();
    let Some(api) = st.metrics_api.as_ref() else {
        return not_found();
    };
    if let Some(code) = api.failure {
        return status_for_code(code);
    }
    let Some(plural) = plural else {
        return json_ok(json!({
            "kind": "APIResourceList",
            "apiVersion": "v1",
            "groupVersion": "metrics.k8s.io/v1beta1",
            "resources": [
                { "name": "nodes", "singularName": "", "namespaced": false, "kind": "NodeMetrics", "verbs": ["get", "list"] },
                { "name": "pods", "singularName": "", "namespaced": true, "kind": "PodMetrics", "verbs": ["get", "list"] },
            ],
        }));
    };
    if s.denied("list", &format!("{plural}.metrics.k8s.io"), namespace) {
        return status(
            403,
            "Forbidden",
            &format!(
                "{plural}.metrics.k8s.io is forbidden: cannot list resource \"{plural}\" in API group \"metrics.k8s.io\""
            ),
        );
    }
    let (kind, items) = if plural == "nodes" {
        ("NodeMetricsList", &api.nodes)
    } else {
        ("PodMetricsList", &api.pods)
    };
    let items: Vec<&Value> = items
        .iter()
        .filter(|item| namespace.is_none_or(|ns| item["metadata"]["namespace"] == ns))
        .collect();
    json_ok(json!({
        "kind": kind,
        "apiVersion": "metrics.k8s.io/v1beta1",
        "metadata": {},
        "items": items,
    }))
}

async fn count_and_auth(State(s): State<Shared>, req: Request, next: Next) -> Response {
    {
        let mut st = s.lock();
        *st.counts.entry(req.uri().path().to_string()).or_insert(0) += 1;
    }
    request_log::record(&s, &req);
    if s.cfg.unauthorized {
        return status(401, "Unauthorized", "Unauthorized");
    }
    if let Some(refused) = tokens::authenticate(&s, req.headers()) {
        return refused;
    }
    let refused = {
        let st = s.lock();
        authz::refuse_impersonation(&st.authz, &st.tokens.user_of(req.headers()), req.headers())
    };
    if let Some(refused) = refused {
        return refused;
    }
    next.run(req).await
}

/// The API server's service proxy: `get` on `services/proxy` for GET, `create` otherwise.
/// `Form` reads the query string of a GET and the body of a form POST, so it comes last.
async fn service_proxy(
    State(s): State<Shared>,
    UrlPath(path): UrlPath<BTreeMap<String, String>>,
    method: Method,
    headers: HeaderMap,
    Form(params): Form<BTreeMap<String, String>>,
) -> Response {
    let namespace = path.get("namespace").cloned().unwrap_or_default();
    let service = path.get("service").cloned().unwrap_or_default();
    let verb = if method == Method::GET {
        "get"
    } else {
        "create"
    };
    if s.denied(verb, "services/proxy", Some(&namespace)) {
        return status(
            403,
            "Forbidden",
            &format!(
                "services \"{service}\" is forbidden: cannot {verb} resource \"services/proxy\" in the namespace \"{namespace}\""
            ),
        );
    }
    let services = FakeResource::new("", "v1", "Service", "services", true);
    let refused = authz::refuse(
        &s.lock().authz,
        &headers,
        &services,
        verb,
        "services/proxy",
        Some(namespace.as_str()),
        Some(service.as_str()),
    );
    if let Some(refused) = refused {
        return refused;
    }
    let request = ProxyRequest {
        method: method.to_string(),
        path: path
            .get("rest")
            .map(|rest| format!("/{rest}"))
            .unwrap_or_default(),
        params,
        content_type: headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        tenant: headers
            .get("x-scope-orgid")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
    };
    let key = (namespace, service);
    let handler = {
        let mut st = s.lock();
        st.proxy_requests
            .entry(key.clone())
            .or_default()
            .push(request.clone());
        st.proxies.get(&key).cloned()
    };
    let Some(handler) = handler else {
        return status(
            404,
            "NotFound",
            &format!("services \"{}\" not found", key.1),
        );
    };
    let reply = handler(&request);
    if !reply.delay.is_zero() {
        tokio::time::sleep(reply.delay).await;
    }
    (
        StatusCode::from_u16(reply.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        [(header::CONTENT_TYPE, "application/json")],
        reply.body,
    )
        .into_response()
}

async fn livez(State(s): State<Shared>) -> Response {
    let code = s.lock().livez_status;
    health_answer(code, "ok".to_owned())
}

/// `/readyz`: "ok", or with `?verbose` one line per check and a verdict, as a real server.
async fn readyz(State(s): State<Shared>, Query(q): Query<BTreeMap<String, String>>) -> Response {
    let st = s.lock();
    let body = if q.contains_key("verbose") {
        let mut lines: Vec<String> = st
            .readyz_checks
            .iter()
            .map(|(name, passed)| {
                if *passed {
                    format!("[+]{name} ok")
                } else {
                    format!("[-]{name} failed: reason withheld")
                }
            })
            .collect();
        let all_passed = st.readyz_checks.iter().all(|(_, passed)| *passed);
        lines.push(
            if all_passed {
                "readyz check passed"
            } else {
                "readyz check failed"
            }
            .to_owned(),
        );
        lines.join("\n") + "\n"
    } else {
        "ok".to_owned()
    };
    health_answer(st.readyz_status, body)
}

fn health_answer(code: u16, body: String) -> Response {
    (
        StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        body,
    )
        .into_response()
}

/// The API server's node proxy: `get` on `nodes/proxy`.
async fn node_proxy(
    State(s): State<Shared>,
    UrlPath(path): UrlPath<BTreeMap<String, String>>,
    headers: HeaderMap,
    Query(params): Query<BTreeMap<String, String>>,
) -> Response {
    let node = path.get("name").cloned().unwrap_or_default();
    if s.denied("get", "nodes/proxy", None) {
        return status(
            403,
            "Forbidden",
            &format!(
                "nodes \"{node}\" is forbidden: cannot get resource \"nodes/proxy\" in API group \"\" at the cluster scope"
            ),
        );
    }
    let request = ProxyRequest {
        method: "GET".to_owned(),
        path: path
            .get("rest")
            .map(|rest| format!("/{rest}"))
            .unwrap_or_default(),
        params,
        content_type: headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        tenant: None,
    };
    let handler = s.lock().node_proxies.get(&node).cloned();
    let Some(handler) = handler else {
        return status(404, "NotFound", &format!("nodes \"{node}\" not found"));
    };
    let reply = handler(&request);
    if !reply.delay.is_zero() {
        tokio::time::sleep(reply.delay).await;
    }
    (
        StatusCode::from_u16(reply.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        [(header::CONTENT_TYPE, "application/json")],
        reply.body,
    )
        .into_response()
}

async fn version(State(s): State<Shared>) -> Response {
    if !s.cfg.version_delay.is_zero() {
        tokio::time::sleep(s.cfg.version_delay).await;
    }
    let git = s
        .cfg
        .git_version
        .clone()
        .unwrap_or_else(|| "v1.37.0".to_string());
    let minor = git
        .trim_start_matches('v')
        .split('.')
        .nth(1)
        .unwrap_or("37")
        .to_string();
    json_ok(json!({
        "major": "1",
        "minor": minor,
        "gitVersion": git,
        "gitCommit": "fake",
        "gitTreeState": "clean",
        "buildDate": "2026-01-01T00:00:00Z",
        "goVersion": "go1.25",
        "compiler": "gc",
        "platform": "linux/amd64",
    }))
}

fn wants_aggregated(h: &HeaderMap) -> bool {
    h.get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("as=APIGroupDiscoveryList"))
}

fn aggregated(v: Value) -> Response {
    (
        [(header::CONTENT_TYPE, discovery::AGGREGATED_CONTENT_TYPE)],
        v.to_string(),
    )
        .into_response()
}

fn served(s: &Shared) -> Vec<FakeResource> {
    s.lock().resources.values().cloned().collect()
}

fn discovery_failure(s: &Shared) -> Option<Response> {
    s.lock().fail_discovery.map(status_for_code)
}

async fn api(State(s): State<Shared>, headers: HeaderMap) -> Response {
    if let Some(failure) = discovery_failure(&s) {
        return failure;
    }
    if !s.cfg.no_aggregated_discovery && wants_aggregated(&headers) {
        aggregated(discovery::aggregated_core(&served(&s)))
    } else {
        json_ok(discovery::legacy_api_versions())
    }
}

async fn apis(State(s): State<Shared>, headers: HeaderMap) -> Response {
    let answer = apis_answer(&s, &headers);
    let delay = s.lock().discovery_delay;
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    answer
}

fn apis_answer(s: &Shared, headers: &HeaderMap) -> Response {
    if let Some(failure) = discovery_failure(s) {
        return failure;
    }
    let rs = served(s);
    if !s.cfg.no_aggregated_discovery && wants_aggregated(headers) {
        aggregated(discovery::aggregated_apis(&rs))
    } else {
        json_ok(discovery::legacy_api_group_list(&rs))
    }
}

async fn group_version_doc(State(s): State<Shared>, uri: Uri) -> Response {
    if let Some(failure) = discovery_failure(&s) {
        return failure;
    }
    let segs: Vec<&str> = uri.path().trim_matches('/').split('/').collect();
    let (group, version) = match segs.as_slice() {
        ["api", v] => ("", *v),
        ["apis", g, v] => (*g, *v),
        _ => return not_found(),
    };
    match discovery::resource_list(&served(&s), group, version) {
        Some(doc) => json_ok(doc),
        None => not_found(),
    }
}

type Params = Query<BTreeMap<String, String>>;

fn forbidden(res: &FakeResource, verb: &str, ns: Option<&str>) -> Response {
    let scope = match ns {
        Some(n) => format!("in the namespace \"{n}\""),
        None => "at the cluster scope".to_string(),
    };
    status(
        403,
        "Forbidden",
        &format!(
            "{} is forbidden: User \"fake\" cannot {verb} resource \"{}\" in API group \"{}\" {scope}",
            res.plural, res.plural, res.group
        ),
    )
}

fn request_verb(method: &Method, has_name: bool, watch: bool) -> Option<&'static str> {
    Some(match (method.as_str(), has_name) {
        ("GET", false) if watch => "watch",
        ("GET", false) => "list",
        ("GET", true) => "get",
        ("POST", false) | ("POST", true) => "create",
        ("PUT", true) => "update",
        ("PATCH", true) => "patch",
        ("DELETE", true) => "delete",
        _ => return None,
    })
}

async fn generic(
    State(s): State<Shared>,
    method: Method,
    uri: Uri,
    Query(q): Params,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if method != Method::GET {
        let write = WriteRequest {
            query: q.clone(),
            body: serde_json::from_slice(&body).unwrap_or(Value::Null),
        };
        s.lock()
            .writes
            .entry((method.to_string(), uri.path().to_string()))
            .or_default()
            .push(write);
    }
    let Some(t) = parse_path(uri.path()) else {
        return not_found();
    };
    let res = s
        .lock()
        .resources
        .get(&t.plural)
        .filter(|r| r.group == t.group && r.version == t.version)
        .cloned();
    let Some(res) = res else {
        return not_found();
    };
    if (t.namespace.is_some() && !res.namespaced)
        || (t.name.is_some() && res.namespaced && t.namespace.is_none())
    {
        return not_found();
    }
    let watch = q.get("watch").is_some_and(|v| v == "true" || v == "1");
    let named_post = method == Method::POST && t.name.is_some() && t.subresource.is_none();
    let verb = if named_post {
        None
    } else {
        request_verb(&method, t.name.is_some(), watch)
    };
    let Some(verb) = verb else {
        return status(
            405,
            "MethodNotAllowed",
            "method not supported for this path",
        );
    };
    let ns = t.namespace.as_deref();
    let legacy_forbid = (res.plural == "namespaces"
        && t.name.is_none()
        && verb == "list"
        && s.cfg.forbid_namespace_list)
        || (res.plural == "pods"
            && ns.is_none()
            && t.name.is_none()
            && verb == "list"
            && s.cfg.forbid_cluster_wide_pods);
    let denied_plural = match &t.subresource {
        Some(sub) => format!("{}/{sub}", res.plural),
        None => res.plural.clone(),
    };
    if legacy_forbid || s.denied(verb, &denied_plural, ns) {
        return forbidden(&res, verb, ns);
    }
    let refused = authz::refuse(
        &s.lock().authz,
        &headers,
        &res,
        verb,
        &denied_plural,
        ns,
        t.name.as_deref(),
    );
    if let Some(refused) = refused {
        return refused;
    }
    if !matches!(verb, "get" | "list" | "watch") {
        if let Some(name) = t.name.as_deref() {
            let key = (res.plural.clone(), name.to_string());
            let failure =
                s.lock()
                    .write_failures
                    .get_mut(&key)
                    .and_then(|(code, left)| match left {
                        Some(0) => None,
                        Some(n) => {
                            *n -= 1;
                            Some(*code)
                        }
                        None => Some(*code),
                    });
            if let Some(code) = failure {
                return status_for_code(code);
            }
        }
    }
    if let Some(sub) = t.subresource.as_deref() {
        return subresource(&s, &res, &t, sub, &method, &headers, &body, &q);
    }
    if t.name.is_none() && method == Method::GET {
        let failure = s.lock().fail.get(&res.plural).copied();
        if let Some(code) = failure {
            return status_for_code(code);
        }
    }
    if verb == "list" && t.namespace.is_some() {
        let delay = {
            let mut st = s.lock();
            st.namespaced_lists += 1;
            st.most_namespaced_lists = st.most_namespaced_lists.max(st.namespaced_lists);
            st.namespaced_list_delay
        };
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        s.lock().namespaced_lists -= 1;
    }
    if verb == "create" {
        let delay = s.lock().create_delays.get(&res.plural).copied();
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
    }
    match verb {
        "list" => list(&s, &res, &t, &q, &headers, uri.path()),
        "watch" => watch_response(s, &res, &t, uri.path(), &q),
        "get" => get_one(&s, &res, &t),
        "create" => create(&s, &res, &t, &body),
        "update" => update(&s, &res, &t, &body),
        "patch" => patch(&s, &res, &t, &headers, &body, &q),
        _ => delete_one(&s, &res, &t, &body),
    }
}

fn has_condition(csr: &Value, kind: &str) -> bool {
    csr.pointer("/status/conditions")
        .and_then(Value::as_array)
        .is_some_and(|all| {
            all.iter()
                .any(|c| c["type"] == kind && c["status"] == "True")
        })
}

/// Plays the cluster's signer. An approved request gets a certificate for its own key,
/// signed by a throwaway CA. The certificate is valid until 2030-01-01 whatever the
/// request asked for, as a signer that caps lifetimes would do.
fn sign_if_approved(csr: &mut Value) {
    if !has_condition(csr, "Approved")
        || has_condition(csr, "Denied")
        || has_condition(csr, "Failed")
        || csr.pointer("/status/certificate").is_some()
    {
        return;
    }
    let certificate = csr
        .pointer("/spec/request")
        .and_then(Value::as_str)
        .and_then(|text| STANDARD.decode(text).ok())
        .and_then(|pem| String::from_utf8(pem).ok())
        .and_then(|pem| issue(&pem).ok());
    match certificate {
        Some(pem) => csr["status"]["certificate"] = json!(STANDARD.encode(pem)),
        None => {
            if !csr["status"]["conditions"].is_array() {
                csr["status"]["conditions"] = json!([]);
            }
            if let Some(all) = csr["status"]["conditions"].as_array_mut() {
                all.push(json!({
                    "type": "Failed",
                    "status": "True",
                    "reason": "FakeSignerFailed",
                    "message": "the fake signer cannot read the request",
                }));
            }
        }
    }
}

fn issue(request_pem: &str) -> Result<String, rcgen::Error> {
    let mut request = rcgen::CertificateSigningRequestParams::from_pem(request_pem)?;
    request.params.not_before = rcgen::date_time_ymd(2025, 1, 1);
    request.params.not_after = rcgen::date_time_ymd(2030, 1, 1);
    let mut ca = rcgen::CertificateParams::default();
    ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let issuer = rcgen::Issuer::new(ca, rcgen::KeyPair::generate()?);
    Ok(request.signed_by(&issuer)?.pem())
}

/// The subresources the fake knows: `approval`, `scale`, `eviction`, `token` and `log`.
#[allow(clippy::too_many_arguments)]
fn subresource(
    s: &Shared,
    res: &FakeResource,
    t: &Target,
    sub: &str,
    method: &Method,
    headers: &HeaderMap,
    body: &[u8],
    q: &BTreeMap<String, String>,
) -> Response {
    let key = key_of(res, t);
    match (sub, method.as_str(), res.plural.as_str()) {
        ("log", "GET", "pods") => pod_log(s, res, &key, q),
        ("token", "POST", "serviceaccounts") => {
            let st = s.lock();
            let exists = st
                .objects
                .get(&res.plural)
                .is_some_and(|m| m.contains_key(&key));
            if !exists {
                return not_found_object(res, &key.1);
            }
            let spec = serde_json::from_slice::<Value>(body)
                .ok()
                .and_then(|doc| doc.get("spec").cloned())
                .unwrap_or(Value::Null);
            json_ok(json!({
                "kind": "TokenRequest",
                "apiVersion": "authentication.k8s.io/v1",
                "metadata": { "name": key.1, "namespace": key.0 },
                "spec": spec,
                "status": {
                    "token": format!("fake-token-{}", key.1),
                    "expirationTimestamp": "2030-01-01T00:00:00Z",
                },
            }))
        }
        ("approval", "PUT", "certificatesigningrequests") => {
            let doc = match parse_object(body) {
                Ok(v) => v,
                Err(r) => return *r,
            };
            let mut st = s.lock();
            let Some(mut current) = st
                .objects
                .get(&res.plural)
                .and_then(|m| m.get(&key))
                .cloned()
            else {
                return not_found_object(res, &key.1);
            };
            let sent = doc
                .pointer("/metadata/resourceVersion")
                .and_then(Value::as_str);
            let now = current
                .pointer("/metadata/resourceVersion")
                .and_then(Value::as_str);
            if sent.is_some_and(|rv| Some(rv) != now) {
                return conflict(res, &key.1);
            }
            if !current["status"].is_object() {
                current["status"] = json!({});
            }
            current["status"]["conditions"] = doc
                .pointer("/status/conditions")
                .cloned()
                .unwrap_or_else(|| json!([]));
            if !s.cfg.no_csr_signer {
                sign_if_approved(&mut current);
            }
            let (stored, _) = s.commit(&mut st, res, current);
            json_ok(stored)
        }
        ("scale", "PATCH", "deployments" | "statefulsets" | "replicasets") => {
            let is_merge = headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|c| c.contains("merge-patch"));
            if !is_merge {
                return status(415, "UnsupportedMediaType", "unsupported patch type");
            }
            let doc = match parse_object(body) {
                Ok(v) => v,
                Err(r) => return *r,
            };
            let mut st = s.lock();
            let Some(mut current) = st
                .objects
                .get(&res.plural)
                .and_then(|m| m.get(&key))
                .cloned()
            else {
                return not_found_object(res, &key.1);
            };
            let replicas = doc
                .pointer("/spec/replicas")
                .cloned()
                .unwrap_or(Value::Null);
            if !current["spec"].is_object() {
                current["spec"] = json!({});
            }
            current["spec"]["replicas"] = replicas.clone();
            s.commit(&mut st, res, current);
            json_ok(json!({
                "kind": "Scale",
                "apiVersion": "autoscaling/v1",
                "metadata": { "name": key.1, "namespace": key.0 },
                "spec": { "replicas": replicas },
            }))
        }
        ("eviction", "POST", "pods") => {
            let mut st = s.lock();
            let failure = st
                .eviction_failures
                .get_mut(&key)
                .and_then(|(code, left)| match left {
                    Some(0) => None,
                    Some(n) => {
                        *n -= 1;
                        Some(*code)
                    }
                    None => Some(*code),
                });
            if let Some(code) = failure {
                return if code == 429 {
                    status(
                        429,
                        "TooManyRequests",
                        "Cannot evict pod as it would violate the pod's disruption budget.",
                    )
                } else {
                    status_for_code(code)
                };
            }
            let Some(current) = st.objects.get(&res.plural).and_then(|m| m.get(&key)) else {
                return not_found_object(res, &key.1);
            };
            let wanted_uid = serde_json::from_slice::<Value>(body).ok().and_then(|doc| {
                doc.pointer("/deleteOptions/preconditions/uid")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
            let found_uid = current.pointer("/metadata/uid").and_then(Value::as_str);
            if wanted_uid.is_some_and(|uid| found_uid != Some(uid.as_str())) {
                return status(409, "Conflict", "Precondition failed: the UID differs");
            }
            if !st.hold_evicted_pods {
                s.remove(&mut st, &res.plural, &key.0, &key.1);
            }
            json_code(
                StatusCode::CREATED,
                json!({ "kind": "Status", "apiVersion": "v1", "status": "Success", "metadata": {} }),
            )
        }
        _ => not_found(),
    }
}

fn not_found_object(res: &FakeResource, name: &str) -> Response {
    status(
        404,
        "NotFound",
        &format!("{} \"{name}\" not found", res.plural),
    )
}

fn key_of(res: &FakeResource, t: &Target) -> (String, String) {
    (
        if res.namespaced {
            t.namespace.clone().unwrap_or_default()
        } else {
            String::new()
        },
        t.name.clone().unwrap_or_default(),
    )
}

fn selected(obj: &Value, q: &BTreeMap<String, String>) -> bool {
    q.get("labelSelector")
        .is_none_or(|sel| label_selector_matches(sel, obj))
        && q.get("fieldSelector")
            .is_none_or(|sel| field_selector_matches(sel, obj))
}

/// A real API server leaves `kind` and `apiVersion` out of list items.
fn list_item(obj: &Value) -> Value {
    let mut item = obj.clone();
    if let Some(fields) = item.as_object_mut() {
        fields.remove("kind");
        fields.remove("apiVersion");
    }
    item
}

/// The Accept header of kube's `list_metadata`.
fn wants_metadata_only(headers: &HeaderMap) -> bool {
    headers
        .get_all(axum::http::header::ACCEPT)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| value.contains("as=PartialObjectMetadataList"))
}

fn list(
    s: &Shared,
    res: &FakeResource,
    t: &Target,
    q: &BTreeMap<String, String>,
    headers: &HeaderMap,
    path: &str,
) -> Response {
    let metadata_only = wants_metadata_only(headers);
    let mut st = s.lock();
    if metadata_only {
        *st.metadata_lists.entry(path.to_string()).or_insert(0) += 1;
    }
    st.list_field_selectors
        .entry(path.to_string())
        .or_default()
        .push(q.get("fieldSelector").cloned());
    let mut items: Vec<Value> = st
        .objects
        .get(&res.plural)
        .map(|m| {
            m.iter()
                .filter(|((ns, _), _)| t.namespace.as_deref().is_none_or(|n| n == ns))
                .map(|(_, o)| o)
                .filter(|o| selected(o, q))
                .map(list_item)
                .collect()
        })
        .unwrap_or_default();
    let mut metadata = json!({ "resourceVersion": st.rv.to_string() });
    // A real server pages at `limit` and hands out a token for the rest. The fake's
    // token is the offset of the next item, so a client that pages (kube's watcher
    // asks for 500) gets every object.
    let offset = q
        .get("continue")
        .and_then(|c| c.strip_prefix("fake-continue-"))
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(0)
        .min(items.len());
    items.drain(..offset);
    let limit = q
        .get("limit")
        .and_then(|l| l.parse::<usize>().ok())
        .filter(|l| *l > 0 && items.len() > *l);
    if let Some(limit) = limit {
        metadata["continue"] = json!(format!("fake-continue-{}", offset + limit));
        metadata["remainingItemCount"] = json!(items.len() - limit);
        items.truncate(limit);
    }
    if metadata_only {
        let items: Vec<Value> = items
            .into_iter()
            .map(|item| json!({ "metadata": item["metadata"].clone() }))
            .collect();
        return json_ok(json!({
            "apiVersion": "meta.k8s.io/v1",
            "kind": "PartialObjectMetadataList",
            "metadata": metadata,
            "items": items,
        }));
    }
    json_ok(json!({
        "apiVersion": res.api_version(),
        "kind": format!("{}List", res.kind),
        "metadata": metadata,
        "items": items,
    }))
}

fn get_one(s: &Shared, res: &FakeResource, t: &Target) -> Response {
    let key = key_of(res, t);
    let st = s.lock();
    match st.objects.get(&res.plural).and_then(|m| m.get(&key)) {
        Some(o) => json_ok(o.clone()),
        None => not_found_object(res, &key.1),
    }
}

fn parse_object(body: &[u8]) -> Result<Value, Box<Response>> {
    match serde_json::from_slice::<Value>(body) {
        Ok(v) if v.is_object() => Ok(v),
        _ => Err(Box::new(status(
            400,
            "BadRequest",
            "the request body is not a JSON object",
        ))),
    }
}

fn check_namespace(obj: &Value, t: &Target) -> Result<(), Box<Response>> {
    let body_ns = obj.pointer("/metadata/namespace").and_then(Value::as_str);
    match (body_ns, t.namespace.as_deref()) {
        (Some(b), Some(p)) if !b.is_empty() && b != p => Err(Box::new(status(
            400,
            "BadRequest",
            "the namespace of the provided object does not match the namespace sent on the request",
        ))),
        _ => Ok(()),
    }
}

fn set_identity(obj: &mut Value, res: &FakeResource, t: &Target, name: &str) {
    if !obj["metadata"].is_object() {
        obj["metadata"] = json!({});
    }
    obj["metadata"]["name"] = json!(name);
    if res.namespaced {
        obj["metadata"]["namespace"] = json!(t.namespace.clone().unwrap_or_default());
    }
}

fn conflict(res: &FakeResource, name: &str) -> Response {
    status(
        409,
        "Conflict",
        &format!(
            "Operation cannot be fulfilled on {} \"{name}\": the object has been modified; please apply your changes to the latest version and try again",
            res.plural
        ),
    )
}

fn create(s: &Shared, res: &FakeResource, t: &Target, body: &[u8]) -> Response {
    let mut obj = match parse_object(body) {
        Ok(o) => o,
        Err(r) => return *r,
    };
    if let Err(r) = check_namespace(&obj, t) {
        return *r;
    }
    let mut st = s.lock();
    let name = match obj.pointer("/metadata/name").and_then(Value::as_str) {
        Some(n) if !n.is_empty() => n.to_string(),
        _ => match obj
            .pointer("/metadata/generateName")
            .and_then(Value::as_str)
        {
            Some(prefix) => {
                st.uid += 1;
                format!("{prefix}{:05x}", st.uid)
            }
            None => {
                return status(
                    422,
                    "Invalid",
                    "metadata.name or metadata.generateName is required",
                )
            }
        },
    };
    set_identity(&mut obj, res, t, &name);
    let key = (key_of(res, t).0, name.clone());
    if st
        .objects
        .get(&res.plural)
        .is_some_and(|m| m.contains_key(&key))
    {
        return status(
            409,
            "AlreadyExists",
            &format!("{} \"{name}\" already exists", res.plural),
        );
    }
    let (stored, _) = s.commit(&mut st, res, obj);
    json_code(StatusCode::CREATED, stored)
}

fn update(s: &Shared, res: &FakeResource, t: &Target, body: &[u8]) -> Response {
    let mut obj = match parse_object(body) {
        Ok(o) => o,
        Err(r) => return *r,
    };
    if let Err(r) = check_namespace(&obj, t) {
        return *r;
    }
    let key = key_of(res, t);
    let mut st = s.lock();
    let Some(current) = st
        .objects
        .get(&res.plural)
        .and_then(|m| m.get(&key))
        .cloned()
    else {
        return not_found_object(res, &key.1);
    };
    if let Some(name) = obj.pointer("/metadata/name").and_then(Value::as_str) {
        if name != key.1 {
            return status(
                400,
                "BadRequest",
                "the name of the object does not match the name on the URL",
            );
        }
    }
    let sent = obj
        .pointer("/metadata/resourceVersion")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty());
    if sent.is_some_and(|v| {
        Some(v)
            != current
                .pointer("/metadata/resourceVersion")
                .and_then(Value::as_str)
    }) {
        return conflict(res, &key.1);
    }
    set_identity(&mut obj, res, t, &key.1);
    obj["metadata"]["uid"] = current["metadata"]["uid"].clone();
    let (stored, _) = s.commit(&mut st, res, obj);
    json_ok(stored)
}

/// A merge patch or a server-side apply. With `dryRun=All` the answer is what would be stored,
/// and nothing is stored or sent to watches (R7).
fn patch(
    s: &Shared,
    res: &FakeResource,
    t: &Target,
    headers: &HeaderMap,
    body: &[u8],
    q: &BTreeMap<String, String>,
) -> Response {
    let dry_run = q.get("dryRun").is_some_and(|v| v == "All");
    let ctype = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let apply = ctype.contains("apply-patch");
    let patch_doc: Value = if apply {
        match serde_yaml_ng::from_slice::<Value>(body) {
            Ok(v) if v.is_object() => v,
            _ => return status(400, "BadRequest", "the apply patch is not a YAML mapping"),
        }
    } else if ctype.contains("merge-patch") {
        match parse_object(body) {
            Ok(v) => v,
            Err(r) => return *r,
        }
    } else {
        return status(
            415,
            "UnsupportedMediaType",
            "unsupported patch type; use apply-patch+yaml or merge-patch+json",
        );
    };
    if let Err(r) = check_namespace(&patch_doc, t) {
        return *r;
    }
    let key = key_of(res, t);
    let mut st = s.lock();
    let current = st
        .objects
        .get(&res.plural)
        .and_then(|m| m.get(&key))
        .cloned();
    let sent_rv = patch_doc
        .pointer("/metadata/resourceVersion")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    let mut patch_doc = patch_doc;
    if let Some(m) = patch_doc.get_mut("metadata").and_then(Value::as_object_mut) {
        m.remove("resourceVersion");
        m.remove("managedFields");
    }
    // A real API server refuses to change a uid, which is what makes a uid in a patch act
    // as a precondition.
    if let Some(found) = current
        .as_ref()
        .and_then(|o| o.pointer("/metadata/uid"))
        .and_then(Value::as_str)
    {
        let sent = patch_doc.pointer("/metadata/uid").and_then(Value::as_str);
        if sent.is_some_and(|sent| sent != found) {
            return status(422, "Invalid", "metadata.uid: field is immutable");
        }
    }
    let Some(current) = current else {
        if !apply {
            return not_found_object(res, &key.1);
        }
        // A server-side apply that would create the object also needs `create`.
        if s.denied("create", &res.plural, t.namespace.as_deref()) {
            return forbidden(res, "create", t.namespace.as_deref());
        }
        if let Some(refused) = authz::refuse(
            &st.authz,
            headers,
            res,
            "create",
            &res.plural,
            t.namespace.as_deref(),
            Some(key.1.as_str()),
        ) {
            return refused;
        }
        let mut obj = patch_doc;
        set_identity(&mut obj, res, t, &key.1);
        if dry_run {
            obj["apiVersion"] = json!(res.api_version());
            obj["kind"] = json!(res.kind);
            return json_code(StatusCode::CREATED, obj);
        }
        let (stored, _) = s.commit(&mut st, res, obj);
        return json_code(StatusCode::CREATED, stored);
    };
    let current_rv = current
        .pointer("/metadata/resourceVersion")
        .and_then(Value::as_str)
        .map(str::to_string);
    if sent_rv.is_some() && sent_rv != current_rv {
        return conflict(res, &key.1);
    }
    let mut merged = current.clone();
    merge_patch(&mut merged, &patch_doc);
    set_identity(&mut merged, res, t, &key.1);
    merged["metadata"]["uid"] = current["metadata"]["uid"].clone();
    merged["metadata"]["resourceVersion"] = current["metadata"]["resourceVersion"].clone();
    if merged == current {
        return json_ok(current);
    }
    if dry_run {
        return json_ok(merged);
    }
    let (stored, _) = s.commit(&mut st, res, merged);
    json_ok(stored)
}

fn delete_one(s: &Shared, res: &FakeResource, t: &Target, body: &[u8]) -> Response {
    let key = key_of(res, t);
    let mut st = s.lock();
    let options = serde_json::from_slice::<Value>(body).ok();
    let found = st.objects.get(&res.plural).and_then(|m| m.get(&key));
    for (field, label) in [("uid", "UID"), ("resourceVersion", "ResourceVersion")] {
        let wanted = options
            .as_ref()
            .and_then(|doc| doc.pointer(&format!("/preconditions/{field}")))
            .and_then(Value::as_str);
        let stored = found
            .and_then(|o| o.pointer(&format!("/metadata/{field}")))
            .and_then(Value::as_str);
        if let (Some(wanted), Some(stored)) = (wanted, stored) {
            if wanted != stored {
                return status(
                    409,
                    "Conflict",
                    &format!(
                        "Precondition failed: {label} in precondition: {wanted}, {label} in object meta: {stored}"
                    ),
                );
            }
        }
    }
    match s.remove(&mut st, &res.plural, &key.0, &key.1) {
        Some(o) => json_ok(o),
        None => not_found_object(res, &key.1),
    }
}

/// Counts a watch stream as open for as long as its response body lives.
struct OpenWatch(Shared);

impl OpenWatch {
    fn new(s: Shared) -> Self {
        s.open_watches.fetch_add(1, Ordering::SeqCst);
        OpenWatch(s)
    }
}

impl Drop for OpenWatch {
    fn drop(&mut self) {
        self.0.open_watches.fetch_sub(1, Ordering::SeqCst);
    }
}

struct WatchState {
    _open: OpenWatch,
    backlog: VecDeque<WatchEvent>,
    rx: broadcast::Receiver<WatchEvent>,
    stop: broadcast::Receiver<Option<String>>,
    plural: String,
    ns: Option<String>,
    query: BTreeMap<String, String>,
    last_rv: u64,
}

fn watch_response(
    s: Shared,
    res: &FakeResource,
    t: &Target,
    path: &str,
    q: &BTreeMap<String, String>,
) -> Response {
    let since: Option<u64> = q.get("resourceVersion").and_then(|v| v.parse().ok());
    // Subscribe and snapshot history under one lock so no event is missed or duplicated.
    let (backlog, rx, stop, since) = {
        let mut st = s.lock();
        *st.watch_counts.entry(path.to_string()).or_insert(0) += 1;
        let since = since.unwrap_or(st.rv);
        let backlog: VecDeque<WatchEvent> = st
            .history
            .iter()
            .filter(|e| e.rv > since && e.plural == res.plural)
            .cloned()
            .collect();
        (
            backlog,
            s.events.subscribe(),
            s.stop_watches.subscribe(),
            since,
        )
    };
    let state = WatchState {
        _open: OpenWatch::new(s),
        backlog,
        rx,
        stop,
        plural: res.plural.clone(),
        ns: t.namespace.clone(),
        query: q.clone(),
        last_rv: since,
    };
    let stream = futures::stream::unfold(state, |mut w| async move {
        loop {
            let ev = if let Some(ev) = w.backlog.pop_front() {
                ev
            } else {
                tokio::select! {
                    stop = w.stop.recv() => match stop {
                        Ok(Some(p)) if p != w.plural => continue,
                        _ => return None,
                    },
                    r = w.rx.recv() => match r {
                        Ok(ev) => ev,
                        Err(_) => return None,
                    },
                }
            };
            if ev.rv <= w.last_rv
                || ev.plural != w.plural
                || w.ns.as_deref().is_some_and(|n| n != ev.namespace)
                // An ERROR event carries a Status, which a selector never matches.
                || (ev.kind != "ERROR" && !selected(&ev.object, &w.query))
            {
                continue;
            }
            w.last_rv = ev.rv;
            let mut line = json!({ "type": ev.kind, "object": ev.object }).to_string();
            line.push('\n');
            return Some((Ok::<Bytes, Infallible>(Bytes::from(line)), w));
        }
    });
    let mut resp = Response::new(Body::from_stream(stream));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    resp
}

/// Counts a log stream as open for as long as its response body lives.
struct OpenLog(Shared);

impl OpenLog {
    fn new(s: Shared) -> Self {
        s.open_logs.fetch_add(1, Ordering::SeqCst);
        OpenLog(s)
    }
}

impl Drop for OpenLog {
    fn drop(&mut self) {
        self.0.open_logs.fetch_sub(1, Ordering::SeqCst);
    }
}

fn declared_containers(pod: &Value) -> Vec<String> {
    ["/spec/initContainers", "/spec/containers"]
        .iter()
        .filter_map(|pointer| pod.pointer(pointer).and_then(Value::as_array))
        .flatten()
        .filter_map(|container| container.get("name").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

/// A real API server passes `sinceTime` to the kubelet in whole seconds, so a client that
/// resumes gets the lines of that second again.
fn same_second_or_later(timestamp: &str, since: &str) -> bool {
    const SECONDS: usize = "2026-01-01T00:00:00".len();
    timestamp.get(..SECONDS).unwrap_or(timestamp) >= since.get(..SECONDS).unwrap_or(since)
}

fn format_log_line(line: &FakeLogLine, timestamps: bool) -> Bytes {
    Bytes::from(if timestamps {
        format!("{} {}\n", line.timestamp, line.text)
    } else {
        format!("{}\n", line.text)
    })
}

/// `GET .../pods/{name}/log`, with the query the client sends.
fn pod_log(
    s: &Shared,
    res: &FakeResource,
    (namespace, pod): &(String, String),
    q: &BTreeMap<String, String>,
) -> Response {
    let flag = |name: &str| q.get(name).is_some_and(|v| v == "true" || v == "1");
    let mut st = s.lock();
    st.log_requests.push(q.clone());
    let Some(object) = st
        .objects
        .get(&res.plural)
        .and_then(|m| m.get(&(namespace.clone(), pod.clone())))
    else {
        return not_found_object(res, pod);
    };
    let declared = declared_containers(object);
    let container = match q.get("container") {
        Some(name) => name.clone(),
        None if declared.len() == 1 => declared[0].clone(),
        None => {
            return status(400, "BadRequest", "a container name must be specified");
        }
    };
    if !declared.is_empty() && !declared.contains(&container) {
        return status(
            400,
            "BadRequest",
            &format!("container {container} is not valid for pod {pod}"),
        );
    }
    let key = log_key(namespace, pod, &container);
    if let Some(code) = st.log_failures.get(&key) {
        return status_for_code(*code);
    }
    let timestamps = flag("timestamps");
    let mut lines = st.logs.get(&key).cloned().unwrap_or_default();
    if let Some(since) = q.get("sinceTime") {
        lines.retain(|line| same_second_or_later(&line.timestamp, since));
    }
    if let Some(tail) = q.get("tailLines").and_then(|v| v.parse::<usize>().ok()) {
        lines = lines.split_off(lines.len().saturating_sub(tail));
    }
    let backlog: VecDeque<Bytes> = lines
        .iter()
        .map(|l| format_log_line(l, timestamps))
        .collect();
    // Subscribed under the lock, so no line is missed or sent twice.
    let feed = flag("follow").then(|| s.log_feed.subscribe());
    drop(st);
    let open = OpenLog::new(s.clone());
    let state = (open, backlog, feed, key);
    let stream = futures::stream::unfold(
        state,
        move |(open, mut backlog, mut feed, key)| async move {
            if let Some(chunk) = backlog.pop_front() {
                return Some((Ok::<Bytes, Infallible>(chunk), (open, backlog, feed, key)));
            }
            let receiver = feed.as_mut()?;
            loop {
                match receiver.recv().await {
                    Ok(LogFeed::Line(from, line)) if from == key => {
                        let chunk = format_log_line(&line, timestamps);
                        return Some((Ok(chunk), (open, backlog, feed, key)));
                    }
                    Ok(LogFeed::End(from)) if from == key => return None,
                    Ok(_) => {}
                    Err(_) => return None,
                }
            }
        },
    );
    let mut resp = Response::new(Body::from_stream(stream));
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
    resp
}

async fn access_review(
    State(s): State<Shared>,
    headers: HeaderMap,
    Json(mut review): Json<Value>,
) -> Response {
    if s.cfg.fail_access_reviews {
        return status(500, "InternalError", "access reviews are failing");
    }
    if !review.is_object() {
        return status(400, "BadRequest", "the request body is not an object");
    }
    let attrs = review.pointer("/spec/resourceAttributes");
    let text = |k: &str| {
        attrs
            .and_then(|a| a.get(k))
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    let (verb, resource, namespace) = (text("verb"), text("resource"), text("namespace"));
    let (subresource, name) = (text("subresource"), text("name"));
    let denied = match (verb.as_deref(), resource.as_deref()) {
        // A review for `*` asks whether nothing limits the user.
        (Some("*"), _) | (_, Some("*")) => s.limited(),
        (Some(verb), Some(resource)) => s.denied(verb, resource, namespace.as_deref()),
        _ => false,
    };
    // The same question for the identity the request impersonates, if any.
    let identity_denied = {
        let st = s.lock();
        match (verb.as_deref(), resource.as_deref()) {
            (Some("impersonate"), Some("groups")) => {
                !authz::may_impersonate_group(&st.authz, name.as_deref())
            }
            (Some("*"), _) | (_, Some("*")) => authz::limits(&st.authz, &headers),
            (Some(verb), Some(resource)) => {
                let requested = match subresource.as_deref() {
                    Some(sub) => format!("{resource}/{sub}"),
                    None => resource.to_owned(),
                };
                authz::denies(&st.authz, &headers, verb, &requested, namespace.as_deref())
            }
            _ => false,
        }
    };
    if let (Some(verb), Some(resource)) = (verb, resource) {
        s.lock().access_reviews.push(AccessReview {
            verb,
            resource,
            namespace,
        });
    }
    review["status"] = json!({
        "allowed": !(s.cfg.deny_all_access_reviews || denied || identity_denied)
    });
    if review.get("apiVersion").is_none() {
        review["apiVersion"] = json!("authorization.k8s.io/v1");
    }
    if review.get("kind").is_none() {
        review["kind"] = json!("SelfSubjectAccessReview");
    }
    json_code(StatusCode::CREATED, review)
}

/// The rules of one namespace: each served resource with the verbs no deny rule takes away,
/// for the identity the request impersonates when it impersonates one.
/// The fake does not know which rules are cluster-wide, so cluster-scoped kinds are listed too,
/// as a RoleBinding to a ClusterRole would list them.
async fn rules_review(
    State(s): State<Shared>,
    headers: HeaderMap,
    Json(mut review): Json<Value>,
) -> Response {
    if s.cfg.fail_access_reviews {
        return status(500, "InternalError", "access reviews are failing");
    }
    let Some(namespace) = review
        .pointer("/spec/namespace")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
    else {
        return status(400, "BadRequest", "no namespace on request");
    };
    let resources = served(&s);
    let st = s.lock();
    let rules: Vec<Value> = if s.cfg.deny_all_access_reviews || s.cfg.incomplete_rules_reviews {
        Vec::new()
    } else {
        resources
            .iter()
            .filter_map(|r| {
                let verbs: Vec<&str> = r
                    .verbs()
                    .iter()
                    .copied()
                    .filter(|verb| !s.denied(verb, &r.plural, Some(&namespace)))
                    .filter(|verb| {
                        !authz::denies(&st.authz, &headers, verb, &r.plural, Some(&namespace))
                    })
                    .collect();
                (!verbs.is_empty()).then(
                    || json!({ "verbs": verbs, "apiGroups": [r.group], "resources": [r.plural] }),
                )
            })
            .collect()
    };
    drop(st);
    let mut status_body = json!({
        "resourceRules": rules,
        "nonResourceRules": [],
        "incomplete": s.cfg.incomplete_rules_reviews,
    });
    if s.cfg.incomplete_rules_reviews {
        status_body["evaluationError"] =
            json!("webhook authorizer does not support user rule resolution");
    }
    review["status"] = status_body;
    if review.get("apiVersion").is_none() {
        review["apiVersion"] = json!("authorization.k8s.io/v1");
    }
    if review.get("kind").is_none() {
        review["kind"] = json!("SelfSubjectRulesReview");
    }
    json_code(StatusCode::CREATED, review)
}

#[cfg(test)]
mod dry_run_tests {
    use k8s_openapi::api::core::v1::ConfigMap;
    use kube::api::{Patch, PatchParams};
    use kube::config::{KubeConfigOptions, Kubeconfig};
    use kube::{Api, Client, Config};
    use serde_json::json;

    use super::{FakeKube, FakeKubeConfig};

    async fn configmaps(fake: &FakeKube, dir: &std::path::Path) -> Api<ConfigMap> {
        let path = dir.join("config");
        fake.write_kubeconfig(&path, "fake").unwrap();
        let kubeconfig = Kubeconfig::read_from(&path).unwrap();
        let options = KubeConfigOptions {
            context: Some("fake".into()),
            ..Default::default()
        };
        let config = Config::from_custom_kubeconfig(kubeconfig, &options)
            .await
            .unwrap();
        Api::namespaced(Client::try_from(config).unwrap(), "default")
    }

    #[tokio::test]
    async fn a_dry_run_patch_answers_with_the_patched_object_and_stores_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
        fake.upsert(
            "configmaps",
            json!({ "metadata": { "name": "c", "namespace": "default" }, "data": { "a": "one" } }),
        );
        let api = configmaps(&fake, dir.path()).await;
        let before = api.get("c").await.unwrap();
        let answer = api
            .patch(
                "c",
                &PatchParams::default().dry_run(),
                &Patch::Merge(json!({ "data": { "a": "two" } })),
            )
            .await
            .unwrap();
        assert_eq!(answer.data.unwrap()["a"], "two");
        let after = api.get("c").await.unwrap();
        assert_eq!(after.data.unwrap()["a"], "one");
        assert_eq!(
            after.metadata.resource_version,
            before.metadata.resource_version
        );
        let writes = fake.writes("PATCH", "/api/v1/namespaces/default/configmaps/c");
        assert_eq!(
            writes[0].query.get("dryRun").map(String::as_str),
            Some("All")
        );
    }

    #[tokio::test]
    async fn a_dry_run_apply_of_a_new_object_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
        let api = configmaps(&fake, dir.path()).await;
        let answer = api
            .patch(
                "made",
                &PatchParams::apply("skopos-test").dry_run(),
                &Patch::Apply(json!({
                    "apiVersion": "v1", "kind": "ConfigMap",
                    "metadata": { "name": "made", "namespace": "default" },
                    "data": { "a": "one" },
                })),
            )
            .await
            .unwrap();
        assert_eq!(answer.metadata.name.as_deref(), Some("made"));
        assert_eq!(answer.data.unwrap()["a"], "one");
        assert!(api.get_opt("made").await.unwrap().is_none());
    }
}

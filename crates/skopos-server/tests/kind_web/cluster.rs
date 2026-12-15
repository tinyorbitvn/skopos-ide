//! The kind cluster for the web tests: an admin client from `e2e/.tmp/kubeconfig`, the registry
//! entry the server reaches the cluster with, and namespaces that carry the test label and are
//! deleted before and after each test.

use std::collections::BTreeMap;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::time::Duration;

use base64::Engine;
use futures::FutureExt;
use k8s_openapi::api::authentication::v1::TokenRequest;
use k8s_openapi::api::authorization::v1::SubjectAccessReview;
use k8s_openapi::api::core::v1::{Namespace, Pod, ServiceAccount};
use k8s_openapi::api::rbac::v1::RoleBinding;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{DeleteParams, ListParams, PostParams};
use kube::config::{KubeConfigOptions, Kubeconfig};
use kube::{Api, Client, Config};
use serde_json::{json, Value};
use skopos_server::registry::EntryFiles;
use skopos_server::secret::SecretString;

/// The label of every namespace a test makes, so a test deletes what an earlier run left.
pub const TEST_LABEL: &str = "skopos-ide.app/test";
pub const TEST_LABEL_VALUE: &str = "kind-web";
/// The registry entry's name: the cluster's id in a person's catalog.
pub const ENTRY: &str = "kind-web";
/// Group names as the provider sends them, without the server's prefix.
/// `scripts/web-kind-up.sh` lets the server impersonate `VIEWERS` and `NOBODY` (with the
/// prefix) and leaves `OUTSIDER` out.
pub const VIEWERS: &str = "skopos-kind-viewers";
pub const NOBODY: &str = "skopos-kind-nobody";
pub const OUTSIDER: &str = "skopos-kind-outsider";
/// The server's default `oidc.usernamePrefix` and `oidc.groupsPrefix`.
pub const PREFIX: &str = "oidc:";
/// What one call that reaches the kind API server may take (`support`'s client allows 10 s).
pub const CALL_WAIT: Duration = Duration::from_secs(60);

const ACCOUNT_NAMESPACE: &str = "skopos-web";
const ACCOUNT: &str = "skopos-web";
const TEST_IMAGE: &str = "registry.k8s.io/e2e-test-images/agnhost:2.53";
const NAMESPACE_WAIT: Duration = Duration::from_secs(120);
const SETTLE_WAIT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(200);

fn kubeconfig_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../e2e/.tmp/kubeconfig")
}

/// A client with the kind cluster's admin credentials.
pub async fn admin_client() -> Client {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let kubeconfig = Kubeconfig::read_from(kubeconfig_path())
        .expect("e2e/.tmp/kubeconfig (run scripts/kind-up.sh)");
    let config = Config::from_custom_kubeconfig(kubeconfig, &KubeConfigOptions::default())
        .await
        .expect("the kind kubeconfig");
    Client::try_from(config).expect("a client for the kind cluster")
}

/// A client like `support`'s that waits `CALL_WAIT` for an answer.
pub fn wide_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(CALL_WAIT)
        .build()
        .expect("a client")
}

/// The kind API server's address and CA certificate (PEM), from `e2e/.tmp/kubeconfig`.
fn kind_server() -> (String, Vec<u8>) {
    let text = std::fs::read_to_string(kubeconfig_path()).expect("e2e/.tmp/kubeconfig");
    let config: Value = serde_yaml_ng::from_str(&text).expect("the kubeconfig parses");
    let cluster = &config["clusters"][0]["cluster"];
    let server = cluster["server"].as_str().expect("a server").to_string();
    let data = cluster["certificate-authority-data"]
        .as_str()
        .expect("the CA's data");
    let pem = base64::engine::general_purpose::STANDARD
        .decode(data)
        .expect("the CA's data is base64");
    (server, pem)
}

/// A token of the target chart's ServiceAccount, valid for 10 minutes.
async fn account_token(client: &Client) -> String {
    let accounts: Api<ServiceAccount> = Api::namespaced(client.clone(), ACCOUNT_NAMESPACE);
    accounts
        .get(ACCOUNT)
        .await
        .expect("the ServiceAccount skopos-web/skopos-web (run scripts/web-kind-up.sh)");
    let request: TokenRequest = serde_json::from_value(json!({
        "apiVersion": "authentication.k8s.io/v1",
        "kind": "TokenRequest",
        "spec": { "audiences": [], "expirationSeconds": 600 },
    }))
    .expect("a TokenRequest");
    let answer = accounts
        .create_token_request(ACCOUNT, &PostParams::default(), &request)
        .await
        .expect("a token for skopos-web");
    let answer = serde_json::to_value(answer).expect("the TokenRequest as JSON");
    answer["status"]["token"]
        .as_str()
        .expect("the token")
        .to_string()
}

/// The registry entry of the kind cluster: the target chart's ServiceAccount token, kind's CA
/// and `groups`, the entry's YAML list of `{name, namespaces}`.
pub async fn kind_entry(client: &Client, groups: &str) -> (String, EntryFiles) {
    let (server, ca) = kind_server();
    let config = [
        "displayName: kind".to_string(),
        format!("server: {server}"),
        "credential:".to_string(),
        "  kind: serviceAccountToken".to_string(),
        format!("groups: {groups}"),
    ]
    .join("\n")
        + "\n";
    let files = EntryFiles {
        config_yaml: Some(config),
        ca_crt: Some(ca),
        token: Some(SecretString::new(account_token(client).await)),
        renewed_token: None,
    };
    (ENTRY.to_string(), files)
}

fn test_meta(name: &str) -> ObjectMeta {
    ObjectMeta {
        name: Some(name.to_string()),
        labels: Some(BTreeMap::from([(
            TEST_LABEL.to_string(),
            TEST_LABEL_VALUE.to_string(),
        )])),
        ..ObjectMeta::default()
    }
}

/// Runs `test` with fresh namespaces `names` that carry the test label, and deletes them
/// after it, also when it panics.
pub async fn with_namespaces<Fut>(client: &Client, names: &[&str], test: Fut)
where
    Fut: Future<Output = ()>,
{
    delete_test_namespaces(client).await;
    for name in names {
        create_namespace(client, name).await;
    }
    let outcome = AssertUnwindSafe(test).catch_unwind().await;
    delete_test_namespaces(client).await;
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

/// Deletes every namespace that carries the test label, and waits until they are gone.
async fn delete_test_namespaces(client: &Client) {
    let namespaces: Api<Namespace> = Api::all(client.clone());
    let selector = ListParams::default().labels(&format!("{TEST_LABEL}={TEST_LABEL_VALUE}"));
    let deadline = tokio::time::Instant::now() + NAMESPACE_WAIT;
    loop {
        let list = namespaces
            .list(&selector)
            .await
            .expect("list the test namespaces");
        if list.items.is_empty() {
            return;
        }
        for namespace in &list.items {
            if namespace.metadata.deletion_timestamp.is_none() {
                let name = namespace.metadata.name.clone().unwrap_or_default();
                // An earlier delete may still be on its way: a 404 or 409 is fine here.
                let _ = namespaces.delete(&name, &DeleteParams::default()).await;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the test namespaces are still there after {NAMESPACE_WAIT:?}"
        );
        tokio::time::sleep(POLL).await;
    }
}

/// Creates the namespace `name` with the test label, and waits for its `default`
/// ServiceAccount: the API server refuses a pod until it exists.
async fn create_namespace(client: &Client, name: &str) {
    let namespaces: Api<Namespace> = Api::all(client.clone());
    let namespace = Namespace {
        metadata: test_meta(name),
        ..Namespace::default()
    };
    namespaces
        .create(&PostParams::default(), &namespace)
        .await
        .expect("create a test namespace");
    let accounts: Api<ServiceAccount> = Api::namespaced(client.clone(), name);
    let deadline = tokio::time::Instant::now() + SETTLE_WAIT;
    while accounts
        .get_opt("default")
        .await
        .expect("read the default ServiceAccount")
        .is_none()
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no default ServiceAccount in {name} after {SETTLE_WAIT:?}"
        );
        tokio::time::sleep(POLL).await;
    }
}

/// Lets `group` (given without the server's prefix) read `namespace` through the `view`
/// ClusterRole.
pub async fn bind_view(client: &Client, namespace: &str, group: &str) {
    let bindings: Api<RoleBinding> = Api::namespaced(client.clone(), namespace);
    let binding: RoleBinding = serde_json::from_value(json!({
        "metadata": { "name": "skopos-kind-web-view" },
        "roleRef": { "apiGroup": "rbac.authorization.k8s.io", "kind": "ClusterRole", "name": "view" },
        "subjects": [{ "apiGroup": "rbac.authorization.k8s.io", "kind": "Group", "name": format!("{PREFIX}{group}") }],
    }))
    .expect("a RoleBinding");
    bindings
        .create(&PostParams::default(), &binding)
        .await
        .expect("create the RoleBinding");
}

/// A pod that only sleeps; a test lists it and never waits for it to run.
pub async fn create_pod(client: &Client, namespace: &str, name: &str) {
    let pods: Api<Pod> = Api::namespaced(client.clone(), namespace);
    let pod: Pod = serde_json::from_value(json!({
        "metadata": { "name": name },
        "spec": {
            "terminationGracePeriodSeconds": 0,
            "containers": [{ "name": "pause", "image": TEST_IMAGE, "args": ["pause"] }],
        },
    }))
    .expect("a Pod");
    pods.create(&PostParams::default(), &pod)
        .await
        .expect("create the pod");
}

/// Waits until the API server lets `user` in `group` (both given without the server's prefix)
/// list pods in `namespace`: a new RoleBinding reaches the authorizer a moment later.
pub async fn wait_until_allowed(client: &Client, user: &str, group: &str, namespace: &str) {
    let reviews: Api<SubjectAccessReview> = Api::all(client.clone());
    let review: SubjectAccessReview = serde_json::from_value(json!({
        "spec": {
            "user": format!("{PREFIX}{user}"),
            "groups": [format!("{PREFIX}{group}"), "system:authenticated"],
            "resourceAttributes": { "namespace": namespace, "verb": "list", "resource": "pods" },
        },
    }))
    .expect("a SubjectAccessReview");
    let deadline = tokio::time::Instant::now() + SETTLE_WAIT;
    loop {
        let answer = reviews
            .create(&PostParams::default(), &review)
            .await
            .expect("a SubjectAccessReview");
        let answer = serde_json::to_value(answer).expect("the review as JSON");
        if answer["status"]["allowed"] == json!(true) {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{user} may not list pods in {namespace} after {SETTLE_WAIT:?}"
        );
        tokio::time::sleep(POLL).await;
    }
}

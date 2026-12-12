//! A list core against the real `skopos-e2e` kind cluster: the token of a ServiceAccount that
//! may only impersonate, acting as a person whose group may read and exec into the pods of one
//! namespace (web spec §5.2 item 3, §5.6). Needs `make test-kind`. Only `e2e/.tmp/kubeconfig`
//! is read, never a default one.

mod support;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use k8s_openapi::api::authentication::v1::TokenRequest;
use k8s_openapi::api::core::v1::ServiceAccount;
use k8s_openapi::api::rbac::v1::{ClusterRole, ClusterRoleBinding, Role, RoleBinding};
use kube::api::{DeleteParams, PostParams};
use kube::{Api, Client};
use serde_json::{json, Value};
use skopos_core::app_core::AppCore;
use skopos_core::auth_providers::StaticToken;
use skopos_core::catalog::source::{SourceCluster, SourceList};
use skopos_core::cluster::{ConnectionState, Impersonation};
use skopos_core::error::ErrorCode;
use skopos_core::policy::{ClusterPolicy, SettingsPolicy};
use skopos_core::resources::{ResourceRef, Row, WatchEvent, WatchStatus};
use skopos_core::sessions::{SessionEvent, SessionOutput, TerminalSize};
use support::source::list_core;
use support::{connected_kind, create_pod, in_namespace, wait_running, TEST_IMAGE};
use tokio::sync::mpsc;

const NAMESPACE: &str = "skopos-test-impersonation";
const OTHER: &str = "skopos-test-impersonation-other";
const IMPERSONATOR: &str = "skopos-test-impersonator";
const USER: &str = "skopos-web-alice";
const GROUP: &str = "skopos-web-team";
const WAIT: Duration = Duration::from_secs(120);
const SIZE: TerminalSize = TerminalSize {
    cols: 120,
    rows: 40,
};

fn from_json<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

fn pods() -> ResourceRef {
    ResourceRef {
        group: String::new(),
        version: "v1".into(),
        plural: "pods".into(),
        kind: "Pod".into(),
        namespaced: true,
    }
}

fn quiet_pod(name: &str) -> Value {
    json!({
        "metadata": { "name": name },
        "spec": {
            "terminationGracePeriodSeconds": 0,
            "containers": [{ "name": "main", "image": TEST_IMAGE, "args": ["pause"] }],
        },
    })
}

/// The kind cluster's server URL and CA bundle (PEM).
fn kind_server() -> (String, Vec<u8>) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../e2e/.tmp/kubeconfig");
    let source: Value = serde_yaml_ng::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let cluster = &source["clusters"][0]["cluster"];
    let server = cluster["server"].as_str().unwrap().to_owned();
    let ca = base64::engine::general_purpose::STANDARD
        .decode(cluster["certificate-authority-data"].as_str().unwrap())
        .unwrap();
    (server, ca)
}

async fn remove_cluster_rbac(client: &Client) {
    let roles: Api<ClusterRole> = Api::all(client.clone());
    let _ = roles.delete(IMPERSONATOR, &DeleteParams::default()).await;
    let bindings: Api<ClusterRoleBinding> = Api::all(client.clone());
    let _ = bindings
        .delete(IMPERSONATOR, &DeleteParams::default())
        .await;
}

/// A token for a ServiceAccount that may only impersonate `USER` and `GROUP`.
async fn impersonator_token(client: &Client) -> String {
    let made = PostParams::default();
    remove_cluster_rbac(client).await;
    let accounts: Api<ServiceAccount> = Api::namespaced(client.clone(), NAMESPACE);
    accounts
        .create(
            &made,
            &from_json(json!({ "metadata": { "name": "impersonator" } })),
        )
        .await
        .unwrap();
    let roles: Api<ClusterRole> = Api::all(client.clone());
    let role = json!({
        "metadata": { "name": IMPERSONATOR },
        "rules": [
            { "apiGroups": [""], "resources": ["users"], "verbs": ["impersonate"], "resourceNames": [USER] },
            { "apiGroups": [""], "resources": ["groups"], "verbs": ["impersonate"], "resourceNames": [GROUP] },
        ],
    });
    roles.create(&made, &from_json(role)).await.unwrap();
    let bindings: Api<ClusterRoleBinding> = Api::all(client.clone());
    let binding = json!({
        "metadata": { "name": IMPERSONATOR },
        "roleRef": { "apiGroup": "rbac.authorization.k8s.io", "kind": "ClusterRole", "name": IMPERSONATOR },
        "subjects": [{ "kind": "ServiceAccount", "name": "impersonator", "namespace": NAMESPACE }],
    });
    bindings.create(&made, &from_json(binding)).await.unwrap();
    let request: TokenRequest = from_json(json!({
        "apiVersion": "authentication.k8s.io/v1",
        "kind": "TokenRequest",
        "spec": { "audiences": [] },
    }));
    accounts
        .create_token_request("impersonator", &made, &request)
        .await
        .unwrap()
        .status
        .unwrap()
        .token
        .unwrap()
}

/// Lets `GROUP` read pods and their logs, and exec into them, in `NAMESPACE` only.
async fn grant_team(client: &Client) {
    let made = PostParams::default();
    let roles: Api<Role> = Api::namespaced(client.clone(), NAMESPACE);
    let role = json!({
        "metadata": { "name": "team" },
        "rules": [
            { "apiGroups": [""], "resources": ["pods"], "verbs": ["get", "list", "watch"] },
            { "apiGroups": [""], "resources": ["pods/log"], "verbs": ["get"] },
            // A WebSocket exec is a GET; newer API servers also check `create`.
            { "apiGroups": [""], "resources": ["pods/exec"], "verbs": ["get", "create"] },
        ],
    });
    roles.create(&made, &from_json(role)).await.unwrap();
    let bindings: Api<RoleBinding> = Api::namespaced(client.clone(), NAMESPACE);
    let binding = json!({
        "metadata": { "name": "team" },
        "roleRef": { "apiGroup": "rbac.authorization.k8s.io", "kind": "Role", "name": "team" },
        "subjects": [{ "apiGroup": "rbac.authorization.k8s.io", "kind": "Group", "name": GROUP }],
    });
    bindings.create(&made, &from_json(binding)).await.unwrap();
}

/// Reads the watch until a row named `name` arrives.
async fn wait_for_row(rx: &mut mpsc::Receiver<WatchEvent>, name: &str) {
    tokio::time::timeout(WAIT, async {
        loop {
            let rows: Vec<Value> = match rx.recv().await {
                Some(WatchEvent::Snapshot { items }) => items.iter().map(Row::to_value).collect(),
                Some(WatchEvent::Batch { upserts, .. }) => {
                    upserts.iter().map(Row::to_value).collect()
                }
                Some(WatchEvent::Status {
                    status: WatchStatus::Forbidden,
                    message,
                }) => panic!("the watch was refused: {message:?}"),
                Some(_) => Vec::new(),
                None => panic!("the watch ended before {name}"),
            };
            if rows.iter().any(|row| row["metadata"]["name"] == name) {
                return;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{name} never came"));
}

/// Reads and acknowledges output until the next event.
async fn wait_for_event(
    core: &AppCore,
    session: &str,
    rx: &mut mpsc::Receiver<SessionOutput>,
) -> SessionEvent {
    tokio::time::timeout(WAIT, async {
        loop {
            match rx.recv().await {
                Some(SessionOutput::Data(data)) => core.session_ack(session, data.len() as u64),
                Some(SessionOutput::Event(event)) => return event,
                None => panic!("the session ended without an event"),
            }
        }
    })
    .await
    .expect("no event")
}

/// Reads and acknowledges output until it contains `wanted`.
async fn wait_for_text(
    core: &AppCore,
    session: &str,
    rx: &mut mpsc::Receiver<SessionOutput>,
    wanted: &str,
) {
    let mut text = String::new();
    tokio::time::timeout(WAIT, async {
        while !text.contains(wanted) {
            match rx.recv().await {
                Some(SessionOutput::Data(data)) => {
                    core.session_ack(session, data.len() as u64);
                    text.push_str(&String::from_utf8_lossy(&data));
                }
                Some(SessionOutput::Event(SessionEvent::Failed { error, .. })) => {
                    panic!("failed: {error:?}")
                }
                Some(SessionOutput::Event(_)) => {}
                None => panic!("the session ended before {wanted:?}: {text}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{wanted:?} never came: {text}"));
}

#[tokio::test]
#[ignore = "needs the skopos-e2e kind cluster"]
async fn an_impersonated_person_reads_and_execs_with_their_own_rights() {
    let (admin, admin_id, _admin_root) = connected_kind().await;
    let client = admin.cluster_client(&admin_id).unwrap();
    in_namespace(&client, OTHER, async {
        in_namespace(&client, NAMESPACE, async {
            create_pod(&client, NAMESPACE, quiet_pod("target")).await;
            create_pod(&client, OTHER, quiet_pod("elsewhere")).await;
            let token = impersonator_token(&client).await;
            grant_team(&client).await;
            wait_running(&client, NAMESPACE, "target").await;

            let (server, ca) = kind_server();
            let list = SourceList::new(vec![SourceCluster {
                id: "kind".to_owned(),
                name: "kind".to_owned(),
                server,
                ca_pem: Some(ca),
                proxy_url: None,
                token: Arc::new(StaticToken::new(token)),
                impersonation: Some(Impersonation::new(USER, vec![GROUP.to_owned()]).unwrap()),
                namespaces: vec![NAMESPACE.to_owned()],
                policy: ClusterPolicy::STRICT,
            }])
            .unwrap();
            let root = tempfile::tempdir().unwrap();
            let core = list_core(root.path(), &list, SettingsPolicy::Web).await;
            let id = "kind".to_owned();
            let state = core.cluster_connect(&id).await.unwrap();
            assert!(
                matches!(state, ConnectionState::Connected { .. }),
                "{state:?}"
            );

            // Reads go out as the person: their namespace yes, another no.
            let listed = core
                .resources_list(&id, &pods(), Some(NAMESPACE), None, None)
                .await
                .unwrap();
            assert!(listed.iter().any(|pod| pod["metadata"]["name"] == "target"));
            let err = core
                .resources_list(&id, &pods(), Some(OTHER), None, None)
                .await
                .unwrap_err();
            assert_eq!(err.code, ErrorCode::Forbidden, "{}", err.message);

            let (tx, mut rx) = mpsc::channel(64);
            core.resources_subscribe(&id, pods(), vec![NAMESPACE.to_owned()], tx, "main")
                .await
                .unwrap();
            wait_for_row(&mut rx, "target").await;

            // The exec WebSocket upgrade carries the impersonation too.
            let (tx, mut rx) = mpsc::channel(64);
            let session = core
                .pod_exec_start(&id, NAMESPACE, "target", None, SIZE, tx, "main")
                .await
                .unwrap();
            let started = wait_for_event(&core, &session, &mut rx).await;
            assert!(
                matches!(started, SessionEvent::Started { tty: true }),
                "{started:?}"
            );
            core.session_write(&session, b"echo impersonated-$((6*7))\r".to_vec())
                .unwrap();
            wait_for_text(&core, &session, &mut rx, "impersonated-42").await;
            core.session_stop(&session);
            assert!(core.sessions_wait_idle(WAIT).await);
            core.shutdown().await;
        })
        .await;
    })
    .await;
    remove_cluster_rbac(&client).await;
    admin.shutdown().await;
}

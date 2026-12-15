//! A fake of the cloud endpoints package G's providers call (decision 13 of the F1 brief): the
//! EKS Pod Identity agent and DescribeCluster, the Entra token endpoint and AKS
//! listClusterUserCredential, the GKE metadata server and clusters.get. Each describes one
//! cluster whose API server is `CLUSTER_SERVER`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::{json, Value};
use skopos_core::auth_providers::env::{AwsBase, CloudEndpoints, CloudIo, OsFiles};
use skopos_core::auth_providers::transport::cloud_http_client;
use skopos_core::auth_providers::CloudEnv;
use skopos_server::clock::Clock;
use skopos_server::credentials::production::cloud::CloudClock;
use skopos_server::registry::EntryFiles;
use tempfile::TempDir;
use tokio::net::TcpListener;
use url::Url;

use crate::clusters::test_ca;

/// Every fake cluster's API server. The providers take HTTPS addresses only and nothing
/// listens on port 1: a cloud entry connects, and its status check finds it unreachable.
pub const CLUSTER_SERVER: &str = "https://127.0.0.1:1";
/// What the fake's token endpoints hand out; the tests look for these texts where no token
/// may be.
pub const AWS_SECRET_KEY: &str = "fake-aws-secret-access-key";
pub const AWS_SESSION_TOKEN: &str = "fake-aws-session-token";
pub const ENTRA_TOKEN: &str = "fake-entra-access-token";
pub const GOOGLE_TOKEN: &str = "fake-google-access-token";
const TENANT_ID: &str = "aaaabbbb-0000-cccc-1111-dddd2222eeee";
const CLIENT_ID: &str = "11112222-bbbb-3333-cccc-4444dddd5555";

/// The `credential` block of each cloud kind's entry.
pub const AWS_CREDENTIAL: &str = "  kind: aws\n  region: eu-west-1\n  clusterName: prod-eu\n";
pub const AZURE_CREDENTIAL: &str = "  kind: azure\n  subscriptionId: a1b2c3d4-0000-1111-2222-333344445555\n  resourceGroup: rg-prod\n  clusterName: prod-aks\n";
pub const GCP_CREDENTIAL: &str =
    "  kind: gcp\n  project: my-project-123\n  location: europe-west1\n  clusterName: prod-gke\n";

/// A cloud entry's files: `config.yaml` only (spec 7: no URL, no CA, no token).
pub fn cloud_files(display_name: &str, credential: &str) -> EntryFiles {
    EntryFiles {
        config_yaml: Some(format!(
            "displayName: {display_name}\ncredential:\n{credential}groups: [{{name: team-a}}]\n"
        )),
        ca_crt: None,
        token: None,
        renewed_token: None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Call {
    PodIdentity,
    DescribeCluster,
    Entra,
    ListCredential,
    Metadata,
    ClustersGet,
}

struct State {
    calls: Mutex<BTreeMap<Call, usize>>,
    /// The three token endpoints answer 403.
    fail_tokens: AtomicBool,
}

pub struct FakeCloud {
    base: Url,
    state: Arc<State>,
    dir: TempDir,
}

impl FakeCloud {
    pub async fn start() -> FakeCloud {
        let state = Arc::new(State {
            calls: Mutex::new(BTreeMap::new()),
            fail_tokens: AtomicBool::new(false),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let shared = Arc::clone(&state);
        let router =
            Router::new().fallback(move |request: Request| answer(Arc::clone(&shared), request));
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(
            dir.path().join("pod-identity-token"),
            "fake-pod-identity-token\n",
        )
        .expect("token file");
        std::fs::write(
            dir.path().join("azure-federated-token"),
            "fake-federated-token\n",
        )
        .expect("token file");
        FakeCloud {
            base: Url::parse(&format!("http://{address}/")).expect("url"),
            state,
            dir,
        }
    }

    pub fn calls(&self, call: Call) -> usize {
        self.state
            .calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&call)
            .copied()
            .unwrap_or(0)
    }

    /// A pod with an EKS Pod Identity and an Azure workload identity; the GKE metadata server
    /// needs no variable.
    pub fn env(&self, clock: Arc<dyn Clock>) -> CloudEnv {
        let file = |name: &str| self.dir.path().join(name).display().to_string();
        let variables = BTreeMap::from([
            (
                "AWS_CONTAINER_CREDENTIALS_FULL_URI".to_string(),
                self.base.join("v1/credentials").expect("url").to_string(),
            ),
            (
                "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE".to_string(),
                file("pod-identity-token"),
            ),
            ("AZURE_CLIENT_ID".to_string(), CLIENT_ID.to_string()),
            ("AZURE_TENANT_ID".to_string(), TENANT_ID.to_string()),
            (
                "AZURE_FEDERATED_TOKEN_FILE".to_string(),
                file("azure-federated-token"),
            ),
        ]);
        cloud_env(&self.base, variables, clock)
    }

    /// A pod with no cloud identity.
    pub fn bare_env(&self, clock: Arc<dyn Clock>) -> CloudEnv {
        cloud_env(&self.base, BTreeMap::new(), clock)
    }

    /// From now on the three token endpoints answer 403.
    pub fn fail_tokens(&self) {
        self.state.fail_tokens.store(true, Ordering::SeqCst);
    }
}

/// Every cloud endpoint at `base`, the pod's `variables`, core's clock read from `clock`.
fn cloud_env(base: &Url, variables: BTreeMap<String, String>, clock: Arc<dyn Clock>) -> CloudEnv {
    CloudEnv::new(
        variables,
        CloudIo {
            http: cloud_http_client().expect("client"),
            files: Arc::new(OsFiles),
            clock: Arc::new(CloudClock::new(clock)),
        },
        CloudEndpoints {
            aws_sts: AwsBase::Fixed(base.clone()),
            aws_eks: AwsBase::Fixed(base.clone()),
            azure_authority: base.clone(),
            azure_management: base.clone(),
            gcp_metadata: base.clone(),
            gcp_container: base.clone(),
        },
    )
}

/// A pod with no cloud identity and no cloud: for the tests of the other two kinds.
pub fn no_cloud(clock: Arc<dyn Clock>) -> CloudEnv {
    cloud_env(
        &Url::parse("http://127.0.0.1:1/").expect("url"),
        BTreeMap::new(),
        clock,
    )
}

fn kubeconfig() -> String {
    let ca = STANDARD.encode(test_ca());
    format!(
        "apiVersion: v1\nkind: Config\nclusters:\n- name: prod-aks\n  cluster:\n    server: {CLUSTER_SERVER}\n    certificate-authority-data: {ca}\ncontexts:\n- name: prod-aks\n  context:\n    cluster: prod-aks\n    user: clusterUser\ncurrent-context: prod-aks\nusers:\n- name: clusterUser\n  user: {{}}\n"
    )
}

fn body(call: Call) -> Value {
    let ca = STANDARD.encode(test_ca());
    match call {
        Call::PodIdentity => json!({
            "AccessKeyId": "ASIAFAKEACCESSKEYID",
            "SecretAccessKey": AWS_SECRET_KEY,
            "Token": AWS_SESSION_TOKEN,
            "AccountId": "111122223333",
            "Expiration": "2026-12-11T10:00:00Z",
        }),
        Call::DescribeCluster => json!({
            "cluster": {
                "name": "prod-eu",
                "endpoint": CLUSTER_SERVER,
                "certificateAuthority": { "data": ca },
                "status": "ACTIVE",
            }
        }),
        Call::Entra => json!({
            "token_type": "Bearer",
            "expires_in": 3600,
            "ext_expires_in": 3600,
            "access_token": ENTRA_TOKEN,
        }),
        Call::ListCredential => json!({
            "kubeconfigs": [{ "name": "clusterUser", "value": STANDARD.encode(kubeconfig()) }]
        }),
        Call::Metadata => json!({
            "access_token": GOOGLE_TOKEN,
            "expires_in": 3599,
            "token_type": "Bearer",
        }),
        Call::ClustersGet => json!({
            "name": "prod-gke",
            "endpoint": "127.0.0.1:1",
            "masterAuth": { "clusterCaCertificate": ca },
            "status": "RUNNING",
        }),
    }
}

async fn answer(state: Arc<State>, request: Request) -> Response {
    let path = request.uri().path().to_string();
    let call = match (request.method().clone(), path.as_str()) {
        (Method::GET, "/v1/credentials") => Call::PodIdentity,
        (Method::GET, "/clusters/prod-eu") => Call::DescribeCluster,
        (Method::POST, path) if path.ends_with("/oauth2/v2.0/token") => Call::Entra,
        (Method::POST, path)
            if path.ends_with("/managedClusters/prod-aks/listClusterUserCredential") =>
        {
            Call::ListCredential
        }
        (Method::GET, "/computeMetadata/v1/instance/service-accounts/default/token") => {
            Call::Metadata
        }
        (Method::GET, "/v1/projects/my-project-123/locations/europe-west1/clusters/prod-gke") => {
            Call::ClustersGet
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    *state
        .calls
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(call)
        .or_insert(0) += 1;
    let token_call = matches!(call, Call::PodIdentity | Call::Entra | Call::Metadata);
    if token_call && state.fail_tokens.load(Ordering::SeqCst) {
        let refusal =
            json!({ "error": { "code": 403, "message": "this identity may not ask for tokens" } });
        return (StatusCode::FORBIDDEN, Json(refusal)).into_response();
    }
    Json(body(call)).into_response()
}

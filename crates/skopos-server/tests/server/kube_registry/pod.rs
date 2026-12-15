//! The pod's side of the F1 tests: a fake API server that holds the registry's Secrets, the
//! pod's CA and token files, and a `ProductionEnv` that points at them with a manual clock.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::{json, Map, Value};
use skopos_core::auth_providers::CloudEnv;
use skopos_fakekube::{service_account_jwt, FakeKube};
use skopos_server::clock::ManualClock;
use skopos_server::config::ServerConfig;
use skopos_server::credentials::in_cluster::InClusterEnv;
use skopos_server::credentials::production::jobs::CredentialJobs;
use skopos_server::credentials::production::kube_credentials;
use skopos_server::credentials::production::source::KubeCredentials;
use skopos_server::credentials::CredentialSource;
use skopos_server::options::ServerOptions;
use skopos_server::production::{LateParts, ProductionEnv, POD_NAMESPACE_ENV};
use skopos_server::registry::production::cluster_store;
use skopos_server::registry::production::secret_store::{secret_name, CLUSTER_KIND, KIND_LABEL};
use skopos_server::registry::{
    ClusterStore, EntryFiles, RegistryEntry, CA_KEY, CONFIG_KEY, RENEWED_TOKEN_KEY, TOKEN_KEY,
};
use tempfile::TempDir;

use crate::clusters::{entry_files, fake, test_ca};
use crate::support::{start_time, wait_until, Setup, TestServer};

/// The pod's namespace, where its registry Secrets live.
pub const NAMESPACE: &str = "skopos";
/// The list and watch path of those Secrets.
pub const SECRETS_PATH: &str = "/api/v1/namespaces/skopos/secrets";
/// Who the pod's own token is on the pod's fake API server.
pub const POD_USER: &str = "system:serviceaccount:skopos:skopos-web";
const POD_TOKEN: &str = "pod-token";
const MINIMAL_CONFIG: &str = "publicUrl: https://skopos.example.com\noidc:\n  issuerUrl: https://idp.example.com\n  clientId: skopos-web\n";

pub struct Pod {
    pub kube: FakeKube,
    /// The clock of every `env()`; the test server of a job test uses it too.
    pub clock: Arc<ManualClock>,
    dir: TempDir,
}

impl Pod {
    /// A fake API server that knows the pod's token (labelled `pod`), and the pod's files.
    pub async fn start() -> Pod {
        let kube = fake().await;
        kube.accept_token("pod", POD_USER, POD_TOKEN);
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("ca.crt"), test_ca()).expect("ca");
        std::fs::write(dir.path().join("token"), format!("{POD_TOKEN}\n")).expect("token");
        Pod {
            kube,
            clock: Arc::new(ManualClock::new(start_time())),
            dir,
        }
    }

    pub fn in_cluster(&self) -> InClusterEnv {
        InClusterEnv {
            server: self.kube.url(),
            ca_path: self.dir.path().join("ca.crt"),
            token_path: self.dir.path().join("token"),
        }
    }

    /// A pod's environment: `POD_NAMESPACE`, this fake as the in-cluster API server, the
    /// manual clock. Each call gives new readiness gates and background tasks.
    pub fn env(&self) -> ProductionEnv {
        let config = ServerConfig::from_yaml(MINIMAL_CONFIG, "server.yaml").expect("config");
        let mut env = ProductionEnv::from_lookup(
            &config,
            Arc::new(|name: &str| (name == POD_NAMESPACE_ENV).then(|| NAMESPACE.to_string())),
        );
        env.in_cluster = Some(self.in_cluster());
        env.clock = self.clock.clone();
        env
    }

    /// Creates or replaces the Secret of entry `name`.
    pub fn put(&self, name: &str, files: &EntryFiles) {
        self.kube
            .upsert("secrets", entry_secret(&secret_name(name), files));
    }

    pub fn remove(&self, name: &str) {
        self.kube
            .delete("secrets", Some(NAMESPACE), &secret_name(name));
    }

    /// The lists of the registry's Secrets so far, failed ones included; watches left out.
    pub fn lists(&self) -> usize {
        self.kube
            .request_count(SECRETS_PATH)
            .saturating_sub(self.kube.watch_request_count(SECRETS_PATH))
    }
}

/// A labelled registry Secret named `secret` that holds `files`.
pub fn entry_secret(secret: &str, files: &EntryFiles) -> Value {
    let mut data = Map::new();
    if let Some(config) = &files.config_yaml {
        data.insert(CONFIG_KEY.to_string(), json!(STANDARD.encode(config)));
    }
    if let Some(ca) = &files.ca_crt {
        data.insert(CA_KEY.to_string(), json!(STANDARD.encode(ca)));
    }
    if let Some(token) = &files.token {
        data.insert(
            TOKEN_KEY.to_string(),
            json!(STANDARD.encode(token.expose())),
        );
    }
    if let Some(token) = &files.renewed_token {
        data.insert(
            RENEWED_TOKEN_KEY.to_string(),
            json!(STANDARD.encode(token.expose())),
        );
    }
    json!({
        "apiVersion": "v1",
        "kind": "Secret",
        "metadata": {
            "name": secret,
            "namespace": NAMESPACE,
            "labels": { KIND_LABEL: CLUSTER_KIND },
        },
        "type": "Opaque",
        "data": data,
    })
}

/// What the test's thread logs while the guard lives. `#[tokio::test]` runs every task of the
/// test on that thread.
#[derive(Clone, Default)]
pub struct Captured(Arc<Mutex<Vec<u8>>>);

impl io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Captured {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
    }
}

/// Every log line down to debug, kept until the guard drops.
pub fn capture_logs() -> (Captured, tracing::subscriber::DefaultGuard) {
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    (captured, tracing::subscriber::set_default(subscriber))
}

/// Who the target's tokens stand for: the ServiceAccount `skopos-web` of the namespace
/// `skopos-web`, as the target chart makes it.
pub const TARGET_ACCOUNT: &str = "system:serviceaccount:skopos-web:skopos-web";
pub const REVIEWS_PATH: &str = "/apis/authentication.k8s.io/v1/selfsubjectreviews";

/// A target cluster that issues ServiceAccount JWTs through TokenRequest.
pub struct Target {
    pub kube: FakeKube,
}

impl Target {
    pub async fn start() -> Target {
        let kube = fake().await;
        kube.add_service_account("skopos-web", "skopos-web");
        kube.issue_service_account_tokens(true);
        Target { kube }
    }

    /// A JWT of the target's ServiceAccount from `issued_at` to `expires_at` (seconds since
    /// 1970), accepted as `label`.
    pub fn token(&self, label: &str, issued_at: i64, expires_at: i64) -> String {
        let token = service_account_jwt(
            "skopos-web",
            "skopos-web",
            issued_at.unsigned_abs(),
            expires_at.unsigned_abs(),
        );
        self.kube.accept_token(label, TARGET_ACCOUNT, &token);
        token
    }

    /// This cluster's `serviceAccountToken` entry with `token`.
    pub fn entry(&self, token: &str) -> EntryFiles {
        entry_files("Alpha", &self.kube.url(), token, "[{name: team-a}]")
    }
}

/// A test server of `env`: its Secret store, `credentials`, clock, gates and background tasks.
pub async fn server_with(
    env: &ProductionEnv,
    store: Arc<dyn ClusterStore>,
    credentials: Arc<dyn CredentialSource>,
) -> TestServer {
    let mut setup = Setup::new();
    let clock = Arc::clone(&env.clock);
    let readiness = env.readiness.clone();
    let background = env.background.clone();
    setup.adjust = Some(Box::new(move |options: &mut ServerOptions| {
        options.cluster_store = store;
        options.credentials = credentials;
        options.clock = clock;
        options.readiness = readiness;
        options.background = background;
    }));
    TestServer::start(setup).await
}

/// A server in `pod` with the pod's credential source and its jobs. Nothing runs the jobs: a
/// test calls them.
pub struct Jobs {
    pub server: TestServer,
    pub source: Arc<KubeCredentials>,
    pub jobs: CredentialJobs,
    clock: Arc<ManualClock>,
}

impl Jobs {
    pub async fn start(pod: &Pod, cloud: CloudEnv) -> Jobs {
        let env = pod.env();
        let store = cluster_store(&env).await.expect("a store");
        let (source, jobs) = kube_credentials(&env, NAMESPACE, &pod.in_cluster(), cloud)
            .await
            .expect("credentials");
        let credentials: Arc<dyn CredentialSource> = source.clone();
        let server = server_with(&env, store, credentials).await;
        Jobs {
            server,
            source,
            jobs,
            clock: pod.clock.clone(),
        }
    }

    pub fn parts(&self) -> LateParts {
        LateParts {
            users: Arc::clone(&self.server.server.state().users),
            clock: self.clock.clone(),
        }
    }

    /// Waits up to 5 s until the server's registry `holds`.
    pub async fn wait_for_registry(&self, holds: impl Fn(&[RegistryEntry]) -> bool) {
        wait_until(|| {
            holds(
                self.server
                    .server
                    .state()
                    .users
                    .registry()
                    .entries()
                    .as_slice(),
            )
        })
        .await;
    }
}

/// The merge patches that wrote `name`'s status, oldest first.
pub fn status_patches(pod: &Pod, name: &str) -> Vec<Value> {
    pod.kube
        .writes("PATCH", &format!("{SECRETS_PATH}/{}", secret_name(name)))
        .into_iter()
        .map(|write| write.body)
        .filter(|body| body.get("metadata").is_some())
        .collect()
}

/// The merge patches that stored `name`'s renewed token, oldest first.
pub fn renewal_patches(pod: &Pod, name: &str) -> Vec<Value> {
    pod.kube
        .writes("PATCH", &format!("{SECRETS_PATH}/{}", secret_name(name)))
        .into_iter()
        .map(|write| write.body)
        .filter(|body| body.get("data").is_some())
        .collect()
}

//! The pod's side of the F1 tests: a fake API server that holds the registry's Secrets, the
//! pod's CA and token files, and a `ProductionEnv` that points at them with a manual clock.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::{json, Map, Value};
use skopos_fakekube::FakeKube;
use skopos_server::clock::ManualClock;
use skopos_server::config::ServerConfig;
use skopos_server::credentials::in_cluster::InClusterEnv;
use skopos_server::production::{ProductionEnv, POD_NAMESPACE_ENV};
use skopos_server::registry::production::secret_store::{secret_name, CLUSTER_KIND, KIND_LABEL};
use skopos_server::registry::{EntryFiles, CA_KEY, CONFIG_KEY, RENEWED_TOKEN_KEY, TOKEN_KEY};
use tempfile::TempDir;

use crate::clusters::{fake, test_ca};
use crate::support::start_time;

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

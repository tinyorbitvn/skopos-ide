//! The fake API server as the pod's own, the stores built on it, and test records.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use k8s_openapi::api::core::v1::{ConfigMap, Secret};
use kube::api::Api;
use skopos_fakekube::{FakeKube, FakeKubeConfig};
use skopos_server::credentials::in_cluster::InClusterEnv;
use skopos_server::readiness::{Readiness, GATE_SESSIONS, GATE_SETTINGS};
use skopos_server::secret::SecretString;
use skopos_server::sessions::production::pod_client::{build_pod_client, StoreTimings};
use skopos_server::sessions::production::secrets::SecretSessionStore;
use skopos_server::sessions::{SessionId, SessionRecord};
use skopos_server::users::production::store::ConfigMapSettingsStore;
use skopos_server::users::settings::SettingsFiles;
use skopos_server::users::PersonHash;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

use crate::clusters::test_ca;

pub const NAMESPACE: &str = "skopos";
pub const ISSUER: &str = "https://issuer.test";
pub const SECRETS_PATH: &str = "/api/v1/namespaces/skopos/secrets";
/// The tokens of `new_record`'s records: tests grep errors and logs for them.
pub const REFRESH_TOKEN: &str = "refresh-secret-of-f2";
pub const ID_TOKEN: &str = "id-token-secret-of-f2";

pub fn start() -> DateTime<Utc> {
    DateTime::from_timestamp(1_796_979_600, 0).expect("2026-12-11T09:00:00Z")
}

/// Short pauses, so a test sees a loop come back at once, and the production call limit,
/// which a test reaches only when it holds a call on purpose.
pub fn test_timings() -> StoreTimings {
    StoreTimings {
        call_limit: Duration::from_secs(5),
        pause_min: Duration::from_millis(20),
        pause_max: Duration::from_millis(200),
        watch_seconds: 290,
    }
}

/// A record as `Sessions::create` makes it, and its id, which is the cookie's value.
pub fn new_record(subject: &str, sid: &str) -> (SessionId, SessionRecord) {
    let id = SessionId::generate().expect("an id");
    let record = SessionRecord {
        hash: id.session_hash(),
        issuer: ISSUER.to_string(),
        subject: subject.to_string(),
        user_name: format!("user-{subject}"),
        groups: vec!["team-a".to_string()],
        admin: false,
        sid: Some(sid.to_string()),
        refresh_token: Some(SecretString::new(REFRESH_TOKEN)),
        id_token: SecretString::new(ID_TOKEN),
        created_at: start(),
        last_active_at: start(),
        ends_at: start() + TimeDelta::hours(10),
        access_expires_at: start() + TimeDelta::hours(24),
        refresh_at: None,
        refresh_failures: 0,
    };
    (id, record)
}

pub fn secret_path(name: &str) -> String {
    format!("{SECRETS_PATH}/{name}")
}

pub struct Fixture {
    pub fake: FakeKube,
    /// The pod's files, pointing at the fake.
    pub in_cluster: InClusterEnv,
    _dir: tempfile::TempDir,
}

pub async fn fixture() -> Fixture {
    let fake = FakeKube::start(FakeKubeConfig::default())
        .await
        .expect("the fake API server");
    let dir = tempfile::tempdir().expect("temp dir");
    let ca_path = dir.path().join("ca.crt");
    std::fs::write(&ca_path, test_ca()).expect("CA file");
    let token_path = dir.path().join("token");
    std::fs::write(&token_path, "pod-token").expect("token file");
    let in_cluster = InClusterEnv {
        server: fake.url(),
        ca_path,
        token_path,
    };
    Fixture {
        fake,
        in_cluster,
        _dir: dir,
    }
}

impl Fixture {
    pub fn client(&self) -> kube::Client {
        build_pod_client(&self.in_cluster).expect("a client")
    }

    pub fn sessions(&self) -> SecretSessionStore {
        SecretSessionStore::new(self.client(), NAMESPACE, test_timings())
    }

    /// The Secrets as a test reads them, past the store.
    pub fn secrets(&self) -> Api<Secret> {
        Api::namespaced(self.client(), NAMESPACE)
    }
}

/// Waits up to 10 s for `condition`, checking every 20 ms. Real clock: for what the fake and
/// the stores' tasks make true at once.
pub async fn eventually(mut condition: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the condition did not hold within 10 s"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The next record on `removed`, within 10 s (real clock).
pub async fn next_removed(removed: &mut broadcast::Receiver<SessionRecord>) -> SessionRecord {
    tokio::time::timeout(Duration::from_secs(10), removed.recv())
        .await
        .expect("a report within 10 s")
        .expect("a record")
}

impl Fixture {
    /// A Secret store whose watch runs and has listed once.
    pub async fn watched_sessions(&self) -> (Arc<SecretSessionStore>, JoinHandle<()>) {
        let readiness = Readiness::new();
        let store = Arc::new(self.sessions());
        let watch = tokio::spawn(store.watch(readiness.gate(GATE_SESSIONS)));
        eventually(|| readiness.pending().is_empty()).await;
        (store, watch)
    }
}

pub const CONFIG_MAPS_PATH: &str = "/api/v1/namespaces/skopos/configmaps";

pub fn config_map_path(name: &str) -> String {
    format!("{CONFIG_MAPS_PATH}/{name}")
}

/// The person of the settings tests.
pub fn person() -> PersonHash {
    PersonHash::of(ISSUER, "alice")
}

/// Settings files from names and texts.
pub fn files(items: &[(&str, &str)]) -> SettingsFiles {
    SettingsFiles(
        items
            .iter()
            .map(|(name, text)| (name.to_string(), text.as_bytes().to_vec()))
            .collect(),
    )
}

impl Fixture {
    /// A ConfigMap store with a gate of its own.
    pub fn settings(&self) -> ConfigMapSettingsStore {
        ConfigMapSettingsStore::new(
            self.client(),
            NAMESPACE,
            test_timings(),
            Readiness::new().gate(GATE_SETTINGS),
        )
    }

    /// The ConfigMaps as a test reads and writes them, past the store.
    pub fn config_maps(&self) -> Api<ConfigMap> {
        Api::namespaced(self.client(), NAMESPACE)
    }
}

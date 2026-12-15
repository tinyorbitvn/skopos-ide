//! The fake API server as the pod's own, the stores built on it, and test records.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use k8s_openapi::api::core::v1::Secret;
use kube::api::Api;
use skopos_fakekube::{FakeKube, FakeKubeConfig};
use skopos_server::credentials::in_cluster::InClusterEnv;
use skopos_server::secret::SecretString;
use skopos_server::sessions::production::pod_client::{build_pod_client, StoreTimings};
use skopos_server::sessions::production::secrets::SecretSessionStore;
use skopos_server::sessions::{SessionId, SessionRecord};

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

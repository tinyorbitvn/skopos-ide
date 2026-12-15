//! `session_store(env)` and `settings_store(env)` in a pod and outside one. Real clock: each
//! wait is `eventually` (10 s); the stores run with the production timings here, whose first
//! pause is half a second.

use std::sync::Arc;

use skopos_server::config::ServerConfig;
use skopos_server::credentials::in_cluster::InClusterEnv;
use skopos_server::production::ProductionEnv;
use skopos_server::readiness::{GATE_SESSIONS, GATE_SETTINGS};
use skopos_server::sessions::production::record::secret_name;
use skopos_server::sessions::production::session_store;
use skopos_server::sessions::store::SessionStore;
use skopos_server::users::production::configmap::config_map_name;
use skopos_server::users::production::settings_store;

use super::fixture::{
    eventually, files, fixture, new_record, person, CONFIG_MAPS_PATH, NAMESPACE, SECRETS_PATH,
};
use super::logs::capture;

const MINIMAL: &str = "publicUrl: https://skopos.example.com\noidc:\n  issuerUrl: https://idp.example.com\n  clientId: skopos-web\n";

fn env_with(namespace: Option<&str>, in_cluster: Option<InClusterEnv>) -> ProductionEnv {
    let config = ServerConfig::from_yaml(MINIMAL, "config.yaml").expect("config");
    let mut env = ProductionEnv::from_lookup(&config, Arc::new(|_: &str| None::<String>));
    env.namespace = namespace.map(str::to_string);
    env.in_cluster = in_cluster;
    env
}

#[tokio::test]
async fn outside_a_pod_sessions_stay_in_memory_and_their_gate_is_ready_at_once() {
    let (logs, _guard) = capture();
    for env in [env_with(None, None), env_with(Some(NAMESPACE), None)] {
        let store = session_store(&env).await.expect("a store");
        assert!(env.readiness.pending().is_empty());
        let (_, record) = new_record("alice", "sid-1");
        SessionStore::insert(&*store, record.clone())
            .await
            .expect("insert");
        assert_eq!(
            SessionStore::get(&*store, record.hash.clone())
                .await
                .expect("get"),
            Some(record)
        );
    }
    let line =
        "the sessions stay in memory: the pod's namespace and its API server are not both known";
    assert_eq!(
        logs.text().matches(line).count(),
        1,
        "one line, for the namespace without an API server"
    );
}

#[tokio::test]
async fn in_a_pod_sessions_are_secrets_and_their_gate_waits_for_the_first_list() {
    let fixture = fixture().await;
    fixture.fake.fail_watches_with("secrets", Some(503));
    let env = env_with(Some(NAMESPACE), Some(fixture.in_cluster.clone()));
    let store = session_store(&env).await.expect("a store");
    eventually(|| fixture.fake.request_count(SECRETS_PATH) > 0).await;
    assert_eq!(env.readiness.pending(), vec![GATE_SESSIONS]);
    fixture.fake.fail_watches_with("secrets", None);
    eventually(|| env.readiness.pending().is_empty()).await;
    let (_, record) = new_record("alice", "sid-1");
    SessionStore::insert(&*store, record.clone())
        .await
        .expect("insert");
    let name = secret_name(&record.hash).expect("a name");
    assert!(
        fixture
            .secrets()
            .get_opt(&name)
            .await
            .expect("read")
            .is_some(),
        "the session is a Secret"
    );
}

#[tokio::test]
async fn a_pod_whose_ca_file_cannot_be_read_does_not_start() {
    let fixture = fixture().await;
    let mut in_cluster = fixture.in_cluster.clone();
    in_cluster.ca_path = in_cluster.ca_path.with_file_name("missing.crt");
    let env = env_with(Some(NAMESPACE), Some(in_cluster));
    let refused = session_store(&env).await.err().expect("refused");
    assert_eq!(refused.part, "sessions");
    assert!(
        refused
            .message
            .starts_with("the pod's CA file could not be read: "),
        "{}",
        refused.message
    );
}

#[tokio::test]
async fn a_pod_whose_token_file_cannot_be_read_does_not_start() {
    let fixture = fixture().await;
    let mut in_cluster = fixture.in_cluster.clone();
    in_cluster.token_path = in_cluster.token_path.with_file_name("missing");
    let env = env_with(Some(NAMESPACE), Some(in_cluster));
    let refused = session_store(&env).await.err().expect("refused");
    assert_eq!(refused.part, "sessions");
    assert_eq!(
        refused.message, "the client for the pod's API server could not be built",
        "kube reads the token file when it builds the client"
    );
}

#[tokio::test]
async fn outside_a_pod_settings_stay_in_memory_and_their_gate_is_ready_at_once() {
    let (logs, _guard) = capture();
    for env in [env_with(None, None), env_with(Some(NAMESPACE), None)] {
        let store = settings_store(&env).await.expect("a store");
        assert!(env.readiness.pending().is_empty());
        let saved = files(&[("a.json", "{}")]);
        store.save(&person(), saved.clone()).await.expect("save");
        assert_eq!(store.restore(&person()).await.expect("restore"), saved);
    }
    let line =
        "the settings stay in memory: the pod's namespace and its API server are not both known";
    assert_eq!(logs.text().matches(line).count(), 1);
}

#[tokio::test]
async fn in_a_pod_settings_are_config_maps_and_their_gate_waits_for_the_first_read() {
    let (logs, _guard) = capture();
    let fixture = fixture().await;
    fixture.fake.fail_watches_with("configmaps", Some(503));
    let env = env_with(Some(NAMESPACE), Some(fixture.in_cluster.clone()));
    let store = settings_store(&env).await.expect("a store");
    eventually(|| fixture.fake.request_count(CONFIG_MAPS_PATH) > 0).await;
    assert_eq!(env.readiness.pending(), vec![GATE_SETTINGS]);
    fixture.fake.fail_watches_with("configmaps", None);
    eventually(|| env.readiness.pending().is_empty()).await;
    store
        .save(&person(), files(&[("a.json", "{}")]))
        .await
        .expect("save");
    assert!(
        fixture
            .config_maps()
            .get_opt(&config_map_name(&person()))
            .await
            .expect("read")
            .is_some(),
        "the settings are a ConfigMap"
    );
    assert!(
        logs.text().contains(
            "the settings store cannot read the namespace yet: probe failed: HTTP 503 ServiceUnavailable"
        ),
        "the failed probe is logged"
    );
}

#[tokio::test]
async fn a_pod_whose_ca_file_cannot_be_read_does_not_start_its_settings() {
    let fixture = fixture().await;
    let mut in_cluster = fixture.in_cluster.clone();
    in_cluster.ca_path = in_cluster.ca_path.with_file_name("missing.crt");
    let env = env_with(Some(NAMESPACE), Some(in_cluster));
    let refused = settings_store(&env).await.err().expect("refused");
    assert_eq!(refused.part, "settings");
    assert!(
        refused
            .message
            .starts_with("the pod's CA file could not be read: "),
        "{}",
        refused.message
    );
}

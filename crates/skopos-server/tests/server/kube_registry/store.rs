//! The registry's Secret store in a pod (spec 5.10; decision 1 of the F1 brief). The tests wait
//! in real time with `wait_until` (5 s): with the production `Relist` the store lists again
//! 1 s after the first watch that ends at once and 2 s after the second; the fast `Relist`
//! below waits at most 200 ms, and its short watch limit is 1 s.

use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use skopos_server::production::BackgroundTasks;
use skopos_server::readiness::{Readiness, GATE_REGISTRY};
use skopos_server::registry::production::cluster_store;
use skopos_server::registry::production::pod_client::pod_client;
use skopos_server::registry::production::secret_store::{
    KubeClusterStore, Relist, WATCH_LIMIT, WRONG_NAME_REASON,
};
use skopos_server::registry::{ClusterStore, EntryFiles, EntryRules, Registry};

use super::pod::{capture_logs, entry_secret, Pod, NAMESPACE, SECRETS_PATH};
use crate::clusters::{entry_files, test_ca};
use crate::support::wait_until;

const FAST: Relist = Relist {
    first: Duration::from_millis(50),
    max: Duration::from_millis(200),
    watch_limit: WATCH_LIMIT,
};

const GKE: &str = "displayName: GKE\ncredential:\n  kind: gcp\n  project: my-project-123\n  location: europe-west1\n  clusterName: prod-gke\ngroups: [{name: team-a}]\n";

fn alpha() -> EntryFiles {
    entry_files(
        "Alpha",
        "https://alpha.example.com:6443",
        "alpha-token",
        "[{name: team-a}]",
    )
}

fn accepted(store: &Arc<dyn ClusterStore>) -> Vec<String> {
    let registry = Registry::new(
        Arc::clone(store),
        EntryRules {
            loopback_http: true,
        },
    );
    registry.reload();
    registry
        .entries()
        .iter()
        .map(|entry| entry.name.clone())
        .collect()
}

async fn store_with(pod: &Pod, readiness: &Readiness, relist: Relist) -> Arc<KubeClusterStore> {
    let client = pod_client(&pod.in_cluster(), NAMESPACE)
        .await
        .expect("the pod's client");
    KubeClusterStore::start(
        client,
        NAMESPACE,
        readiness.gate(GATE_REGISTRY),
        &BackgroundTasks::new(),
        relist,
    )
    .await
}

#[tokio::test]
async fn the_first_list_fills_the_store_and_opens_the_gate() {
    let pod = Pod::start().await;
    pod.put("alpha", &alpha());
    let env = pod.env();
    let store = cluster_store(&env).await.expect("a store");
    assert_eq!(env.readiness.pending(), Vec::<&str>::new());
    assert_eq!(store.watch().borrow().get("alpha"), Some(&alpha()));
    let first = pod.kube.requests_to(SECRETS_PATH).into_iter().next();
    assert_eq!(
        first.and_then(|request| request.token_label).as_deref(),
        Some("pod"),
        "the pod's own token"
    );
}

#[tokio::test]
async fn added_changed_and_deleted_entries_reach_the_store_through_one_watch() {
    let pod = Pod::start().await;
    let env = pod.env();
    let store = cluster_store(&env).await.expect("a store");
    assert!(
        env.readiness.all_ready(),
        "an empty first list opens the gate"
    );
    let receiver = store.watch();
    pod.put("alpha", &alpha());
    wait_until(|| receiver.borrow().get("alpha") == Some(&alpha())).await;
    let renamed = entry_files(
        "Alpha renamed",
        "https://alpha.example.com:6443",
        "alpha-token",
        "[{name: team-a}]",
    );
    pod.put("alpha", &renamed);
    wait_until(|| receiver.borrow().get("alpha") == Some(&renamed)).await;
    pod.remove("alpha");
    wait_until(|| receiver.borrow().is_empty()).await;
    assert_eq!(pod.lists(), 1, "one list, then the watch's events");
}

#[tokio::test]
async fn a_refused_secret_leaves_the_other_entries_in_place() {
    let pod = Pod::start().await;
    pod.put("alpha", &alpha());
    let mut no_ca = alpha();
    no_ca.ca_crt = None;
    pod.put("beta", &no_ca);
    pod.kube
        .upsert("secrets", entry_secret("other-secret", &alpha()));
    let env = pod.env();
    let store = cluster_store(&env).await.expect("a store");
    let held: Vec<String> = store.watch().borrow().keys().cloned().collect();
    assert_eq!(held, ["alpha", "beta"], "the wrong name is left out here");
    assert_eq!(accepted(&store), ["alpha"], "the parser refuses beta");
}

#[tokio::test]
async fn a_cloud_entry_with_a_url_or_a_ca_is_refused() {
    let pod = Pod::start().await;
    let cloud = |config: String, ca_crt: Option<Vec<u8>>| EntryFiles {
        config_yaml: Some(config),
        ca_crt,
        token: None,
        renewed_token: None,
    };
    pod.put("gke", &cloud(GKE.to_string(), None));
    pod.put(
        "gke-url",
        &cloud(format!("server: https://gke.example.com\n{GKE}"), None),
    );
    pod.put("gke-ca", &cloud(GKE.to_string(), Some(test_ca())));
    let env = pod.env();
    let store = cluster_store(&env).await.expect("a store");
    assert_eq!(accepted(&store), ["gke"]);
}

#[tokio::test]
async fn a_watch_that_ends_is_followed_by_a_new_list() {
    let pod = Pod::start().await;
    let env = pod.env();
    let store = cluster_store(&env).await.expect("a store");
    assert_eq!(pod.lists(), 1);
    wait_until(|| pod.kube.open_watch_count() == 1).await;
    pod.kube.drop_watches();
    wait_until(|| pod.lists() == 2).await;
    wait_until(|| pod.kube.open_watch_count() == 1).await;
    // `expire_watches` sends its 410 without a namespace, which a namespaced watch never
    // receives; the 410 path is the unit test of `event_step`.
    pod.kube.drop_watches();
    wait_until(|| pod.lists() == 3).await;
    wait_until(|| pod.kube.open_watch_count() == 1).await;
    let receiver = store.watch();
    pod.put("alpha", &alpha());
    wait_until(|| receiver.borrow().contains_key("alpha")).await;
}

#[tokio::test]
async fn a_failing_server_keeps_the_last_set_and_the_gate() {
    let pod = Pod::start().await;
    pod.put("alpha", &alpha());
    let readiness = Readiness::new();
    let store = store_with(&pod, &readiness, FAST).await;
    let receiver = store.watch();
    wait_until(|| pod.kube.open_watch_count() == 1).await;
    pod.kube.fail_watches_with("secrets", Some(500));
    pod.kube.drop_watches();
    wait_until(|| pod.lists() >= 3).await;
    assert!(
        receiver.borrow().contains_key("alpha"),
        "the last good set stays"
    );
    assert!(readiness.all_ready(), "the gate stays ready");
    pod.kube.fail_watches_with("secrets", None);
    let beta = entry_files(
        "Beta",
        "https://beta.example.com:6443",
        "beta-token",
        "[{name: team-b}]",
    );
    pod.put("beta", &beta);
    wait_until(|| receiver.borrow().contains_key("beta")).await;
    assert!(receiver.borrow().contains_key("alpha"));
}

#[tokio::test]
async fn a_first_list_that_fails_leaves_the_gate_pending_until_a_list_works() {
    let pod = Pod::start().await;
    pod.kube.fail_watches_with("secrets", Some(503));
    pod.put("alpha", &alpha());
    let readiness = Readiness::new();
    let store = store_with(&pod, &readiness, FAST).await;
    assert_eq!(readiness.pending(), [GATE_REGISTRY]);
    assert!(store.watch().borrow().is_empty());
    pod.kube.fail_watches_with("secrets", None);
    wait_until(|| readiness.all_ready()).await;
    assert!(store.watch().borrow().contains_key("alpha"));
}

#[tokio::test]
async fn a_watch_that_never_answers_is_left_and_listed_again() {
    let pod = Pod::start().await;
    let readiness = Readiness::new();
    let short = Relist {
        watch_limit: Duration::from_secs(1),
        ..FAST
    };
    let _store = store_with(&pod, &readiness, short).await;
    // The fake keeps a watch open and silent until it is dropped, like a dead connection.
    wait_until(|| pod.kube.watch_request_count(SECRETS_PATH) >= 1).await;
    wait_until(|| pod.lists() >= 2).await;
    wait_until(|| pod.kube.watch_request_count(SECRETS_PATH) >= 2).await;
    assert!(readiness.all_ready(), "the gate stays ready");
}

#[tokio::test]
async fn the_store_logs_no_token_of_a_refused_secret() {
    let (captured, _logs) = capture_logs();
    let pod = Pod::start().await;
    let files = entry_files(
        "Other",
        "https://other.example.com:6443",
        "refused-secret-token",
        "[{name: team-a}]",
    );
    pod.kube
        .upsert("secrets", entry_secret("other-secret", &files));
    let env = pod.env();
    let _store = cluster_store(&env).await.expect("a store");
    let text = captured.text();
    assert!(
        text.contains(WRONG_NAME_REASON),
        "the refusal is logged: {text}"
    );
    assert!(
        !text.contains("refused-secret-token"),
        "a Secret's token reached the log"
    );
    assert!(!text.contains(&STANDARD.encode("refused-secret-token")));
}

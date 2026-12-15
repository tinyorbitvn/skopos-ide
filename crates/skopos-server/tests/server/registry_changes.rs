use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::TimeDelta;
use futures::future::BoxFuture;
use serde_json::json;
use skopos_core::app_core::AppCore;
use skopos_core::cluster::ConnectionState;
use skopos_fakekube::FakeKube;
use skopos_server::credentials::cache::RETRY_AFTER_SECONDS;
use skopos_server::credentials::{
    BuiltinCredentials, ClusterConnection, CredentialError, CredentialSource,
};
use skopos_server::maintenance::run_maintenance_once;
use skopos_server::registry::RegistryEntry;

use crate::clusters::{entry_files, fake};
use crate::support::{wait_until, Setup, TestServer};

const TAB: &str = "tab-0001";
const SERVICE_ACCOUNT: &str = "system:serviceaccount:skopos:skopos-web";

fn ids(core: &AppCore) -> Vec<String> {
    let mut ids: Vec<String> = core
        .catalog_list()
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    ids.sort();
    ids
}

fn is_connected(core: &AppCore, id: &str) -> bool {
    matches!(
        core.cluster_state(&id.to_string()),
        ConnectionState::Connected { .. }
    )
}

/// `alpha` for team-a and `beta` for team-b, both on one fake API server.
async fn two_clusters() -> (FakeKube, TestServer) {
    let kube = fake().await;
    let mut setup = Setup::new();
    setup.clusters = vec![
        (
            "alpha".to_string(),
            entry_files("Alpha", &kube.url(), "alpha-token", "[{name: team-a}]"),
        ),
        (
            "beta".to_string(),
            entry_files("Beta", &kube.url(), "beta-token", "[{name: team-b}]"),
        ),
    ];
    let server = TestServer::start(setup).await;
    (kube, server)
}

async fn connect(server: &TestServer, cookie: &str, id: &str) {
    let body = json!({ "id": id }).to_string();
    let answer = server.call(cookie, TAB, "cluster_connect", &body).await;
    assert_eq!(
        answer.json()["ok"]["status"],
        json!("connected"),
        "{}",
        answer.body
    );
}

#[tokio::test]
async fn a_rename_keeps_the_provider_and_the_connection() {
    let (kube, server) = two_clusters().await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    connect(&server, &alice, "alpha").await;
    let core = server.running_core("alice").expect("a core");
    let providers = server.server.state().users.providers();
    let before = providers.cached("alpha").await.expect("a connection");
    let versions = kube.requests_to("/version").len();
    server.registry.set(
        "alpha",
        entry_files(
            "Alpha renamed",
            &kube.url(),
            "alpha-token",
            "[{name: team-a}]",
        ),
    );
    wait_until(|| {
        core.catalog_list()
            .iter()
            .any(|entry| entry.name == "Alpha renamed")
    })
    .await;
    let after = providers.cached("alpha").await.expect("a connection");
    assert!(Arc::ptr_eq(&before, &after), "the same provider");
    assert!(is_connected(&core, "alpha"));
    assert_eq!(
        kube.requests_to("/version").len(),
        versions,
        "no new connection"
    );
}

#[tokio::test]
async fn a_new_token_reconnects_with_it() {
    let (kube, server) = two_clusters().await;
    kube.accept_token("alpha", SERVICE_ACCOUNT, "alpha-token");
    kube.accept_token("alpha-new", SERVICE_ACCOUNT, "alpha-token-2");
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    connect(&server, &alice, "alpha").await;
    let core = server.running_core("alice").expect("a core");
    server.registry.set(
        "alpha",
        entry_files("Alpha", &kube.url(), "alpha-token-2", "[{name: team-a}]"),
    );
    wait_until(|| {
        kube.requests()
            .iter()
            .any(|request| request.token_label.as_deref() == Some("alpha-new"))
    })
    .await;
    wait_until(|| is_connected(&core, "alpha")).await;
}

#[tokio::test]
async fn a_removed_entry_disconnects_and_leaves_the_catalog() {
    let (_kube, server) = two_clusters().await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    connect(&server, &alice, "alpha").await;
    let core = server.running_core("alice").expect("a core");
    server.registry.remove("alpha");
    wait_until(|| ids(&core).is_empty()).await;
    wait_until(|| !is_connected(&core, "alpha")).await;
}

#[tokio::test]
async fn a_group_the_person_loses_takes_its_clusters_away() {
    let (_kube, server) = two_clusters().await;
    let (alice, record) = server.create_session("alice", &["team-a", "team-b"]).await;
    connect(&server, &alice, "alpha").await;
    connect(&server, &alice, "beta").await;
    let core = server.running_core("alice").expect("a core");
    let mut refreshed = record.clone();
    refreshed.groups = vec!["team-b".to_string()];
    let saved = server
        .server
        .state()
        .sessions
        .save_refreshed(refreshed)
        .await
        .expect("the store answers");
    assert!(saved);
    wait_until(|| ids(&core) == ["beta"]).await;
    wait_until(|| !is_connected(&core, "alpha")).await;
    assert!(
        is_connected(&core, "beta"),
        "a cluster the person keeps stays connected"
    );
}

#[tokio::test]
async fn a_new_sign_in_brings_its_groups() {
    let (_kube, server) = two_clusters().await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    assert_eq!(
        server.call(&alice, TAB, "catalog_list", "").await.status,
        200
    );
    let core = server.running_core("alice").expect("a core");
    assert_eq!(ids(&core), ["alpha"]);
    server.create_session("alice", &["team-a", "team-b"]).await;
    wait_until(|| ids(&core) == ["alpha", "beta"]).await;
}

/// Finds every connection unavailable until told to work.
struct Flaky {
    works: AtomicBool,
    inner: BuiltinCredentials,
}

impl CredentialSource for Flaky {
    fn connection<'a>(
        &'a self,
        entry: &'a RegistryEntry,
    ) -> BoxFuture<'a, Result<ClusterConnection, CredentialError>> {
        Box::pin(async move {
            if !self.works.load(Ordering::SeqCst) {
                return Err(CredentialError::Unavailable("throttled".to_string()));
            }
            self.inner.connect(entry).await
        })
    }
}

#[tokio::test]
async fn a_failed_connection_reaches_a_running_core_once_it_works() {
    let kube = fake().await;
    let source = Arc::new(Flaky {
        works: AtomicBool::new(false),
        inner: BuiltinCredentials::new(None),
    });
    let mut setup = Setup::new();
    setup.clusters = vec![(
        "alpha".to_string(),
        entry_files("Alpha", &kube.url(), "alpha-token", "[{name: team-a}]"),
    )];
    let adjusted = source.clone();
    setup.adjust = Some(Box::new(move |options| options.credentials = adjusted));
    let server = TestServer::start(setup).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    assert_eq!(
        server.call(&alice, TAB, "catalog_list", "").await.status,
        200
    );
    let core = server.running_core("alice").expect("a core");
    assert!(ids(&core).is_empty());

    source.works.store(true, Ordering::SeqCst);
    server
        .clock
        .advance(TimeDelta::seconds(RETRY_AFTER_SECONDS));
    run_maintenance_once(server.server.state()).await;
    wait_until(|| ids(&core) == ["alpha"]).await;
}

/// Puts the address `server` holds in each connection, as a cloud entry's look-up gives its
/// cluster's address, and counts the asks and the `forget` calls.
struct Moving {
    server: Mutex<String>,
    asks: AtomicUsize,
    forgets: AtomicUsize,
    inner: BuiltinCredentials,
}

impl CredentialSource for Moving {
    fn connection<'a>(
        &'a self,
        entry: &'a RegistryEntry,
    ) -> BoxFuture<'a, Result<ClusterConnection, CredentialError>> {
        Box::pin(async move {
            self.asks.fetch_add(1, Ordering::SeqCst);
            let mut connection = self.inner.connect(entry).await?;
            connection.server = self.server.lock().expect("the address").clone();
            Ok(connection)
        })
    }

    fn forget(&self, _entry: &RegistryEntry) {
        self.forgets.fetch_add(1, Ordering::SeqCst);
    }
}

fn server_of(core: &AppCore, id: &str) -> Option<String> {
    core.catalog_list()
        .into_iter()
        .find(|entry| entry.id == id)
        .and_then(|entry| entry.server)
}

#[tokio::test]
async fn an_unreachable_cluster_is_looked_up_again_and_its_new_address_reaches_the_core() {
    let kube = fake().await;
    let source = Arc::new(Moving {
        server: Mutex::new("https://127.0.0.1:9".to_string()),
        asks: AtomicUsize::new(0),
        forgets: AtomicUsize::new(0),
        inner: BuiltinCredentials::new(None),
    });
    let mut setup = Setup::new();
    setup.clusters = vec![(
        "alpha".to_string(),
        entry_files("Alpha", &kube.url(), "alpha-token", "[{name: team-a}]"),
    )];
    let adjusted = source.clone();
    setup.adjust = Some(Box::new(move |options| options.credentials = adjusted));
    let server = TestServer::start(setup).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    assert_eq!(
        server.call(&alice, TAB, "catalog_list", "").await.status,
        200
    );
    let core = server.running_core("alice").expect("a core");
    assert_eq!(
        server_of(&core, "alpha").as_deref(),
        Some("https://127.0.0.1:9")
    );

    *source.server.lock().expect("the address") = kube.url();
    let answer = server
        .call(&alice, TAB, "cluster_connect", r#"{"id":"alpha"}"#)
        .await;
    let state = answer.json();
    assert_eq!(state["ok"]["status"], json!("failed"), "{}", answer.body);
    assert_eq!(state["ok"]["kind"], json!("unreachable"), "{}", answer.body);

    wait_until(|| {
        source.forgets.load(Ordering::SeqCst) == 1 && source.asks.load(Ordering::SeqCst) == 2
    })
    .await;
    wait_until(|| server_of(&core, "alpha") == Some(kube.url())).await;
    connect(&server, &alice, "alpha").await;
    assert_eq!(
        source.forgets.load(Ordering::SeqCst),
        1,
        "one look-up per interval"
    );
}

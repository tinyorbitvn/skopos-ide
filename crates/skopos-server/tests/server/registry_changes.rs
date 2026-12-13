use std::sync::Arc;

use serde_json::json;
use skopos_core::app_core::AppCore;
use skopos_core::cluster::ConnectionState;
use skopos_fakekube::FakeKube;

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

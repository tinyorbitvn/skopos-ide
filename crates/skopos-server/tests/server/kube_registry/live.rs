//! The jobs' loop with a person connected (decisions 7 and 8 of the F1 brief). The loop looks
//! at the pod's manual clock every 50 ms; each test moves that clock by less than the five
//! minutes after which an idle person's core stops.

use std::sync::Arc;
use std::time::Duration;

use chrono::TimeDelta;
use serde_json::json;
use skopos_server::credentials::production::cell::TokenSource;
use skopos_server::credentials::production::credentials_with;
use skopos_server::credentials::production::source::KubeCredentials;
use skopos_server::credentials::ClusterConnection;
use skopos_server::registry::production::cluster_store;

use super::fake_cloud::no_cloud;
use super::pod::{server_with, Pod, Target, NAMESPACE};
use crate::clusters::pods_list_body;
use crate::support::{start_time, wait_until, TestServer};

const TAB: &str = "tab-0001";
const TICK: Duration = Duration::from_millis(50);

fn start() -> i64 {
    start_time().timestamp()
}

/// A pod whose entry `alpha` has a 24-hour JWT labelled `original` with its half-life 120 s
/// after the start, and a server whose jobs run.
async fn live() -> (Pod, Target, TestServer, Arc<KubeCredentials>) {
    let pod = Pod::start().await;
    let target = Target::start().await;
    target.kube.add_pod("default", "web-1");
    let token = target.token("original", start() - 43_080, start() + 43_320);
    pod.put("alpha", &target.entry(&token));
    let env = pod.env();
    let store = cluster_store(&env).await.expect("a store");
    let source = credentials_with(
        &env,
        NAMESPACE,
        &pod.in_cluster(),
        no_cloud(pod.clock.clone()),
        TICK,
    )
    .await
    .expect("credentials");
    let server = server_with(&env, store, source.clone()).await;
    (pod, target, server, source)
}

/// alice, connected to alpha.
async fn connected(server: &TestServer) -> (String, crate::support::Socket) {
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    let socket = server.connect(&alice, TAB).await;
    let answer = server
        .call(&alice, TAB, "cluster_connect", r#"{"id":"alpha"}"#)
        .await;
    assert_eq!(
        answer.json()["ok"]["status"],
        json!("connected"),
        "{}",
        answer.body
    );
    (alice, socket)
}

/// Lists alpha's pods as alice; returns the token labels of the requests the list made.
async fn list_labels(server: &TestServer, target: &Target, alice: &str) -> Vec<Option<String>> {
    let seen = target.kube.requests().len();
    let list = server
        .call(alice, TAB, "resources_list", &pods_list_body("alpha"))
        .await;
    assert_eq!(
        list.json()["ok"][0]["metadata"]["name"],
        json!("web-1"),
        "{}",
        list.body
    );
    let requests = target.kube.requests();
    assert!(requests.len() > seen, "the list reached the cluster");
    requests[seen..]
        .iter()
        .map(|request| request.token_label.clone())
        .collect()
}

/// alpha's cached connection. A change of `token` makes the cache ask the source again, and
/// the slot has no connection until that ask (no I/O) stores one: wait up to 5 s for it.
async fn cached(server: &TestServer) -> Arc<ClusterConnection> {
    for _ in 0..250 {
        if let Some(connection) = server
            .server
            .state()
            .users
            .providers()
            .cached("alpha")
            .await
        {
            return connection;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("alpha has no cached connection after 5 s");
}

async fn wait_for_renewal(source: &KubeCredentials) {
    wait_until(|| {
        source
            .cell("alpha")
            .and_then(|cell| cell.in_use())
            .is_some_and(|in_use| in_use.source == TokenSource::Renewed)
    })
    .await;
}

#[tokio::test]
async fn a_renewed_token_reaches_a_connected_person_without_a_reconnect() {
    let (pod, target, server, source) = live().await;
    let (alice, _socket) = connected(&server).await;
    let before = cached(&server).await;
    let versions = target.kube.request_count("/version");
    pod.clock.advance(TimeDelta::seconds(121));
    wait_for_renewal(&source).await;
    for label in list_labels(&server, &target, &alice).await {
        assert_eq!(label.as_deref(), Some("token-request-1"));
    }
    let after = cached(&server).await;
    assert!(Arc::ptr_eq(&before, &after), "the cached connection stays");
    assert!(
        Arc::ptr_eq(&before.token, &after.token),
        "the same provider"
    );
    assert_eq!(
        target.kube.request_count("/version"),
        versions,
        "no reconnect"
    );
}

#[tokio::test]
async fn a_recheck_that_kept_the_connection_still_gets_the_renewed_token() {
    let (pod, target, server, source) = live().await;
    let (alice, _socket) = connected(&server).await;
    let before = cached(&server).await;
    // The connection is fresh and was never rechecked, so the cache's 30-second guard lets
    // this recheck ask the source again.
    server.server.state().users.recheck_cluster("alpha").await;
    let kept = cached(&server).await;
    assert!(
        Arc::ptr_eq(&before, &kept),
        "same address and CA: the connection is kept"
    );
    pod.clock.advance(TimeDelta::seconds(121));
    wait_for_renewal(&source).await;
    for label in list_labels(&server, &target, &alice).await {
        assert_eq!(label.as_deref(), Some("token-request-1"));
    }
    let after = cached(&server).await;
    assert!(Arc::ptr_eq(&before.token, &after.token));
}

#[tokio::test]
async fn a_token_replaced_from_outside_reaches_the_connection() {
    let (pod, target, server, source) = live().await;
    let (alice, _socket) = connected(&server).await;
    let before = cached(&server).await;
    let versions = target.kube.request_count("/version");
    let replacement = target.token("original-2", start() - 400, start() + 86_000);
    pod.put("alpha", &target.entry(&replacement));
    wait_until(|| {
        source
            .cell("alpha")
            .and_then(|cell| cell.in_use())
            .is_some_and(|in_use| in_use.token.expose() == replacement)
    })
    .await;
    for label in list_labels(&server, &target, &alice).await {
        assert_eq!(label.as_deref(), Some("original-2"));
    }
    let after = cached(&server).await;
    assert!(
        Arc::ptr_eq(&before.token, &after.token),
        "the same provider"
    );
    assert_eq!(
        target.kube.request_count("/version"),
        versions,
        "no reconnect"
    );
}

use serde_json::json;

use crate::clusters::{catalog_ids, entry_files, fake};
use crate::support::{Setup, TestServer};

const TAB: &str = "tab-0001";

#[tokio::test]
async fn each_person_sees_the_clusters_of_their_groups() {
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
        (
            "shared".to_string(),
            entry_files(
                "Shared",
                &kube.url(),
                "shared-token",
                "[{name: team-b}, {name: team-a}]",
            ),
        ),
    ];
    let server = TestServer::start(setup).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    let (bob, _) = server.create_session("bob", &["team-b", "other"]).await;
    let (carol, _) = server.create_session("carol", &["nobody"]).await;
    let list = |answer| catalog_ids(&answer);
    assert_eq!(
        list(server.call(&alice, TAB, "catalog_list", "").await),
        ["alpha", "shared"]
    );
    assert_eq!(
        list(server.call(&bob, TAB, "catalog_list", "").await),
        ["beta", "shared"]
    );
    assert!(list(server.call(&carol, TAB, "catalog_list", "").await).is_empty());
    assert!(server.running_core("alice").is_some());
    assert!(server.running_core("dan").is_none(), "no request, no core");

    let elsewhere = server
        .call(&alice, TAB, "cluster_connect", r#"{"id":"beta"}"#)
        .await;
    assert_eq!(elsewhere.status, 200);
    assert_eq!(elsewhere.json()["error"]["code"], json!("NotFound"));
    let no_id = server.call(&alice, TAB, "cluster_connect", "{}").await;
    assert_eq!(no_id.status, 200);
    assert_eq!(no_id.json()["error"]["code"], json!("InvalidInput"));
    let message = no_id.json()["error"]["message"]
        .as_str()
        .map(str::to_string);
    assert!(message.is_some_and(|message| message.starts_with("Invalid arguments")));
}

#[tokio::test]
async fn requests_act_as_the_person_with_the_matching_groups_only() {
    let kube = fake().await;
    kube.accept_token(
        "alpha",
        "system:serviceaccount:skopos:skopos-web",
        "alpha-token",
    );
    let mut setup = Setup::new();
    setup.username_prefix = "corp:".to_string();
    setup.groups_prefix = "corp-group:".to_string();
    setup.clusters = vec![(
        "alpha".to_string(),
        entry_files(
            "Alpha",
            &kube.url(),
            "alpha-token",
            "[{name: team-a, namespaces: [team-a]}, {name: platform-team}]",
        ),
    )];
    let server = TestServer::start(setup).await;
    let (alice, _) = server
        .create_session("alice", &["platform-team", "team-a", "unrelated"])
        .await;
    let answer = server
        .call(&alice, TAB, "cluster_connect", r#"{"id":"alpha"}"#)
        .await;
    assert_eq!(
        answer.json()["ok"]["status"],
        json!("connected"),
        "{}",
        answer.body
    );
    let requests = kube.requests();
    assert!(!requests.is_empty());
    for request in &requests {
        assert_eq!(
            request.impersonate_user.as_deref(),
            Some("corp:alice"),
            "{}",
            request.path
        );
        assert_eq!(
            request.impersonate_groups,
            ["corp-group:team-a", "corp-group:platform-team"],
            "{}",
            request.path
        );
        assert_eq!(
            request.token_label.as_deref(),
            Some("alpha"),
            "{}",
            request.path
        );
    }
}

#[tokio::test]
async fn connecting_past_clusters_per_user_is_refused() {
    let kube = fake().await;
    let mut setup = Setup::new();
    setup.clusters_per_user = 1;
    setup.clusters = vec![
        (
            "alpha".to_string(),
            entry_files("Alpha", &kube.url(), "alpha-token", "[{name: team-a}]"),
        ),
        (
            "beta".to_string(),
            entry_files("Beta", &kube.url(), "beta-token", "[{name: team-a}]"),
        ),
    ];
    let server = TestServer::start(setup).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    let connect = |id: &str| format!(r#"{{"id":"{id}"}}"#);
    let first = server
        .call(&alice, TAB, "cluster_connect", &connect("alpha"))
        .await;
    assert_eq!(
        first.json()["ok"]["status"],
        json!("connected"),
        "{}",
        first.body
    );
    let again = server
        .call(&alice, TAB, "cluster_connect", &connect("alpha"))
        .await;
    assert_eq!(
        again.json()["ok"]["status"],
        json!("connected"),
        "the same cluster again"
    );
    let refused = server
        .call(&alice, TAB, "cluster_connect", &connect("beta"))
        .await;
    assert_eq!(refused.status, 429);
    assert_eq!(
        refused.json()["error"]["message"],
        json!("Limit reached: 1 clusters")
    );
    let off = server
        .call(&alice, TAB, "cluster_disconnect", &connect("alpha"))
        .await;
    assert_eq!(off.json(), json!({ "ok": null }));
    let second = server
        .call(&alice, TAB, "cluster_connect", &connect("beta"))
        .await;
    assert_eq!(
        second.json()["ok"]["status"],
        json!("connected"),
        "{}",
        second.body
    );
}

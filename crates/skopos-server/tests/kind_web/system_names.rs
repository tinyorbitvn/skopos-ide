//! `system:` names never reach the cluster, even with empty prefixes: the server leaves the
//! cluster out of such a person's list, so a connect is refused before any request. A person
//! with an ordinary name on the same server does reach the API server.

use serde_json::json;

use crate::cluster::{admin_client, kind_entry, wide_client, ENTRY, VIEWERS};
use crate::support::{Answer, Setup, TestServer};

const TAB: &str = "tab-0001";
const DAVE: &str = "skopos-kind-dave";
const ERIN: &str = "skopos-kind-erin";

fn catalog_ids(answer: &Answer) -> Vec<String> {
    let json = answer.json();
    let entries = json["ok"]
        .as_array()
        .unwrap_or_else(|| panic!("a catalog: {}", answer.body));
    entries
        .iter()
        .map(|entry| entry["id"].as_str().unwrap_or_default().to_string())
        .collect()
}

#[tokio::test]
#[ignore = "needs the skopos-e2e kind cluster and scripts/web-kind-up.sh"]
async fn kind_system_names_never_reach_the_cluster() {
    let client = admin_client().await;
    let groups = format!("[{{name: {VIEWERS}}}, {{name: 'system:masters'}}]");
    let mut setup = Setup::new();
    setup.username_prefix = String::new();
    setup.groups_prefix = String::new();
    setup.clusters = vec![kind_entry(&client, &groups).await];
    let mut server = TestServer::start(setup).await;
    server.client = wide_client();
    let connect = json!({ "id": ENTRY }).to_string();

    for (user, group) in [("system:admin", VIEWERS), (DAVE, "system:masters")] {
        let (cookie, _) = server.create_session(user, &[group]).await;
        let catalog = server.call(&cookie, TAB, "catalog_list", "").await;
        assert!(
            catalog_ids(&catalog).is_empty(),
            "{user} in {group}: {}",
            catalog.body
        );
        let refused = server.call(&cookie, TAB, "cluster_connect", &connect).await;
        assert_eq!(
            refused.json()["error"]["code"],
            json!("NotFound"),
            "{user} in {group}: {}",
            refused.body
        );
    }

    // The control: an ordinary name reaches the API server, which refuses to let the server
    // impersonate the unprefixed group (the target chart lists `oidc:` names only).
    let (erin, _) = server.create_session(ERIN, &[VIEWERS]).await;
    let catalog = server.call(&erin, TAB, "catalog_list", "").await;
    assert_eq!(catalog_ids(&catalog), [ENTRY], "{}", catalog.body);
    let failed = server.call(&erin, TAB, "cluster_connect", &connect).await;
    let answer = failed.json();
    let state = &answer["ok"];
    assert_eq!(state["status"], json!("failed"), "{}", failed.body);
    assert_eq!(state["kind"], json!("forbidden"), "{}", failed.body);
    let message = state["message"].as_str().unwrap_or_default();
    assert!(message.contains(&format!("\"{VIEWERS}\"")), "{message}");
}

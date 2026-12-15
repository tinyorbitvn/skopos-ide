//! Two people in different groups through the server, against the real API server: each sees
//! what their own groups allow, and every refusal names that person with the server's prefix,
//! never the server's ServiceAccount. A third person's group is in the entry but not in the
//! target chart, so the API server refuses to let the server impersonate it.

use serde_json::json;

use crate::cluster::{
    admin_client, bind_view, create_pod, kind_entry, wait_until_allowed, wide_client,
    with_namespaces, ENTRY, NOBODY, OUTSIDER, PREFIX, VIEWERS,
};
use crate::support::{Answer, Setup, TestServer};

const TAB: &str = "tab-0001";
const A: &str = "skopos-kind-web-a";
const B: &str = "skopos-kind-web-b";
const POD: &str = "skopos-kind-web-pod";
const ALICE: &str = "skopos-kind-alice";
const BOB: &str = "skopos-kind-bob";
const CAROL: &str = "skopos-kind-carol";

fn connect_body() -> String {
    json!({ "id": ENTRY }).to_string()
}

/// The arguments of `resources_list` for the pods of `namespace`.
fn pods_in(namespace: &str) -> String {
    json!({
        "clusterId": ENTRY,
        "resource": { "group": "", "version": "v1", "plural": "pods", "kind": "Pod", "namespaced": true },
        "namespace": namespace,
    })
    .to_string()
}

/// The names of the objects of a `resources_list` answer.
fn names(answer: &Answer) -> Vec<String> {
    let json = answer.json();
    let objects = json["ok"]
        .as_array()
        .unwrap_or_else(|| panic!("a list: {}", answer.body));
    objects
        .iter()
        .map(|object| {
            object["metadata"]["name"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

/// `answer` is the API server's refusal of `user` (given without the server's prefix), and
/// does not name the server's ServiceAccount.
fn assert_refused_as(answer: &Answer, user: &str) {
    let json = answer.json();
    assert_eq!(json["error"]["code"], json!("Forbidden"), "{}", answer.body);
    let message = json["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains(&format!("User \"{PREFIX}{user}\"")),
        "{message}"
    );
    assert!(!message.contains("system:serviceaccount"), "{message}");
}

async fn assert_connected(server: &TestServer, cookie: &str) {
    let connected = server
        .call(cookie, TAB, "cluster_connect", &connect_body())
        .await;
    assert_eq!(
        connected.json()["ok"]["status"],
        json!("connected"),
        "{}",
        connected.body
    );
}

#[tokio::test]
#[ignore = "needs the skopos-e2e kind cluster and scripts/web-kind-up.sh"]
async fn kind_two_people_see_what_their_groups_allow() {
    let client = admin_client().await;
    with_namespaces(&client, &[A, B], async {
        for namespace in [A, B] {
            create_pod(&client, namespace, POD).await;
        }
        bind_view(&client, A, VIEWERS).await;
        wait_until_allowed(&client, ALICE, VIEWERS, A).await;

        let groups = format!(
            "[{{name: {VIEWERS}, namespaces: [{A}]}}, {{name: {NOBODY}}}, {{name: {OUTSIDER}}}]"
        );
        let mut setup = Setup::new();
        setup.clusters = vec![kind_entry(&client, &groups).await];
        let mut server = TestServer::start(setup).await;
        server.client = wide_client();

        // Alice's group may read A, and only A.
        let (alice, _) = server.create_session(ALICE, &[VIEWERS]).await;
        assert_connected(&server, &alice).await;
        let in_a = server
            .call(&alice, TAB, "resources_list", &pods_in(A))
            .await;
        assert_eq!(names(&in_a), [POD], "{}", in_a.body);
        let in_b = server
            .call(&alice, TAB, "resources_list", &pods_in(B))
            .await;
        assert_refused_as(&in_b, ALICE);

        // Bob's group may be impersonated but nothing binds it: refused in both, as Bob.
        let (bob, _) = server.create_session(BOB, &[NOBODY]).await;
        assert_connected(&server, &bob).await;
        for namespace in [A, B] {
            let refused = server
                .call(&bob, TAB, "resources_list", &pods_in(namespace))
                .await;
            assert_refused_as(&refused, BOB);
        }

        // Carol's group is in the entry but not in the target chart: the API server refuses to
        // let the server impersonate it, so her connection fails before any list.
        let (carol, _) = server.create_session(CAROL, &[OUTSIDER]).await;
        let failed = server
            .call(&carol, TAB, "cluster_connect", &connect_body())
            .await;
        let answer = failed.json();
        let state = &answer["ok"];
        assert_eq!(state["status"], json!("failed"), "{}", failed.body);
        assert_eq!(state["kind"], json!("forbidden"), "{}", failed.body);
        let message = state["message"].as_str().unwrap_or_default();
        assert!(message.contains("impersonate"), "{message}");
        assert!(
            message.contains(&format!("{PREFIX}{OUTSIDER}")),
            "{message}"
        );
    })
    .await;
}

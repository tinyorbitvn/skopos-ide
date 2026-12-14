use std::time::Duration;

use serde_json::json;

use crate::clusters::{entry_files, fake, next_event, no_frame_within};
use crate::support::{Setup, TestServer};

#[tokio::test]
async fn a_persons_events_reach_every_tab_of_theirs_and_no_one_elses() {
    let kube = fake().await;
    let mut setup = Setup::new();
    setup.clusters = vec![(
        "alpha".to_string(),
        entry_files("Alpha", &kube.url(), "alpha-token", "[{name: team-a}]"),
    )];
    let server = TestServer::start(setup).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    let (alice_again, _) = server.create_session("alice", &["team-a"]).await;
    let (bob, _) = server.create_session("bob", &["team-a"]).await;
    let mut one = server.connect(&alice, "tab-0001").await;
    let mut two = server.connect(&alice, "tab-0002").await;
    let mut socket_only = server.connect(&alice_again, "tab-0001").await;
    let mut bobs = server.connect(&bob, "tab-0001").await;
    let answer = server
        .call(&alice, "tab-0001", "cluster_connect", r#"{"id":"alpha"}"#)
        .await;
    assert_eq!(
        answer.json()["ok"]["status"],
        json!("connected"),
        "{}",
        answer.body
    );
    for socket in [&mut one, &mut two, &mut socket_only] {
        let state = next_event(socket, "cluster://state").await;
        assert_eq!(state["id"], json!("alpha"));
    }
    assert_eq!(
        no_frame_within(&mut bobs, Duration::from_millis(500)).await,
        None,
        "bob's tab gets none of alice's events"
    );
}

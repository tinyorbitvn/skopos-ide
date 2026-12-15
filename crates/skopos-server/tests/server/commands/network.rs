//! Tests of the `network` commands (see `src/commands/network.rs`).

use serde_json::{json, Value};
use skopos_fakekube::FakeResource;

use super::resources::assert_complete;
use super::resources::{error_of, Fixture, TAB};
use crate::clusters::next_channel_event;
use crate::support::wait_until;
use skopos_server::commands::network;

/// The kinds the reachability watches, beyond the fake's own.
fn reach_kinds() -> Vec<FakeResource> {
    vec![
        FakeResource::new("apps", "v1", "ReplicaSet", "replicasets", true),
        FakeResource::new("batch", "v1", "Job", "jobs", true),
        FakeResource::new(
            "networking.k8s.io",
            "v1",
            "NetworkPolicy",
            "networkpolicies",
            true,
        ),
    ]
}

fn subscribe_args(cluster: &str, channel: u32) -> Value {
    json!({ "clusterId": cluster, "namespace": "default", "onEvent": { "__channel": channel } })
}

#[tokio::test]
async fn the_reachability_reaches_its_tab_and_ends_on_unsubscribe_and_with_the_socket() {
    let fixture = Fixture::start("", reach_kinds()).await;
    fixture.kube.add_pod("default", "web-1");
    fixture
        .refused_without_tab("network_reachability_subscribe", subscribe_args("alpha", 3))
        .await;

    let mut socket = fixture.server.connect(&fixture.alice, TAB).await;
    let first = fixture
        .call("network_reachability_subscribe", subscribe_args("alpha", 3))
        .await;
    assert!(
        first["ok"].is_string(),
        "network_reachability_subscribe: {first}"
    );
    let snapshot = next_channel_event(&mut socket, 3, "snapshot").await;
    assert_eq!(snapshot["namespace"], json!("default"), "{snapshot}");
    assert_eq!(fixture.server.stream_count("alice"), 1);
    let ended = fixture
        .call(
            "network_reachability_unsubscribe",
            json!({ "subscriptionId": first["ok"] }),
        )
        .await;
    assert_eq!(
        ended,
        json!({ "ok": null }),
        "network_reachability_unsubscribe"
    );
    wait_until(|| fixture.server.stream_count("alice") == 0).await;

    let second = fixture
        .call("network_reachability_subscribe", subscribe_args("alpha", 4))
        .await;
    assert!(
        second["ok"].is_string(),
        "network_reachability_subscribe: {second}"
    );
    assert_eq!(fixture.server.stream_count("alice"), 1);
    socket.close(None).await.expect("the socket closes");
    wait_until(|| fixture.server.stream_count("alice") == 0).await;
    for command in [
        "network_reachability_subscribe",
        "network_reachability_unsubscribe",
    ] {
        assert!(
            fixture.lines_of(command).is_empty(),
            "{command} writes no line"
        );
    }
}

#[tokio::test]
async fn a_cluster_outside_the_list_is_never_reached() {
    let fixture = Fixture::start("", reach_kinds()).await;
    let _socket = fixture.server.connect(&fixture.alice, TAB).await;
    let refused = fixture
        .call("network_reachability_subscribe", subscribe_args("beta", 3))
        .await;
    assert_eq!(
        error_of(&refused),
        ("InvalidInput", "cluster beta is disconnected"),
        "network_reachability_subscribe: {refused}"
    );
    assert_eq!(
        fixture.server.stream_count("alice"),
        0,
        "the refused stream holds no room"
    );
    fixture.assert_beta_never_reached();
}

#[test]
fn every_desktop_command_of_network_is_registered_or_left_out() {
    assert_complete(
        "network",
        include_str!("../../../../skopos-app/src/commands/network.rs"),
        network::register,
        network::LEFT_OUT,
        network::WEB_ONLY,
    );
}

//! Tests of the `topology` commands (see `src/commands/topology.rs`).

use serde_json::{json, Value};

use super::resources::assert_complete;
use super::resources::{error_of, Fixture, TAB};
use crate::clusters::next_channel_event;
use crate::support::wait_until;
use skopos_server::commands::topology;

fn subscribe_args(cluster: &str, channel: u32) -> Value {
    json!({ "clusterId": cluster, "onEvent": { "__channel": channel } })
}

/// A ready node in `zone`.
fn node(name: &str, zone: &str) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "Node",
        "metadata": { "name": name, "labels": { "topology.kubernetes.io/zone": zone } },
        "spec": {},
        "status": {
            "allocatable": { "cpu": "4", "memory": "16Gi", "pods": "110" },
            "conditions": [{ "type": "Ready", "status": "True" }],
        },
    })
}

#[tokio::test]
async fn the_topology_reaches_its_tab_and_ends_on_unsubscribe_and_with_the_socket() {
    let fixture = Fixture::start("", Vec::new()).await;
    fixture.kube.upsert("nodes", node("n1", "zone-a"));
    fixture
        .refused_without_tab("node_topology_subscribe", subscribe_args("alpha", 3))
        .await;

    let mut socket = fixture.server.connect(&fixture.alice, TAB).await;
    let first = fixture
        .call("node_topology_subscribe", subscribe_args("alpha", 3))
        .await;
    assert!(first["ok"].is_string(), "node_topology_subscribe: {first}");
    let snapshot = next_channel_event(&mut socket, 3, "snapshot").await;
    assert_eq!(snapshot["snapshot"]["nodeCount"], json!(1), "{snapshot}");
    assert_eq!(fixture.server.stream_count("alice"), 1);
    let ended = fixture
        .call(
            "node_topology_unsubscribe",
            json!({ "subscriptionId": first["ok"] }),
        )
        .await;
    assert_eq!(ended, json!({ "ok": null }), "node_topology_unsubscribe");
    wait_until(|| fixture.server.stream_count("alice") == 0).await;

    let second = fixture
        .call("node_topology_subscribe", subscribe_args("alpha", 4))
        .await;
    assert!(
        second["ok"].is_string(),
        "node_topology_subscribe: {second}"
    );
    assert_eq!(fixture.server.stream_count("alice"), 1);
    socket.close(None).await.expect("the socket closes");
    wait_until(|| fixture.server.stream_count("alice") == 0).await;
    for command in ["node_topology_subscribe", "node_topology_unsubscribe"] {
        assert!(
            fixture.lines_of(command).is_empty(),
            "{command} writes no line"
        );
    }
}

#[tokio::test]
async fn a_cluster_outside_the_list_is_never_reached() {
    let fixture = Fixture::start("", Vec::new()).await;
    let _socket = fixture.server.connect(&fixture.alice, TAB).await;
    let refused = fixture
        .call("node_topology_subscribe", subscribe_args("beta", 3))
        .await;
    assert_eq!(
        error_of(&refused),
        ("InvalidInput", "cluster beta is disconnected"),
        "node_topology_subscribe: {refused}"
    );
    assert_eq!(
        fixture.server.stream_count("alice"),
        0,
        "the refused stream holds no room"
    );
    fixture.assert_beta_never_reached();
}

#[test]
fn every_desktop_command_of_topology_is_registered_or_left_out() {
    assert_complete(
        "topology",
        include_str!("../../../../skopos-app/src/commands/topology.rs"),
        topology::register,
        topology::LEFT_OUT,
        topology::WEB_ONLY,
    );
}

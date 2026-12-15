//! Tests of the `graph` commands (see `src/commands/graph.rs`).

use serde_json::{json, Value};

use super::resources::assert_complete;
use super::resources::{error_of, Fixture, TAB};
use crate::clusters::next_channel_event;
use crate::support::wait_until;
use skopos_server::commands::graph;

fn subscribe_args(cluster: &str, channel: u32) -> Value {
    json!({ "clusterId": cluster, "namespaces": null, "onEvent": { "__channel": channel } })
}

#[tokio::test]
async fn the_graph_reaches_its_tab_and_ends_on_unsubscribe_and_with_the_socket() {
    let fixture = Fixture::start("", Vec::new()).await;
    fixture.kube.add_pod("default", "web-1");
    fixture
        .refused_without_tab("resource_graph_subscribe", subscribe_args("alpha", 3))
        .await;

    let mut socket = fixture.server.connect(&fixture.alice, TAB).await;
    let first = fixture
        .call("resource_graph_subscribe", subscribe_args("alpha", 3))
        .await;
    assert!(first["ok"].is_string(), "resource_graph_subscribe: {first}");
    let snapshot = next_channel_event(&mut socket, 3, "snapshot").await;
    let nodes = snapshot["nodes"].as_array().cloned().unwrap_or_default();
    assert!(
        nodes.iter().any(|node| node["kind"] == json!("Pod")
            && node["namespace"] == json!("default")
            && node["name"] == json!("web-1")),
        "{snapshot}"
    );
    assert_eq!(fixture.server.stream_count("alice"), 1);
    let ended = fixture
        .call(
            "resource_graph_unsubscribe",
            json!({ "subscriptionId": first["ok"] }),
        )
        .await;
    assert_eq!(ended, json!({ "ok": null }), "resource_graph_unsubscribe");
    wait_until(|| fixture.server.stream_count("alice") == 0).await;

    let second = fixture
        .call("resource_graph_subscribe", subscribe_args("alpha", 4))
        .await;
    assert!(
        second["ok"].is_string(),
        "resource_graph_subscribe: {second}"
    );
    assert_eq!(fixture.server.stream_count("alice"), 1);
    socket.close(None).await.expect("the socket closes");
    wait_until(|| fixture.server.stream_count("alice") == 0).await;
    for command in ["resource_graph_subscribe", "resource_graph_unsubscribe"] {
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
        .call("resource_graph_subscribe", subscribe_args("beta", 3))
        .await;
    assert_eq!(
        error_of(&refused),
        ("InvalidInput", "cluster beta is disconnected"),
        "resource_graph_subscribe: {refused}"
    );
    assert_eq!(
        fixture.server.stream_count("alice"),
        0,
        "the refused stream holds no room"
    );
    fixture.assert_beta_never_reached();
}

#[test]
fn every_desktop_command_of_graph_is_registered_or_left_out() {
    assert_complete(
        "graph",
        include_str!("../../../../skopos-app/src/commands/graph.rs"),
        graph::register,
        graph::LEFT_OUT,
        graph::WEB_ONLY,
    );
}

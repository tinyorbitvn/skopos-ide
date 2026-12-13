//! Registry entries on the fake API server, for the tests that reach a cluster.

use std::sync::OnceLock;
use std::time::Duration;

use futures::StreamExt;
use serde_json::{json, Value};
use skopos_fakekube::{FakeKube, FakeKubeConfig};
use skopos_server::registry::EntryFiles;
use skopos_server::secret::SecretString;
use tokio_tungstenite::tungstenite::Message;

use crate::support::{next_message, Answer, Socket};

/// One CA for every entry, so an entry's connection inputs stay the same between reads. The
/// fake API server speaks plain HTTP, so nothing checks it.
pub fn test_ca() -> Vec<u8> {
    static CA: OnceLock<Vec<u8>> = OnceLock::new();
    CA.get_or_init(|| {
        rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])
            .expect("certificate")
            .cert
            .pem()
            .into_bytes()
    })
    .clone()
}

/// A `serviceAccountToken` entry for `server`; `groups` is the YAML of its `groups` list, such
/// as `[{name: team-a, namespaces: [team-a]}]`.
pub fn entry_files(display_name: &str, server: &str, token: &str, groups: &str) -> EntryFiles {
    let config = [
        format!("displayName: {display_name}"),
        format!("server: {server}"),
        "credential:".to_string(),
        "  kind: serviceAccountToken".to_string(),
        format!("groups: {groups}"),
    ]
    .join("\n")
        + "\n";
    EntryFiles {
        config_yaml: Some(config),
        ca_crt: Some(test_ca()),
        token: Some(SecretString::new(token)),
        renewed_token: None,
    }
}

pub async fn fake() -> FakeKube {
    FakeKube::start(FakeKubeConfig::default())
        .await
        .expect("the fake API server starts")
}

/// The cluster ids of a `catalog_list` answer, sorted.
pub fn catalog_ids(answer: &Answer) -> Vec<String> {
    let mut ids: Vec<String> = answer.json()["ok"]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry["id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    ids
}

/// The arguments of `resources_list` for every Pod of `cluster`.
pub fn pods_list_body(cluster: &str) -> String {
    json!({
        "clusterId": cluster,
        "resource": { "group": "", "version": "v1", "plural": "pods", "kind": "Pod", "namespaced": true },
    })
    .to_string()
}

/// The arguments of `resources_subscribe` for every Pod of `cluster`, sent to `channel`.
pub fn pods_subscribe_body(cluster: &str, channel: u32) -> String {
    json!({
        "clusterId": cluster,
        "resource": { "group": "", "version": "v1", "plural": "pods", "kind": "Pod", "namespaced": true },
        "namespaces": [],
        "onEvent": { "__channel": channel },
    })
    .to_string()
}

fn text_frame(message: Message) -> Option<Value> {
    let Message::Text(text) = message else {
        return None;
    };
    serde_json::from_str(text.as_str()).ok()
}

/// The `d` of the next message on `channel` whose `type` is `kind`; fails after 5 s.
pub async fn next_channel_event(socket: &mut Socket, channel: u32, kind: &str) -> Value {
    loop {
        let Some(frame) = text_frame(next_message(socket).await) else {
            continue;
        };
        if frame["c"] == json!(channel) && frame["d"]["type"] == json!(kind) {
            return frame["d"].clone();
        }
    }
}

/// The `d` of the next event named `name`; fails after 5 s.
pub async fn next_event(socket: &mut Socket, name: &str) -> Value {
    loop {
        let Some(frame) = text_frame(next_message(socket).await) else {
            continue;
        };
        if frame["e"] == json!(name) {
            return frame["d"].clone();
        }
    }
}

/// The first frame other than a heartbeat within `wait`, if any.
pub async fn no_frame_within(socket: &mut Socket, wait: Duration) -> Option<Value> {
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, socket.next()).await {
            Err(_) => return None,
            Ok(Some(Ok(message))) => {
                if let Some(frame) = text_frame(message) {
                    if frame.get("h").is_none() {
                        return Some(frame);
                    }
                }
            }
            Ok(_) => return None,
        }
    }
}

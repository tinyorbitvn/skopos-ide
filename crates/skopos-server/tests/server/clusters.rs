//! Registry entries on the fake API server, for the tests that reach a cluster.

use std::sync::OnceLock;

use skopos_fakekube::{FakeKube, FakeKubeConfig};
use skopos_server::registry::EntryFiles;
use skopos_server::secret::SecretString;

use crate::support::Answer;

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

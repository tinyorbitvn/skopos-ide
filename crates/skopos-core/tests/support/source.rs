//! A core whose clusters come from a list (`catalog::source`).

use std::path::Path;
use std::sync::Arc;

use skopos_core::app_core::AppCore;
use skopos_core::auth_providers::StaticToken;
use skopos_core::catalog::source::{ClusterSource, SourceCluster, SourceList};
use skopos_core::cluster::Impersonation;
use skopos_core::paths::AppPaths;
use skopos_core::policy::{ClusterPolicy, SettingsPolicy};
use skopos_core::secrets::MemorySecretStore;

/// A cluster at `server` that acts as `alice` of `team-a` with the token `fake-token`, and
/// falls back to the `default` namespace.
pub fn fake_cluster(id: &str, server: &str, policy: ClusterPolicy) -> SourceCluster {
    SourceCluster {
        id: id.to_owned(),
        name: format!("Cluster {id}"),
        server: server.to_owned(),
        ca_pem: None,
        proxy_url: None,
        token: Arc::new(StaticToken::new("fake-token")),
        impersonation: Some(Impersonation::new("alice", vec!["team-a".to_owned()]).unwrap()),
        namespaces: vec!["default".to_owned()],
        policy,
    }
}

/// A core under `root` that takes its clusters from `list`.
pub async fn list_core(root: &Path, list: &SourceList, settings: SettingsPolicy) -> AppCore {
    let paths = AppPaths::under(&root.join("app"), &root.join("home"));
    AppCore::start_with_source(
        paths,
        Arc::new(MemorySecretStore::default()),
        ClusterSource::List(list.clone()),
        settings,
    )
    .await
    .unwrap()
}

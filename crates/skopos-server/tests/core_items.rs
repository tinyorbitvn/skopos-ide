//! Every core item the server uses exists when core is built without `desktop`, and the core
//! futures that command handlers await are `Send` (a handler's future is boxed as `Send`).

use std::sync::Arc;

use skopos_core::app_core::{AppCore, CoreEvent};
use skopos_core::auth_providers::{BoxFuture, StaticToken, Timestamp, Token, TokenProvider};
use skopos_core::blocking::blocking;
use skopos_core::catalog::source::{ClusterSource, SourceCluster, SourceList};
use skopos_core::catalog::ClusterEntry;
use skopos_core::cluster::{ConnectionState, Impersonation};
use skopos_core::error::{CoreResult, ErrorCode, IpcError};
use skopos_core::kubeconfig::{ClusterId, SyncWarning};
use skopos_core::paths::AppPaths;
use skopos_core::policy::{ClusterPolicy, SecretValues, SettingsPolicy};
use skopos_core::resources::{ResourceRef, WatchEvent};
use skopos_core::secrets::{MemorySecretStore, Secret, SecretStore};
use skopos_core::windows::{start_layout, WindowLayout};
use tokio::sync::mpsc;

const OWNER: &str = "w-owner-tab-0001";

struct Fixed;

impl TokenProvider for Fixed {
    fn token(&self) -> BoxFuture<'_, CoreResult<Token>> {
        Box::pin(async move {
            Ok(Token {
                bearer: Secret::new("fixed-token"),
                expires_at: Timestamp::from_second(1_900_000_000).ok(),
            })
        })
    }
}

fn require_send<T: Send>(_value: &T) {}

#[tokio::test]
async fn core_items_exist_without_desktop() {
    let dir = tempfile::tempdir().expect("temp dir");
    let impersonation =
        Impersonation::new("oidc:alice", vec!["oidc:team-a".to_owned()]).expect("impersonation");
    let cluster = SourceCluster {
        id: "alpha".to_owned(),
        name: "Cluster alpha".to_owned(),
        server: "http://127.0.0.1:9".to_owned(),
        ca_pem: None,
        proxy_url: None,
        token: Arc::new(Fixed),
        impersonation: Some(impersonation),
        namespaces: vec!["default".to_owned()],
        policy: ClusterPolicy::STRICT,
    };
    let _static_token: Arc<dyn TokenProvider> = Arc::new(StaticToken::new("static-token"));
    let list = SourceList::new(vec![cluster]).expect("list");
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let root = dir.path().join("person");
    let paths = AppPaths::under(&root, &root.join("home"));
    let start = AppCore::start_with_source(
        paths,
        secrets,
        ClusterSource::List(list.clone()),
        SettingsPolicy::Web,
    );
    require_send(&start);
    let core = start.await.expect("the core starts");
    let _events = core.subscribe();

    let entries: Vec<ClusterEntry> = core.catalog_list();
    let ids: Vec<&str> = entries.iter().map(|entry| entry.id.as_str()).collect();
    assert_eq!(ids, ["alpha"]);
    let id: ClusterId = "alpha".to_owned();
    assert_eq!(core.cluster_state(&id), ConnectionState::Disconnected);
    assert_eq!(core.cluster_policy(&id).secret_values, SecretValues::Hidden);

    {
        let connect = core.cluster_connect(&id);
        require_send(&connect);
    }
    {
        let disconnect = core.cluster_disconnect(&id);
        require_send(&disconnect);
    }
    let pods = ResourceRef {
        group: String::new(),
        version: "v1".to_owned(),
        plural: "pods".to_owned(),
        kind: "Pod".to_owned(),
        namespaced: true,
    };
    {
        let read = core.resources_list(&id, &pods, Some("default"), None, None);
        require_send(&read);
    }
    {
        let (tx, _rx) = mpsc::channel::<WatchEvent>(1);
        let watch = core.resources_subscribe(&id, pods.clone(), Vec::new(), tx, OWNER);
        require_send(&watch);
    }
    core.resources_unsubscribe("no-such-subscription");
    core.node_drain_cancel_owned(OWNER);
    core.cert_user_create_cancel_owned(OWNER);
    core.sessions_stop_owned(OWNER);
    core.subscriptions_stop_owned(OWNER);

    let warnings: Vec<SyncWarning> = core.catalog_warnings();
    let _layouts: Vec<WindowLayout> = core.windows_list();
    let mut layout: WindowLayout = start_layout();
    layout.label = OWNER.to_owned();
    let events = [
        CoreEvent::CatalogChanged,
        CoreEvent::KubeconfigWarnings { warnings },
        CoreEvent::PortForwardsChanged {
            forwards: core.portforward_list(),
        },
        CoreEvent::UpdateState {
            state: core.update_state(),
        },
        CoreEvent::WindowLayoutChanged { layout },
        CoreEvent::ClusterState {
            id: id.clone(),
            state: ConnectionState::Disconnected,
        },
    ];
    for event in &events {
        serde_json::to_value(event).expect("a core event encodes");
    }

    let counted = blocking(|| Ok::<usize, IpcError>(1))
        .await
        .expect("blocking work");
    assert_eq!(counted, 1);
    let refused = IpcError::new(ErrorCode::InvalidInput, "refused");
    assert_eq!(refused.code, ErrorCode::InvalidInput);
    list.replace(Vec::new()).expect("an empty list");

    let stop = core.shutdown();
    require_send(&stop);
    stop.await;
}

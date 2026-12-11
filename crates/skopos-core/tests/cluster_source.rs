//! A core whose clusters come from a list a server replaces (web spec §5.2 items 2 and 5).

mod support;

use std::time::{Duration, Instant};

use skopos_core::app_core::AppCore;
use skopos_core::catalog::source::{SourceCluster, SourceList};
use skopos_core::cluster::{ConnectionState, Impersonation};
use skopos_core::error::ErrorCode;
use skopos_core::metrics::{MetricsProviderSetting, RemoteAuth};
use skopos_core::policy::{ClusterPolicy, SettingsPolicy};
use skopos_core::prefs::{ClusterSettings, Prefs};
use skopos_fakekube::{FakeKube, FakeKubeConfig};
use support::source::{fake_cluster, list_core};

const WAIT: Duration = Duration::from_secs(10);

fn connected(state: &ConnectionState) -> bool {
    matches!(state, ConnectionState::Connected { .. })
}

fn disconnected(state: &ConnectionState) -> bool {
    matches!(state, ConnectionState::Disconnected)
}

async fn wait_for(core: &AppCore, id: &str, wanted: fn(&ConnectionState) -> bool) {
    let started = Instant::now();
    loop {
        let state = core.cluster_state(&id.to_owned());
        if wanted(&state) {
            return;
        }
        assert!(started.elapsed() < WAIT, "{id}: {state:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn two_cores_hold_the_same_cluster_id_apart() {
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let alice_root = tempfile::tempdir().unwrap();
    let bob_root = tempfile::tempdir().unwrap();
    let alice_list = SourceList::new(vec![fake_cluster(
        "prod",
        &fake.url(),
        ClusterPolicy::PERMISSIVE,
    )])
    .unwrap();
    let bob_list = SourceList::new(vec![SourceCluster {
        impersonation: Some(Impersonation::new("bob", vec!["team-b".to_owned()]).unwrap()),
        ..fake_cluster("prod", &fake.url(), ClusterPolicy::STRICT)
    }])
    .unwrap();
    let alice = list_core(alice_root.path(), &alice_list, SettingsPolicy::Web).await;
    let bob = list_core(bob_root.path(), &bob_list, SettingsPolicy::Web).await;
    let id = "prod".to_owned();

    let catalog = alice.catalog_list();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].id, "prod");
    assert_eq!(catalog[0].name, "Cluster prod");
    assert!(connected(&alice.cluster_connect(&id).await.unwrap()));
    assert!(connected(&bob.cluster_connect(&id).await.unwrap()));
    assert_eq!(alice.cluster_policy(&id), ClusterPolicy::PERMISSIVE);
    assert_eq!(bob.cluster_policy(&id), ClusterPolicy::STRICT);
    assert_eq!(
        alice.cluster_policy(&"other".to_owned()),
        ClusterPolicy::STRICT
    );

    alice.cluster_disconnect(&id).await.unwrap();
    assert!(disconnected(&alice.cluster_state(&id)));
    assert!(
        connected(&bob.cluster_state(&id)),
        "the other core's cluster stays connected"
    );
    let err = alice
        .catalog_add_pasted("apiVersion: v1\nkind: Config\n")
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(
        err.message,
        "This catalog lists only the clusters its source gives."
    );

    alice.shutdown().await;
    bob.shutdown().await;
}

#[tokio::test]
async fn replacing_the_list_reconnects_only_what_changed() {
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let prod = fake_cluster("prod", &fake.url(), ClusterPolicy::PERMISSIVE);
    let dev = fake_cluster("dev", &fake.url(), ClusterPolicy::PERMISSIVE);
    let list = SourceList::new(vec![prod.clone(), dev.clone()]).unwrap();
    let core = list_core(root.path(), &list, SettingsPolicy::Web).await;
    let prod_id = "prod".to_owned();
    let dev_id = "dev".to_owned();
    assert!(connected(&core.cluster_connect(&prod_id).await.unwrap()));
    assert!(connected(&core.cluster_connect(&dev_id).await.unwrap()));
    let versions = fake.request_count("/version");

    // A new name and policy: nothing reconnects.
    list.replace(vec![
        SourceCluster {
            name: "Production".to_owned(),
            policy: ClusterPolicy::STRICT,
            ..prod.clone()
        },
        dev.clone(),
    ])
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        fake.request_count("/version"),
        versions,
        "an unchanged connection is left alone"
    );
    assert!(connected(&core.cluster_state(&prod_id)));
    assert_eq!(core.cluster_policy(&prod_id), ClusterPolicy::STRICT);
    assert_eq!(core.catalog_list()[0].name, "Production");

    // dev removed and prod's groups changed: dev disconnects, prod reconnects.
    list.replace(vec![SourceCluster {
        impersonation: Some(
            Impersonation::new("alice", vec!["team-a".to_owned(), "team-c".to_owned()]).unwrap(),
        ),
        ..prod.clone()
    }])
    .unwrap();
    wait_for(&core, "dev", disconnected).await;
    let started = Instant::now();
    while fake.request_count("/version") == versions {
        assert!(started.elapsed() < WAIT, "prod did not reconnect");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    wait_for(&core, "prod", connected).await;
    assert_eq!(fake.request_count("/version"), versions + 1);
    assert!(core.catalog_list().iter().all(|entry| entry.id != "dev"));
    let err = core.cluster_connect(&dev_id).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);

    core.shutdown().await;
}

#[tokio::test]
async fn a_cluster_removed_while_it_connects_does_not_stay_connected() {
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let prod = fake_cluster("prod", &fake.url(), ClusterPolicy::PERMISSIVE);
    let list = SourceList::new(vec![prod]).unwrap();
    let core = list_core(root.path(), &list, SettingsPolicy::Web).await;
    let id = "prod".to_owned();

    let connecting = core.clone();
    let connect_id = id.clone();
    let connect = tokio::spawn(async move { connecting.cluster_connect(&connect_id).await });
    list.replace(Vec::new()).unwrap();
    let _ = connect.await.unwrap();
    wait_for(&core, "prod", disconnected).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(disconnected(&core.cluster_state(&id)));

    core.shutdown().await;
}

#[tokio::test]
async fn a_shut_down_core_does_not_connect_again() {
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let prod = fake_cluster("prod", &fake.url(), ClusterPolicy::PERMISSIVE);
    let list = SourceList::new(vec![prod]).unwrap();
    let core = list_core(root.path(), &list, SettingsPolicy::Web).await;
    let id = "prod".to_owned();
    assert!(connected(&core.cluster_connect(&id).await.unwrap()));

    core.shutdown().await;
    assert!(disconnected(&core.cluster_state(&id)));
    let state = core.cluster_connect(&id).await.unwrap();
    assert!(disconnected(&state), "{state:?}");
    assert!(disconnected(&core.cluster_state(&id)));
}

#[tokio::test]
async fn web_settings_are_reset_when_loaded_and_when_set() {
    let root = tempfile::tempdir().unwrap();
    let list = SourceList::new(vec![fake_cluster(
        "prod",
        "https://127.0.0.1:1",
        ClusterPolicy::PERMISSIVE,
    )])
    .unwrap();
    let id = "prod".to_owned();
    let remote = MetricsProviderSetting::Remote {
        url: "https://mimir.example.com/prometheus".to_owned(),
        tenant: None,
        matcher: None,
        auth: RemoteAuth::Anonymous,
        ca_path: None,
    };
    let chosen = ClusterSettings {
        display_name: Some("Production".to_owned()),
        terminal_cwd: Some("/srv".to_owned()),
        metrics_provider: remote.clone(),
        ..ClusterSettings::default()
    };
    let proxied = Prefs {
        http_proxy: Some("http://169.254.169.254:80".to_owned()),
        update_check: false,
        ..Prefs::default()
    };

    // Saved by a core that allows them.
    let allowing = list_core(root.path(), &list, SettingsPolicy::Desktop).await;
    allowing.prefs_set(proxied.clone()).unwrap();
    allowing.cluster_settings_set(&id, chosen.clone()).unwrap();
    assert_eq!(allowing.prefs_get().http_proxy, proxied.http_proxy);
    assert_eq!(allowing.cluster_settings_get(&id).metrics_provider, remote);
    allowing.shutdown().await;
    drop(allowing);

    let web = list_core(root.path(), &list, SettingsPolicy::Web).await;
    let loaded = web.cluster_settings_get(&id);
    assert_eq!(web.prefs_get().http_proxy, None);
    assert!(
        !web.prefs_get().update_check,
        "a harmless preference is kept"
    );
    assert_eq!(loaded.display_name.as_deref(), Some("Production"));
    assert_eq!(loaded.terminal_cwd, None);
    assert_eq!(loaded.metrics_provider, MetricsProviderSetting::Auto);

    web.prefs_set(proxied.clone()).unwrap();
    web.cluster_settings_set(&id, chosen.clone()).unwrap();
    assert_eq!(web.prefs_get().http_proxy, None);
    let saved = web.cluster_settings_get(&id);
    assert_eq!(saved.display_name.as_deref(), Some("Production"));
    assert_eq!(saved.terminal_cwd, None);
    assert_eq!(saved.metrics_provider, MetricsProviderSetting::Auto);
    web.shutdown().await;
}

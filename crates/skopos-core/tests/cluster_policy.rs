//! A cluster's policy, enforced inside core (web spec §5.2 item 4, §5.14): the node shell,
//! Secret values and ServiceAccount kubeconfigs.

mod support;

use serde_json::{json, Value};
use skopos_core::app_core::AppCore;
use skopos_core::catalog::source::SourceList;
use skopos_core::cluster::ConnectionState;
use skopos_core::error::{CoreResult, ErrorCode};
use skopos_core::policy::{ClusterPolicy, SettingsPolicy};
use skopos_core::resources::{PatchKind, ResourceRef, SecretChange, SecretData};
use skopos_core::sessions::{SessionOutput, TerminalSize};
use skopos_fakekube::{FakeKube, FakeKubeConfig};
use support::source::{fake_cluster, list_core};
use tempfile::TempDir;

const HIDDEN: &str = "Secret values are hidden for this cluster.";
const NO_SECRET_WRITES: &str =
    "Secrets cannot be changed on this cluster: their values are hidden.";
const SECRET_YAML: &str = "apiVersion: v1\nkind: Secret\nmetadata:\n  name: creds\n  \
                           namespace: default\nstringData:\n  password: other\n";
const CONFIGMAP_YAML: &str = "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: app\n  \
                              namespace: default\ndata:\n  mode: fast\n";

fn secrets() -> ResourceRef {
    ResourceRef {
        group: String::new(),
        version: "v1".into(),
        plural: "secrets".into(),
        kind: "Secret".into(),
        namespaced: true,
    }
}

/// The message of a refusal, which must be `Forbidden`.
fn refusal<T>(result: CoreResult<T>) -> String {
    match result {
        Ok(_) => panic!("not refused"),
        Err(e) => {
            assert_eq!(e.code, ErrorCode::Forbidden, "{}", e.message);
            e.message
        }
    }
}

/// A list core connected to a fake cluster that holds the Secret `default/creds`
/// (`password: s3cr3t`).
async fn connected_core(policy: ClusterPolicy) -> (AppCore, FakeKube, TempDir) {
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.upsert(
        "secrets",
        json!({
            "metadata": { "name": "creds", "namespace": "default" },
            "type": "Opaque",
            "data": { "password": "czNjcjN0" },
        }),
    );
    let root = tempfile::tempdir().unwrap();
    let list = SourceList::new(vec![fake_cluster("prod", &fake.url(), policy)]).unwrap();
    let core = list_core(root.path(), &list, SettingsPolicy::Web).await;
    let state = core.cluster_connect(&"prod".to_owned()).await.unwrap();
    assert!(
        matches!(state, ConnectionState::Connected { .. }),
        "{state:?}"
    );
    (core, fake, root)
}

#[tokio::test]
async fn a_strict_cluster_hides_secret_values_and_refuses_secret_writes() {
    let (core, fake, _root) = connected_core(ClusterPolicy::STRICT).await;
    let id = "prod".to_owned();

    let yaml = core
        .resource_get_yaml(&id, &secrets(), Some("default"), "creds")
        .await
        .unwrap();
    assert!(!yaml.contains("czNjcjN0"), "{yaml}");
    let parsed: Value = serde_yaml_ng::from_str(&yaml).unwrap();
    assert_eq!(parsed["kind"], "Secret");
    assert_eq!(parsed["data"]["password"], "");

    assert_eq!(
        refusal(
            core.secret_reveal(&id, "default", "creds", "password")
                .await
        ),
        HIDDEN
    );
    let change = vec![SecretChange {
        key: "password".to_owned(),
        value: Some(SecretData::Text("other".to_owned())),
    }];
    assert_eq!(
        refusal(
            core.secret_update(&id, "default", "creds", "1", change)
                .await
        ),
        NO_SECRET_WRITES
    );
    assert_eq!(
        refusal(core.resource_apply(&id, SECRET_YAML, "default").await),
        NO_SECRET_WRITES
    );
    assert_eq!(
        refusal(
            core.resource_apply_dry_run(&id, SECRET_YAML, "default")
                .await
        ),
        NO_SECRET_WRITES
    );
    assert_eq!(
        refusal(
            core.resource_replace(
                &id,
                &secrets(),
                Some("default"),
                "creds",
                SECRET_YAML,
                false
            )
            .await
        ),
        NO_SECRET_WRITES
    );
    assert_eq!(
        refusal(
            core.resource_replace_dry_run(&id, &secrets(), Some("default"), "creds", SECRET_YAML)
                .await
        ),
        NO_SECRET_WRITES
    );
    assert_eq!(
        refusal(
            core.resource_patch(
                &id,
                &secrets(),
                Some("default"),
                "creds",
                &json!({ "data": {} }),
                PatchKind::Merge,
                false,
            )
            .await
        ),
        NO_SECRET_WRITES
    );
    assert_eq!(
        refusal(core.resource_apply_one(&id, SECRET_YAML, true).await),
        NO_SECRET_WRITES
    );
    let path = "/api/v1/namespaces/default/secrets/creds";
    assert!(fake.writes("PATCH", path).is_empty());
    assert!(fake.writes("PUT", path).is_empty());

    // Other kinds still apply.
    let results = core
        .resource_apply(&id, CONFIGMAP_YAML, "default")
        .await
        .unwrap();
    assert!(results[0].ok, "{}", results[0].message);
    core.shutdown().await;
}

#[tokio::test]
async fn a_strict_cluster_refuses_the_node_shell_and_service_account_kubeconfigs() {
    let (core, _fake, root) = connected_core(ClusterPolicy::STRICT).await;
    let id = "prod".to_owned();
    let (output, _received) = tokio::sync::mpsc::channel::<SessionOutput>(16);

    let shell = core
        .node_shell_start(
            &id,
            "node-1",
            TerminalSize { cols: 80, rows: 24 },
            output,
            "test",
        )
        .await;
    assert_eq!(
        refusal(shell),
        "Node shells are turned off for this cluster."
    );

    let dest = root.path().join("sa.kubeconfig");
    let saved = core
        .service_account_kubeconfig_save(&id, "default", "sa", &dest, None)
        .await;
    assert_eq!(
        refusal(saved),
        "ServiceAccount kubeconfigs are turned off for this cluster."
    );
    assert!(!dest.exists());
    core.shutdown().await;
}

#[tokio::test]
async fn a_permissive_cluster_shows_secret_values() {
    let (core, _fake, _root) = connected_core(ClusterPolicy::PERMISSIVE).await;
    let id = "prod".to_owned();

    let yaml = core
        .resource_get_yaml(&id, &secrets(), Some("default"), "creds")
        .await
        .unwrap();
    assert!(yaml.contains("czNjcjN0"), "{yaml}");
    let value = core
        .secret_reveal(&id, "default", "creds", "password")
        .await
        .unwrap();
    assert_eq!(value.value, "s3cr3t");
    core.shutdown().await;
}

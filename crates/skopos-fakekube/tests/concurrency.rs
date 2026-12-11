//! Compare-and-swap on `metadata.resourceVersion` and label watches for the kinds the web
//! server stores state in: Secrets, ConfigMaps, RoleBindings and ClusterRoles.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use futures::stream::BoxStream;
use futures::StreamExt;
use k8s_openapi::api::core::v1::{ConfigMap, Secret};
use k8s_openapi::api::rbac::v1::{ClusterRole, RoleBinding};
use kube::api::{
    DeleteParams, ListParams, Patch, PatchParams, PostParams, Preconditions, WatchEvent,
    WatchParams,
};
use kube::config::{KubeConfigOptions, Kubeconfig};
use kube::core::{ApiResource, DynamicObject};
use kube::{Api, Client, Config};
use serde_json::json;
use skopos_fakekube::{rbac_resources, ClientIdentity, FakeKube, FakeKubeConfig};

const KIND_LABEL: &str = "skopos-ide.app/kind";
const OWNER: &str = "skopos-ide.app/owner";
const SESSIONS: &str = "skopos-ide.app/kind=session";

type Events = BoxStream<'static, Result<WatchEvent<DynamicObject>, kube::Error>>;

async fn client_as(fake: &FakeKube, dir: &Path, identity: &ClientIdentity) -> Client {
    let path = dir.join("config");
    fake.write_kubeconfig_for(&path, "fake", identity).unwrap();
    let kubeconfig = Kubeconfig::read_from(&path).unwrap();
    let options = KubeConfigOptions {
        context: Some("fake".into()),
        ..Default::default()
    };
    let mut config = Config::from_custom_kubeconfig(kubeconfig, &options)
        .await
        .unwrap();
    config.default_retry = false;
    Client::try_from(config).unwrap()
}

fn code_and_reason(err: kube::Error) -> (u16, String) {
    match err {
        kube::Error::Api(status) => {
            let status = *status;
            (status.code, status.reason)
        }
        other => panic!("expected an API error, got {other:?}"),
    }
}

fn secret(name: &str, kind: &str) -> DynamicObject {
    let resource = ApiResource::erase::<Secret>(&());
    let mut object = DynamicObject::new(name, &resource)
        .within("default")
        .data(json!({ "type": "Opaque", "data": { "value": "c2Vzc2lvbg==" } }));
    object.metadata.labels = Some(BTreeMap::from([(KIND_LABEL.to_owned(), kind.to_owned())]));
    object
}

async fn next_event(events: &mut Events) -> WatchEvent<DynamicObject> {
    tokio::time::timeout(Duration::from_secs(10), events.next())
        .await
        .expect("an event within 10 seconds")
        .expect("the watch is still open")
        .expect("the event is not an error")
}

fn kind_and_name(event: WatchEvent<DynamicObject>) -> (&'static str, String) {
    match event {
        WatchEvent::Added(object) => ("ADDED", object.metadata.name.unwrap_or_default()),
        WatchEvent::Modified(object) => ("MODIFIED", object.metadata.name.unwrap_or_default()),
        WatchEvent::Deleted(object) => ("DELETED", object.metadata.name.unwrap_or_default()),
        other => panic!("unexpected event {other:?}"),
    }
}

/// Create, a second create, replace, a stale replace, a stale and a current merge patch, a
/// stale and a current delete, each checked on `metadata.resourceVersion`.
async fn swaps_on_resource_version(api: &Api<DynamicObject>, object: DynamicObject) {
    let name = object.metadata.name.clone().unwrap();
    let post = PostParams::default();

    let created = api.create(&post, &object).await.unwrap();
    let first = created.metadata.resource_version.clone().unwrap();

    let again = api.create(&post, &object).await.unwrap_err();
    assert_eq!(
        code_and_reason(again),
        (409, "AlreadyExists".to_owned()),
        "{name}: a second create"
    );

    let mut changed = created.clone();
    changed.metadata.annotations = Some(BTreeMap::from([(OWNER.to_owned(), "pod-a".to_owned())]));
    let replaced = api.replace(&name, &post, &changed).await.unwrap();
    let second = replaced.metadata.resource_version.clone().unwrap();
    assert_ne!(
        second, first,
        "{name}: a replace sets a new resourceVersion"
    );

    // `changed` still carries the first resourceVersion: it lost the race.
    let stale = api.replace(&name, &post, &changed).await.unwrap_err();
    assert_eq!(
        code_and_reason(stale),
        (409, "Conflict".to_owned()),
        "{name}: a stale replace"
    );

    let stale_claim = Patch::Merge(json!({
        "metadata": { "resourceVersion": first, "annotations": { "skopos-ide.app/owner": "pod-b" } }
    }));
    let refused = api
        .patch(&name, &PatchParams::default(), &stale_claim)
        .await
        .unwrap_err();
    assert_eq!(
        code_and_reason(refused),
        (409, "Conflict".to_owned()),
        "{name}: a merge patch with a stale resourceVersion"
    );

    let claim = Patch::Merge(json!({
        "metadata": { "resourceVersion": second, "annotations": { "skopos-ide.app/owner": "pod-b" } }
    }));
    let claimed = api
        .patch(&name, &PatchParams::default(), &claim)
        .await
        .unwrap();
    let third = claimed.metadata.resource_version.clone().unwrap();
    assert_ne!(third, second, "{name}: a patch sets a new resourceVersion");
    assert_eq!(
        claimed
            .metadata
            .annotations
            .as_ref()
            .and_then(|annotations| annotations.get(OWNER))
            .map(String::as_str),
        Some("pod-b"),
        "{name}: the claim is stored"
    );

    let stale_delete = DeleteParams::default().preconditions(Preconditions {
        resource_version: Some(first),
        uid: None,
    });
    let refused = api.delete(&name, &stale_delete).await.unwrap_err();
    assert_eq!(
        code_and_reason(refused),
        (409, "Conflict".to_owned()),
        "{name}: a delete with a stale precondition"
    );

    let delete = DeleteParams::default().preconditions(Preconditions {
        resource_version: Some(third),
        uid: None,
    });
    api.delete(&name, &delete).await.unwrap();
    assert!(
        api.get_opt(&name).await.unwrap().is_none(),
        "{name}: deleted"
    );
}

#[tokio::test]
async fn secrets_config_maps_role_bindings_and_cluster_roles_swap_on_resource_version() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    assert_eq!(rbac_resources().len(), 4);
    fake.serve_rbac();
    let client = client_as(&fake, dir.path(), &ClientIdentity::with_token("fake-token")).await;

    let secrets: Api<DynamicObject> = Api::namespaced_with(
        client.clone(),
        "default",
        &ApiResource::erase::<Secret>(&()),
    );
    swaps_on_resource_version(&secrets, secret("session-a", "session")).await;

    let config_map = ApiResource::erase::<ConfigMap>(&());
    let config_maps: Api<DynamicObject> =
        Api::namespaced_with(client.clone(), "default", &config_map);
    let settings = DynamicObject::new("settings", &config_map)
        .within("default")
        .data(json!({ "data": { "owner": "" } }));
    swaps_on_resource_version(&config_maps, settings).await;

    let role_binding = ApiResource::erase::<RoleBinding>(&());
    let role_bindings: Api<DynamicObject> =
        Api::namespaced_with(client.clone(), "default", &role_binding);
    let binding = DynamicObject::new("skopos-web-viewers", &role_binding)
        .within("default")
        .data(json!({
            "roleRef": { "apiGroup": "rbac.authorization.k8s.io", "kind": "ClusterRole", "name": "view" },
            "subjects": [{ "kind": "Group", "apiGroup": "rbac.authorization.k8s.io", "name": "team-a" }],
        }));
    swaps_on_resource_version(&role_bindings, binding).await;

    let cluster_role = ApiResource::erase::<ClusterRole>(&());
    let cluster_roles: Api<DynamicObject> = Api::all_with(client, &cluster_role);
    let role = DynamicObject::new("skopos-web-test", &cluster_role).data(json!({ "rules": [] }));
    swaps_on_resource_version(&cluster_roles, role).await;
}

#[tokio::test]
async fn a_label_watch_sees_sessions_added_modified_and_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let client = client_as(&fake, dir.path(), &ClientIdentity::with_token("fake-token")).await;
    let api: Api<DynamicObject> =
        Api::namespaced_with(client, "default", &ApiResource::erase::<Secret>(&()));
    let list = api
        .list(&ListParams::default().labels(SESSIONS))
        .await
        .unwrap();
    let version = list.metadata.resource_version.unwrap();
    let mut events: Events = api
        .watch(
            &WatchParams::default().labels(SESSIONS).timeout(60),
            &version,
        )
        .await
        .unwrap()
        .boxed();

    let created = api
        .create(&PostParams::default(), &secret("session-a", "session"))
        .await
        .unwrap();
    assert_eq!(
        kind_and_name(next_event(&mut events).await),
        ("ADDED", "session-a".to_owned())
    );

    let mut touched = created;
    touched.metadata.annotations = Some(BTreeMap::from([(OWNER.to_owned(), "pod-a".to_owned())]));
    api.replace("session-a", &PostParams::default(), &touched)
        .await
        .unwrap();
    assert_eq!(
        kind_and_name(next_event(&mut events).await),
        ("MODIFIED", "session-a".to_owned())
    );

    // A Secret with another kind label does not reach this watch: the next event is the delete.
    api.create(&PostParams::default(), &secret("cluster-x", "cluster"))
        .await
        .unwrap();
    api.delete("session-a", &DeleteParams::default())
        .await
        .unwrap();
    assert_eq!(
        kind_and_name(next_event(&mut events).await),
        ("DELETED", "session-a".to_owned())
    );
}

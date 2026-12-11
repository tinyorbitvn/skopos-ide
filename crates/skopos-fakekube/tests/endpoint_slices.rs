//! EndpointSlices for the server's peer Service: list, label watch and readiness.

use std::path::Path;
use std::time::Duration;

use futures::stream::BoxStream;
use futures::StreamExt;
use k8s_openapi::api::discovery::v1::EndpointSlice;
use kube::api::{ListParams, WatchEvent, WatchParams};
use kube::config::{KubeConfigOptions, Kubeconfig};
use kube::core::{ApiResource, DynamicObject};
use kube::{Api, Client, Config};
use serde_json::json;
use skopos_fakekube::{
    endpoint_slice_resource, ClientIdentity, FakeEndpoint, FakeKube, FakeKubeConfig,
};

const NAMESPACE: &str = "skopos-web";
const PEERS: &str = "skopos-web-peers";
const PEERS_LABEL: &str = "kubernetes.io/service-name=skopos-web-peers";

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

fn slices(client: &Client) -> Api<DynamicObject> {
    let resource = ApiResource::erase::<EndpointSlice>(&());
    Api::namespaced_with(client.clone(), NAMESPACE, &resource)
}

async fn next_event(events: &mut Events) -> WatchEvent<DynamicObject> {
    tokio::time::timeout(Duration::from_secs(10), events.next())
        .await
        .expect("an event within 10 seconds")
        .expect("the watch is still open")
        .expect("the event is not an error")
}

#[tokio::test]
async fn endpoint_slices_list_the_peers_and_their_readiness() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let client = client_as(&fake, dir.path(), &ClientIdentity::with_token("fake-token")).await;
    let api = slices(&client);
    assert_eq!(endpoint_slice_resource().group, "discovery.k8s.io");

    // Not served until a test sets endpoints, so older tests see no new kind.
    match api.list(&ListParams::default()).await {
        Err(kube::Error::Api(status)) => assert_eq!(status.code, 404),
        other => panic!("expected 404, got {other:?}"),
    }

    fake.set_endpoints(
        NAMESPACE,
        PEERS,
        8080,
        &[
            FakeEndpoint::new("10.0.0.1", "skopos-web-0", true),
            FakeEndpoint::new("10.0.0.2", "skopos-web-1", false),
        ],
    );
    let list = api
        .list(&ListParams::default().labels(PEERS_LABEL))
        .await
        .unwrap();
    assert_eq!(list.items.len(), 1);
    let slice = &list.items[0];
    assert_eq!(
        slice.metadata.name.as_deref(),
        Some("skopos-web-peers-fake")
    );
    assert_eq!(slice.data["addressType"], "IPv4");
    assert_eq!(
        slice.data["ports"],
        json!([{ "name": "http", "port": 8080, "protocol": "TCP" }])
    );
    let endpoints = slice.data["endpoints"].as_array().unwrap();
    assert_eq!(endpoints.len(), 2);
    assert_eq!(endpoints[0]["addresses"], json!(["10.0.0.1"]));
    assert_eq!(endpoints[0]["conditions"]["ready"], true);
    assert_eq!(endpoints[0]["targetRef"]["name"], "skopos-web-0");
    assert_eq!(endpoints[1]["conditions"]["ready"], false);

    // The typed client reads the same slice.
    let typed: Api<EndpointSlice> = Api::namespaced(client, NAMESPACE);
    let typed_list = typed
        .list(&ListParams::default().labels(PEERS_LABEL))
        .await
        .unwrap();
    assert_eq!(typed_list.items.len(), 1);
}

#[tokio::test]
async fn a_watch_on_the_peers_label_sees_readiness_change() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    fake.set_endpoints(
        NAMESPACE,
        PEERS,
        8080,
        &[FakeEndpoint::new("10.0.0.1", "skopos-web-0", true)],
    );
    let client = client_as(&fake, dir.path(), &ClientIdentity::with_token("fake-token")).await;
    let api = slices(&client);
    let list = api
        .list(&ListParams::default().labels(PEERS_LABEL))
        .await
        .unwrap();
    let version = list.metadata.resource_version.unwrap();
    let mut events: Events = api
        .watch(
            &WatchParams::default().labels(PEERS_LABEL).timeout(60),
            &version,
        )
        .await
        .unwrap()
        .boxed();

    // Another Service's slice does not reach this watch.
    fake.set_endpoints(
        NAMESPACE,
        "other",
        8080,
        &[FakeEndpoint::new("10.0.0.9", "other-0", true)],
    );
    fake.set_endpoints(
        NAMESPACE,
        PEERS,
        8080,
        &[
            FakeEndpoint::new("10.0.0.1", "skopos-web-0", true),
            FakeEndpoint::new("10.0.0.2", "skopos-web-1", true),
        ],
    );
    match next_event(&mut events).await {
        WatchEvent::Modified(slice) => {
            assert_eq!(
                slice.metadata.name.as_deref(),
                Some("skopos-web-peers-fake")
            );
            assert_eq!(slice.data["endpoints"].as_array().map(Vec::len), Some(2));
            assert_eq!(slice.data["endpoints"][1]["conditions"]["ready"], true);
        }
        other => panic!("expected MODIFIED, got {other:?}"),
    }
}

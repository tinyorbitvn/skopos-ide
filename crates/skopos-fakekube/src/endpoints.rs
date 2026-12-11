//! EndpointSlices (`discovery.k8s.io/v1`) as the EndpointSlice controller writes them for a
//! Service, so a test can say which peers are ready.

use serde_json::{json, Value};

use crate::{FakeKube, FakeResource};

/// One endpoint of a slice: a Pod's address and whether it is ready.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FakeEndpoint {
    /// The Pod's IPv4 address.
    pub address: String,
    /// The Pod's name: `targetRef.name` and `hostname` of the endpoint.
    pub pod: String,
    /// `conditions.ready` and `conditions.serving`.
    pub ready: bool,
}

impl FakeEndpoint {
    pub fn new(address: &str, pod: &str, ready: bool) -> Self {
        FakeEndpoint {
            address: address.to_owned(),
            pod: pod.to_owned(),
            ready,
        }
    }
}

/// The EndpointSlice kind as the fake serves it.
pub fn endpoint_slice_resource() -> FakeResource {
    FakeResource::new(
        "discovery.k8s.io",
        "v1",
        "EndpointSlice",
        "endpointslices",
        true,
    )
}

impl FakeKube {
    /// Serves EndpointSlices from the first call on, and writes the one slice of `service` in
    /// `namespace`. The slice is named `<service>-fake` and labelled
    /// `kubernetes.io/service-name: <service>`, with these endpoints behind one TCP port named
    /// `http`. Each call replaces the slice, so a watch sees ADDED the first time and MODIFIED
    /// after.
    pub fn set_endpoints(
        &self,
        namespace: &str,
        service: &str,
        port: u16,
        endpoints: &[FakeEndpoint],
    ) {
        self.serve_resource(endpoint_slice_resource());
        let endpoints: Vec<Value> = endpoints
            .iter()
            .map(|endpoint| {
                json!({
                    "addresses": [endpoint.address],
                    "conditions": {
                        "ready": endpoint.ready,
                        "serving": endpoint.ready,
                        "terminating": false,
                    },
                    "hostname": endpoint.pod,
                    "targetRef": { "kind": "Pod", "namespace": namespace, "name": endpoint.pod },
                })
            })
            .collect();
        self.upsert(
            "endpointslices",
            json!({
                "metadata": {
                    "name": format!("{service}-fake"),
                    "namespace": namespace,
                    "labels": {
                        "kubernetes.io/service-name": service,
                        "endpointslice.kubernetes.io/managed-by": "endpointslice-controller.k8s.io",
                    },
                },
                "addressType": "IPv4",
                "endpoints": endpoints,
                "ports": [{ "name": "http", "port": port, "protocol": "TCP" }],
            }),
        );
    }
}

//! Tests of the `access` commands (see `src/commands/access.rs`).

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};
use skopos_fakekube::FakeResource;

use super::resources::assert_complete;
use super::resources::{error_of, Fixture};
use skopos_server::commands::access;

const RBAC: &str = "rbac.authorization.k8s.io";
const SIGNER: &str = "kubernetes.io/kube-apiserver-client";
const APPROVAL: &str = "/apis/certificates.k8s.io/v1/certificatesigningrequests/carol-1/approval";

fn access_kinds() -> Vec<FakeResource> {
    vec![
        FakeResource::new(
            "certificates.k8s.io",
            "v1",
            "CertificateSigningRequest",
            "certificatesigningrequests",
            false,
        ),
        FakeResource::new(RBAC, "v1", "RoleBinding", "rolebindings", true),
        FakeResource::new(
            RBAC,
            "v1",
            "ClusterRoleBinding",
            "clusterrolebindings",
            false,
        ),
    ]
}

/// A PEM certificate request for `CN=<user>, O=<group>`.
fn request_pem(user: &str, group: &str) -> String {
    let key = rcgen::KeyPair::generate().expect("a key");
    let mut params = rcgen::CertificateParams::default();
    let mut subject = rcgen::DistinguishedName::new();
    subject.push(rcgen::DnType::CommonName, user);
    subject.push(rcgen::DnType::OrganizationName, group);
    params.distinguished_name = subject;
    params
        .serialize_request(&key)
        .expect("a request")
        .pem()
        .expect("its PEM")
}

/// A pending request from kubernetes-admin for `CN=carol, O=admins`, for a day.
fn carol_request() -> Value {
    json!({
        "metadata": { "name": "carol-1" },
        "spec": {
            "request": STANDARD.encode(request_pem("carol", "admins")),
            "signerName": SIGNER,
            "usages": ["client auth"],
            "username": "kubernetes-admin",
            "expirationSeconds": 86400,
        },
    })
}

fn binding(namespace: Option<&str>, name: &str, subjects: Value) -> Value {
    let mut metadata = json!({ "name": name });
    if let Some(namespace) = namespace {
        metadata["namespace"] = json!(namespace);
    }
    json!({
        "metadata": metadata,
        "roleRef": { "apiGroup": RBAC, "kind": "ClusterRole", "name": "view" },
        "subjects": subjects,
    })
}

fn subject(kind: &str, name: &str) -> Value {
    json!({ "kind": kind, "apiGroup": RBAC, "name": name })
}

/// The `resourceVersion` the person saw, read with `resource_get`.
async fn version_of(
    fixture: &Fixture,
    resource: Value,
    namespace: Option<&str>,
    name: &str,
) -> Value {
    let object = fixture
        .call(
            "resource_get",
            json!({ "clusterId": "alpha", "resource": resource, "namespace": namespace, "name": name }),
        )
        .await;
    object["ok"]["metadata"]["resourceVersion"].clone()
}

fn binding_ref(kind: &str, namespace: Option<&str>, name: &str, version: &Value) -> Value {
    json!({ "kind": kind, "namespace": namespace, "name": name, "resourceVersion": version })
}

#[tokio::test]
async fn a_request_is_described_reviewed_and_approved_with_one_line() {
    let fixture = Fixture::start("", access_kinds()).await;
    fixture
        .kube
        .upsert("certificatesigningrequests", carol_request());

    let described = fixture
        .call(
            "certificate_request_describe",
            json!({ "request": STANDARD.encode(request_pem("dave", "ops")), "certificate": null }),
        )
        .await;
    assert_eq!(
        (
            described["ok"]["commonName"].clone(),
            described["ok"]["organizations"].clone()
        ),
        (json!("dave"), json!(["ops"])),
        "certificate_request_describe: {described}"
    );

    let review = fixture
        .call(
            "csr_review",
            json!({ "clusterId": "alpha", "name": "carol-1" }),
        )
        .await;
    assert_eq!(
        (
            review["ok"]["signer"].clone(),
            review["ok"]["requestor"].clone(),
            review["ok"]["info"]["commonName"].clone()
        ),
        (json!(SIGNER), json!("kubernetes-admin"), json!("carol")),
        "csr_review: {review}"
    );
    let uid = review["ok"]["uid"].clone();
    assert!(
        uid.as_str().is_some_and(|uid| !uid.is_empty()),
        "csr_review: {review}"
    );

    let approved = fixture
        .call(
            "csr_set_approval",
            json!({ "clusterId": "alpha", "name": "carol-1", "uid": uid, "decision": "Approve" }),
        )
        .await;
    assert_eq!(approved, json!({ "ok": null }), "csr_set_approval");
    assert_eq!(
        fixture.kube.writes("PUT", APPROVAL).len(),
        1,
        "csr_set_approval puts the approval once"
    );
    assert_eq!(
        fixture.lines_of("csr_set_approval"),
        vec![fixture.line(
            "csr_set_approval",
            json!({
                "cluster": "alpha",
                "verb": "approve",
                "kind": "CertificateSigningRequest",
                "name": "carol-1",
            }),
        )]
    );
    for command in ["certificate_request_describe", "csr_review"] {
        assert!(
            fixture.lines_of(command).is_empty(),
            "{command} changes nothing and writes no line"
        );
    }
}

#[tokio::test]
async fn removing_a_subject_writes_one_line_that_says_failed_when_a_binding_was_left() {
    let fixture = Fixture::start("", access_kinds()).await;
    fixture.kube.upsert(
        "rolebindings",
        binding(
            Some("default"),
            "shared",
            json!([subject("User", "alice"), subject("Group", "devs")]),
        ),
    );
    fixture.kube.upsert(
        "clusterrolebindings",
        binding(None, "alice-view", json!([subject("User", "alice")])),
    );
    let role_bindings = json!({
        "group": RBAC, "version": "v1", "plural": "rolebindings", "kind": "RoleBinding", "namespaced": true,
    });
    let cluster_role_bindings = json!({
        "group": RBAC, "version": "v1", "plural": "clusterrolebindings", "kind": "ClusterRoleBinding", "namespaced": false,
    });
    let shared = version_of(&fixture, role_bindings, Some("default"), "shared").await;
    let alice_view = version_of(&fixture, cluster_role_bindings, None, "alice-view").await;
    let body = json!({
        "clusterId": "alpha",
        "subject": { "kind": "User", "name": "alice" },
        "bindings": [
            binding_ref("RoleBinding", Some("default"), "shared", &shared),
            binding_ref("ClusterRoleBinding", None, "alice-view", &alice_view),
            binding_ref("RoleBinding", Some("default"), "gone", &json!("1")),
        ],
    });
    let removed = fixture.call("access_subject_remove", body).await;
    let outcomes: Vec<Value> = removed["ok"]
        .as_array()
        .map(|all| {
            all.iter()
                .map(|removal| removal["outcome"]["type"].clone())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(
        outcomes,
        vec![json!("updated"), json!("deleted"), json!("failed")],
        "access_subject_remove: {removed}"
    );
    assert_eq!(
        fixture
            .kube
            .writes(
                "DELETE",
                "/apis/rbac.authorization.k8s.io/v1/clusterrolebindings/alice-view"
            )
            .len(),
        1
    );
    assert_eq!(
        fixture.lines_of("access_subject_remove"),
        vec![fixture.line(
            "access_subject_remove",
            json!({
                "cluster": "alpha",
                "verb": "remove-subject",
                "kind": "User",
                "name": "alice",
                "result": "Failed",
            }),
        )]
    );
}

#[tokio::test]
async fn a_cluster_outside_the_list_is_never_reached() {
    let fixture = Fixture::start("", access_kinds()).await;
    let review = fixture
        .call(
            "csr_review",
            json!({ "clusterId": "beta", "name": "carol-1" }),
        )
        .await;
    assert_eq!(
        error_of(&review),
        ("Unreachable", "cluster beta is not connected"),
        "csr_review: {review}"
    );
    fixture.assert_beta_never_reached();
}

#[test]
fn every_desktop_command_of_access_is_registered_or_left_out() {
    assert_complete(
        "access",
        include_str!("../../../../skopos-app/src/commands/access.rs"),
        access::register,
        access::LEFT_OUT,
        access::WEB_ONLY,
    );
}

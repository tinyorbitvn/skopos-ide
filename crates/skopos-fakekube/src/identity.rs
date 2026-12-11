//! Who a request says it is: the impersonation headers, a kubeconfig that makes a `kube`
//! client send a chosen identity, and SelfSubjectReview.

use std::path::Path;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::Json;
use serde_json::{json, Value};

use crate::{json_code, status, FakeKube, Shared};

/// The group the API server adds to every authenticated user.
const AUTHENTICATED_GROUP: &str = "system:authenticated";

/// The user the request impersonates (`Impersonate-User`), if any.
pub(crate) fn impersonated_user(headers: &HeaderMap) -> Option<String> {
    headers
        .get("impersonate-user")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// Every `Impersonate-Group` header of the request, in order.
pub(crate) fn impersonated_groups(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all("impersonate-group")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_owned)
        .collect()
}

/// What a `kube` client built from `FakeKube::write_kubeconfig_for` sends. No `Debug`, so a
/// token never reaches a test's output.
#[derive(Clone, Default)]
pub struct ClientIdentity {
    /// The bearer token; `None` sends no `Authorization` header.
    pub token: Option<String>,
    /// Sent as `Impersonate-User` (kubeconfig `as`).
    pub impersonate_user: Option<String>,
    /// Each sent as one `Impersonate-Group` header (kubeconfig `as-groups`).
    pub impersonate_groups: Vec<String>,
}

impl ClientIdentity {
    /// A client that sends `token` as its bearer token and impersonates no one.
    pub fn with_token(token: &str) -> Self {
        ClientIdentity {
            token: Some(token.to_owned()),
            ..ClientIdentity::default()
        }
    }

    /// The same client, also impersonating `user` with `groups`.
    pub fn impersonating(mut self, user: &str, groups: &[&str]) -> Self {
        self.impersonate_user = Some(user.to_owned());
        self.impersonate_groups = groups.iter().map(|group| String::from(*group)).collect();
        self
    }
}

impl FakeKube {
    /// Writes a kubeconfig like `write_kubeconfig` whose user sends `identity`. A `kube` client
    /// turns `token` into `Authorization: Bearer`, `as` into `Impersonate-User` and each entry
    /// of `as-groups` into one `Impersonate-Group` header, on every request including WebSocket
    /// upgrades.
    pub fn write_kubeconfig_for(
        &self,
        path: &Path,
        context: &str,
        identity: &ClientIdentity,
    ) -> anyhow::Result<()> {
        let mut user = json!({});
        if let Some(token) = &identity.token {
            user["token"] = json!(token);
        }
        if let Some(name) = &identity.impersonate_user {
            user["as"] = json!(name);
        }
        if !identity.impersonate_groups.is_empty() {
            user["as-groups"] = json!(identity.impersonate_groups);
        }
        let doc = json!({
            "apiVersion": "v1",
            "kind": "Config",
            "current-context": context,
            "clusters": [{ "name": context, "cluster": { "server": self.url() } }],
            "users": [{ "name": context, "user": user }],
            "contexts": [{ "name": context, "context": { "cluster": context, "user": context } }],
        });
        // JSON is valid YAML, so the kubeconfig parser accepts it.
        std::fs::write(path, serde_json::to_vec_pretty(&doc)?)?;
        Ok(())
    }
}

/// `POST /apis/authentication.k8s.io/v1/selfsubjectreviews`: the impersonated user and groups
/// when the request impersonates, otherwise the user its token stands for (`fake` without a
/// known token), each with `system:authenticated` as the last group.
pub(crate) async fn self_subject_review(
    State(s): State<Shared>,
    headers: HeaderMap,
    Json(mut review): Json<Value>,
) -> Response {
    if !review.is_object() {
        return status(400, "BadRequest", "the request body is not an object");
    }
    let (username, mut groups) = match impersonated_user(&headers) {
        Some(user) => (user, impersonated_groups(&headers)),
        None => (s.lock().tokens.user_of(&headers), Vec::new()),
    };
    if !groups.iter().any(|group| group == AUTHENTICATED_GROUP) {
        groups.push(AUTHENTICATED_GROUP.to_owned());
    }
    review["status"] = json!({ "userInfo": { "username": username, "groups": groups } });
    if review.get("apiVersion").is_none() {
        review["apiVersion"] = json!("authentication.k8s.io/v1");
    }
    if review.get("kind").is_none() {
        review["kind"] = json!("SelfSubjectReview");
    }
    json_code(StatusCode::CREATED, review)
}

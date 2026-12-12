//! Every request the fake receives, with the identity it claims, for tests that check whom a
//! server acted as. A token appears only as its label.

use axum::extract::Request;
use axum::http::header;

use crate::identity::{impersonated_groups, impersonated_user};
use crate::tokens::bearer;
use crate::{FakeKube, Shared};

/// The label a logged request gets for a bearer token the fake does not know.
pub const UNKNOWN_TOKEN: &str = "<unknown>";

/// One request the fake received, refused ones included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedRequest {
    /// `GET`, `POST`, `PUT`, `PATCH` or `DELETE`.
    pub method: String,
    /// The path without the query.
    pub path: String,
    /// The query asked for a watch (`watch=true` or `watch=1`).
    pub watch: bool,
    /// The request asked to switch to WebSocket (`Upgrade: websocket`), as exec and attach do.
    pub upgrade: bool,
    /// `Impersonate-User`.
    pub impersonate_user: Option<String>,
    /// Every `Impersonate-Group`, in order.
    pub impersonate_groups: Vec<String>,
    /// The label of the bearer token (`FakeKube::accept_token`), `UNKNOWN_TOKEN` for a token
    /// the fake does not know, `None` without one. Never the token itself.
    pub token_label: Option<String>,
}

/// Logs `req`. The middleware calls this before any check, so refused requests are logged too.
pub(crate) fn record(s: &Shared, req: &Request) {
    let headers = req.headers();
    let watch = req.uri().query().is_some_and(|query| {
        query
            .split('&')
            .any(|pair| pair == "watch=true" || pair == "watch=1")
    });
    let upgrade = headers
        .get(header::UPGRADE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"));
    let impersonate_user = impersonated_user(headers);
    let impersonate_groups = impersonated_groups(headers);
    let mut st = s.lock();
    let token_label = bearer(headers).map(|token| {
        st.tokens
            .label_of(token)
            .unwrap_or(UNKNOWN_TOKEN)
            .to_owned()
    });
    st.request_log.push(RecordedRequest {
        method: req.method().to_string(),
        path: req.uri().path().to_owned(),
        watch,
        upgrade,
        impersonate_user,
        impersonate_groups,
        token_label,
    });
}

impl FakeKube {
    /// Every request the fake received, oldest first, refused ones included.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.inner.lock().request_log.clone()
    }

    /// The requests to exactly this path (without a query), oldest first.
    pub fn requests_to(&self, path: &str) -> Vec<RecordedRequest> {
        self.inner
            .lock()
            .request_log
            .iter()
            .filter(|request| request.path == path)
            .cloned()
            .collect()
    }
}

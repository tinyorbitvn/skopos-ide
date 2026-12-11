//! The bearer tokens the fake accepts. Token checks are off until a test accepts a token, so a
//! test that never calls `FakeKube::accept_token` sees no change.

use std::collections::BTreeMap;

use axum::http::{header, HeaderMap};
use axum::response::Response;

use crate::{status, FakeKube, Shared};

/// The user a request is reported as when its token is unknown or it sends none.
const DEFAULT_USER: &str = "fake";

/// What one known token stands for.
struct KnownToken {
    label: String,
    user: String,
    revoked: bool,
}

/// The tokens the fake knows. While `required` is false every request passes, as before.
#[derive(Default)]
pub(crate) struct TokenState {
    required: bool,
    /// Token text -> what it stands for. The text never leaves this map.
    known: BTreeMap<String, KnownToken>,
}

impl TokenState {
    /// Knows `token` as `user` under `label` from now on, replacing what it stood for before.
    pub(crate) fn insert(&mut self, token: &str, label: &str, user: &str) {
        self.known.insert(
            token.to_owned(),
            KnownToken {
                label: label.to_owned(),
                user: user.to_owned(),
                revoked: false,
            },
        );
    }

    fn accepts(&self, headers: &HeaderMap) -> bool {
        if !self.required {
            return true;
        }
        bearer(headers)
            .and_then(|token| self.known.get(token))
            .is_some_and(|known| !known.revoked)
    }

    /// The user the request's token stands for, or `fake` without a known token.
    pub(crate) fn user_of(&self, headers: &HeaderMap) -> String {
        bearer(headers)
            .and_then(|token| self.known.get(token))
            .map(|known| known.user.clone())
            .unwrap_or_else(|| DEFAULT_USER.to_owned())
    }

    /// The label of `token`, if the fake knows it.
    pub(crate) fn label_of(&self, token: &str) -> Option<&str> {
        self.known.get(token).map(|known| known.label.as_str())
    }
}

/// The bearer token of a request, without the `Bearer ` prefix.
pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
}

/// The API server's 401 when token checks are on and the request's token is missing, unknown
/// or revoked.
pub(crate) fn authenticate(s: &Shared, headers: &HeaderMap) -> Option<Response> {
    if s.lock().tokens.accepts(headers) {
        None
    } else {
        Some(status(401, "Unauthorized", "Unauthorized"))
    }
}

impl FakeKube {
    /// Accepts `token` as `user` from now on and turns token checks on. From the first call, a
    /// request whose bearer token is missing, unknown or revoked gets 401 with the API server's
    /// Status body. `label` names the token in the request log and in `revoke_token`; the token
    /// text itself is never logged. Before the first call every request passes.
    pub fn accept_token(&self, label: &str, user: &str, token: &str) {
        let mut st = self.inner.lock();
        st.tokens.required = true;
        st.tokens.insert(token, label, user);
    }

    /// Revokes every token with this label: a request that starts after this gets 401. A watch
    /// it opened before keeps running, as on the API server, which checks a token only when a
    /// request starts.
    pub fn revoke_token(&self, label: &str) {
        let mut st = self.inner.lock();
        for known in st.tokens.known.values_mut() {
            if known.label == label {
                known.revoked = true;
            }
        }
    }

    /// The label of a token the fake knows, revoked or not; `None` for any other text.
    pub fn token_label(&self, token: &str) -> Option<String> {
        self.inner
            .lock()
            .tokens
            .known
            .get(token)
            .map(|known| known.label.clone())
    }
}

//! Request guards (contracts 2.2): the CSRF header, `Sec-Fetch-Site`, `Origin`, the tab id and
//! the session cookie.

use axum::http::{header, HeaderMap};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::CookieJar;

use crate::sessions::{SessionId, SessionRecord};
use crate::state::AppState;
use crate::wire;

pub const FETCH_SITE_MESSAGE: &str = "Cross-site request refused";
pub const ORIGIN_MESSAGE: &str = "Origin not allowed";
pub const TAB_HEADER_MESSAGE: &str = "Invalid X-Skopos-Tab header";
pub const SESSION_STORE_MESSAGE: &str = "Session store unavailable";

/// A refused request. Small, so `Result<_, Refusal>` stays cheap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    MissingCsrf,
    CrossSite,
    Origin,
    InvalidTab,
    SessionEnded,
    StoreUnavailable,
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        match self {
            Self::MissingCsrf => wire::forbidden(wire::CSRF_MESSAGE),
            Self::CrossSite => wire::forbidden(FETCH_SITE_MESSAGE),
            Self::Origin => wire::forbidden(ORIGIN_MESSAGE),
            Self::InvalidTab => wire::invalid_input(TAB_HEADER_MESSAGE),
            Self::SessionEnded => wire::session_ended(),
            Self::StoreUnavailable => wire::unavailable(SESSION_STORE_MESSAGE),
        }
    }
}

/// The three 403 checks, in the contract's order.
pub fn check_request_guards(headers: &HeaderMap, public_origin: &str) -> Result<(), Refusal> {
    let csrf = headers
        .get(wire::CSRF_HEADER)
        .is_some_and(|value| value.as_bytes() == b"1");
    if !csrf {
        return Err(Refusal::MissingCsrf);
    }
    if headers
        .get("sec-fetch-site")
        .is_some_and(|site| site.as_bytes() != b"same-origin")
    {
        return Err(Refusal::CrossSite);
    }
    if headers
        .get(header::ORIGIN)
        .is_some_and(|origin| origin.as_bytes() != public_origin.as_bytes())
    {
        return Err(Refusal::Origin);
    }
    Ok(())
}

/// `^[A-Za-z0-9-]{8,64}$` (contracts section 1).
pub fn is_valid_tab_id(value: &str) -> bool {
    (8..=64).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// `X-Skopos-Tab`: `None` when absent, refused when malformed.
pub fn tab_header(headers: &HeaderMap) -> Result<Option<String>, Refusal> {
    let Some(value) = headers.get(wire::TAB_HEADER) else {
        return Ok(None);
    };
    match value.to_str() {
        Ok(text) if is_valid_tab_id(text) => Ok(Some(text.to_string())),
        _ => Err(Refusal::InvalidTab),
    }
}

/// The session cookie, when it has the shape of a session id.
pub fn session_cookie(headers: &HeaderMap) -> Option<SessionId> {
    CookieJar::from_headers(headers)
        .get(wire::SESSION_COOKIE)
        .and_then(|cookie| SessionId::parse(cookie.value()))
}

/// The request's session with its limits checked, or 401.
pub async fn require_session(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<SessionRecord, Refusal> {
    let Some(id) = session_cookie(headers) else {
        return Err(Refusal::SessionEnded);
    };
    match state.sessions.current(&id).await {
        Ok(Some(record)) => Ok(record),
        Ok(None) => Err(Refusal::SessionEnded),
        Err(error) => {
            tracing::warn!("reading a session failed: {error}");
            Err(Refusal::StoreUnavailable)
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn tab_ids_follow_the_contract() {
        assert!(is_valid_tab_id("tab-0001"));
        assert!(is_valid_tab_id(&"a".repeat(64)));
        assert!(!is_valid_tab_id("tab-001"));
        assert!(!is_valid_tab_id(&"a".repeat(65)));
        assert!(!is_valid_tab_id("tab_0001"));
        assert!(!is_valid_tab_id("tab 0001"));
    }

    #[test]
    fn guards_pass_a_same_origin_request() {
        let mut headers = HeaderMap::new();
        headers.insert(wire::CSRF_HEADER, HeaderValue::from_static("1"));
        assert_eq!(
            check_request_guards(&headers, "https://skopos.test"),
            Ok(())
        );
        headers.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://skopos.test"),
        );
        assert_eq!(
            check_request_guards(&headers, "https://skopos.test"),
            Ok(())
        );
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://skopos.test:8443"),
        );
        assert_eq!(
            check_request_guards(&headers, "https://skopos.test"),
            Err(Refusal::Origin)
        );
    }
}

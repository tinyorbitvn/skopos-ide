//! The page's files from `uiDir`, `index.html` for page routes, and the headers of spec 5.15.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue};
use axum::response::Response;
use axum::Router;
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::set_header::SetResponseHeaderLayer;

use crate::state::AppState;
use crate::wire;

/// The desktop app's CSP with `connect-src 'self'`, plus `frame-ancestors 'none'`.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; worker-src 'self' blob:; connect-src 'self'; base-uri 'none'; form-action 'none'; object-src 'none'; frame-src 'none'; frame-ancestors 'none'";

/// Paths the server owns; they never fall back to the page.
pub fn is_server_path(path: &str) -> bool {
    ["/api", "/auth", "/ws"].iter().any(|prefix| {
        path == *prefix
            || path
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// Unmatched requests: JSON 404 under `/api`, `/auth` and `/ws`; files from `uiDir`; and
/// `index.html` for a page route (a path whose last segment has no dot).
pub async fn fallback(State(state): State<AppState>, request: Request) -> Response {
    let path = request.uri().path();
    if is_server_path(path) {
        return wire::not_found("Not found");
    }
    let is_file = path
        .rsplit('/')
        .next()
        .is_some_and(|segment| segment.contains('.'));
    let root = state.config.ui_dir.clone();
    if is_file {
        match ServeDir::new(root).oneshot(request).await {
            Ok(response) => response.map(Body::new),
            Err(never) => match never {},
        }
    } else {
        let index = root.join("index.html");
        match ServeDir::new(root)
            .fallback(ServeFile::new(index))
            .oneshot(request)
            .await
        {
            Ok(response) => response.map(Body::new),
            Err(never) => match never {},
        }
    }
}

/// Adds the security headers to every answer of `router`.
pub fn with_security_headers(router: Router<AppState>) -> Router<AppState> {
    router
        .layer(SetResponseHeaderLayer::overriding(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(CONTENT_SECURITY_POLICY),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_paths_are_told_apart_from_pages() {
        for path in ["/api", "/api/session", "/auth/login", "/ws", "/ws/x"] {
            assert!(is_server_path(path), "{path}");
        }
        for path in ["/", "/apis", "/authors/1", "/wsx", "/clusters/api"] {
            assert!(!is_server_path(path), "{path}");
        }
    }
}

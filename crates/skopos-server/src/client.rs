//! Who sent a request, for audit lines.

use std::net::SocketAddr;

use axum::extract::ConnectInfo;
use axum::http::{Extensions, HeaderMap};

pub const FORWARDED_FOR_HEADER: &str = "x-forwarded-for";
const FORWARDED_FOR_MAX: usize = 200;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClientInfo {
    pub address: Option<String>,
    pub forwarded_for: Option<String>,
}

impl ClientInfo {
    /// The peer address `axum::serve` stores as a request extension, and `X-Forwarded-For` as
    /// sent, cut to address characters. Neither is trusted; both only describe the request.
    pub fn from_request(headers: &HeaderMap, extensions: &Extensions) -> Self {
        let address = extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0.ip().to_string());
        let forwarded_for = headers
            .get(FORWARDED_FOR_HEADER)
            .and_then(|value| value.to_str().ok())
            .map(clean_forwarded_for)
            .filter(|value| !value.is_empty());
        Self {
            address,
            forwarded_for,
        }
    }
}

fn clean_forwarded_for(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_ascii_hexdigit() || matches!(c, '.' | ':' | ',' | ' ' | '[' | ']'))
        .take(FORWARDED_FOR_MAX)
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn reads_the_peer_and_cleans_the_forwarded_header() {
        let mut extensions = Extensions::new();
        let peer: SocketAddr = "10.1.2.3:5555".parse().expect("address");
        extensions.insert(ConnectInfo(peer));
        let mut headers = HeaderMap::new();
        headers.insert(
            FORWARDED_FOR_HEADER,
            HeaderValue::from_static("203.0.113.9, <x>10.0.0.1"),
        );
        let info = ClientInfo::from_request(&headers, &extensions);
        assert_eq!(info.address.as_deref(), Some("10.1.2.3"));
        assert_eq!(info.forwarded_for.as_deref(), Some("203.0.113.9, 10.0.0.1"));
        assert_eq!(
            ClientInfo::from_request(&HeaderMap::new(), &Extensions::new()),
            ClientInfo::default()
        );
    }
}

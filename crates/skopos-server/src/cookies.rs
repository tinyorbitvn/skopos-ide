//! The cookies of contracts 2.4: `__Host-` names with `Path=/; Secure; HttpOnly; SameSite=Lax`.

use axum::http::{header, HeaderValue};
use axum::response::Response;
use axum_extra::extract::cookie::{Cookie, SameSite};

use crate::sessions::SessionId;
use crate::wire;

/// The login cookie lives ten minutes.
pub const LOGIN_COOKIE_SECONDS: i64 = 600;

fn host_cookie(name: &'static str, value: String, max_age_seconds: i64) -> Cookie<'static> {
    Cookie::build((name, value))
        .path("/")
        .secure(true)
        .http_only(true)
        .same_site(SameSite::Lax)
        .max_age(time::Duration::seconds(max_age_seconds))
        .build()
}

/// `__Host-skopos-session=<id>` with `Max-Age` = the absolute limit.
pub fn session_cookie(id: &SessionId, max_age_seconds: i64) -> Cookie<'static> {
    host_cookie(
        wire::SESSION_COOKIE,
        id.as_str().to_string(),
        max_age_seconds,
    )
}

/// `__Host-skopos-login`; its value is encrypted by `PrivateCookieJar` before it is sent.
pub fn login_cookie(value: String) -> Cookie<'static> {
    host_cookie(wire::LOGIN_COOKIE, value, LOGIN_COOKIE_SECONDS)
}

/// Clears `name`: an empty value, `Max-Age=0` and the same attributes.
pub fn cleared(name: &'static str) -> Cookie<'static> {
    host_cookie(name, String::new(), 0)
}

/// Adds a `Set-Cookie` header for `cookie`.
pub fn append(response: &mut Response, cookie: &Cookie<'_>) {
    if let Ok(value) = HeaderValue::from_str(&cookie.to_string()) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted_attributes(line: &str) -> Vec<&str> {
        let mut parts: Vec<&str> = line.split(';').skip(1).map(str::trim).collect();
        parts.sort_unstable();
        parts
    }

    #[test]
    fn cookies_carry_the_host_attributes() {
        let id = SessionId::parse(&"a".repeat(43)).expect("id");
        let line = session_cookie(&id, 36_000).to_string();
        assert!(line.starts_with(&format!("__Host-skopos-session={}", "a".repeat(43))));
        assert_eq!(
            sorted_attributes(&line),
            vec![
                "HttpOnly",
                "Max-Age=36000",
                "Path=/",
                "SameSite=Lax",
                "Secure"
            ]
        );
        let line = cleared(wire::LOGIN_COOKIE).to_string();
        assert!(line.starts_with("__Host-skopos-login=;"), "{line}");
        assert_eq!(
            sorted_attributes(&line),
            vec!["HttpOnly", "Max-Age=0", "Path=/", "SameSite=Lax", "Secure"]
        );
        let mut response = Response::default();
        append(&mut response, &login_cookie("v".to_string()));
        append(&mut response, &cleared(wire::SESSION_COOKIE));
        assert_eq!(
            response
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .count(),
            2
        );
    }
}

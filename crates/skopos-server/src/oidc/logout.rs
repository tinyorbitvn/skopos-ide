//! `POST /auth/logout` and `POST /auth/backchannel-logout` (contracts 2.4, spec 5.5).

use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;
use url::Url;

use super::logout_token::{self, LogoutTokenError};
use crate::client::ClientInfo;
use crate::cookies;
use crate::guards::{self, SESSION_STORE_MESSAGE};
use crate::sessions::EndCause;
use crate::state::AppState;
use crate::wire;

/// The largest back-channel logout request read.
pub const MAX_LOGOUT_BODY_BYTES: usize = 64 * 1024;

/// The provider's end-session URL with `id_token_hint`, `client_id` and
/// `post_logout_redirect_uri` (RP-Initiated Logout 1.0, section 2).
pub fn end_session_url(
    end_session: &Url,
    id_token: &str,
    client_id: &str,
    public_origin: &str,
) -> String {
    let mut url = end_session.clone();
    url.query_pairs_mut()
        .append_pair("id_token_hint", id_token)
        .append_pair("client_id", client_id)
        .append_pair("post_logout_redirect_uri", &format!("{public_origin}/"));
    url.to_string()
}

/// `POST /auth/logout`: ends the session, clears the cookie, answers the end-session URL.
pub async fn logout(State(state): State<AppState>, request: Request) -> Response {
    let (parts, _body) = request.into_parts();
    if let Err(refusal) = guards::check_request_guards(&parts.headers, &state.public_origin) {
        return refusal.into_response();
    }
    let client = ClientInfo::from_request(&parts.headers, &parts.extensions);
    let mut end_session = None;
    if let Some(id) = guards::session_cookie(&parts.headers) {
        let hash = id.session_hash();
        match state.sessions.get(&hash).await {
            Ok(Some(record)) => {
                end_session = state.provider.get().and_then(|provider| {
                    provider.end_session_url.as_ref().map(|url| {
                        end_session_url(
                            url,
                            record.id_token.expose(),
                            &state.config.oidc.client_id,
                            &state.public_origin,
                        )
                    })
                });
                if let Err(error) = state
                    .sessions
                    .end(&hash, EndCause::SignOut, Some(&client))
                    .await
                {
                    tracing::warn!("ending a session failed: {error}");
                    return wire::unavailable(SESSION_STORE_MESSAGE);
                }
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!("reading a session failed: {error}");
                return wire::unavailable(SESSION_STORE_MESSAGE);
            }
        }
    }
    let mut response = wire::ok(json!({ "endSessionUrl": end_session }));
    cookies::append(&mut response, &cookies::cleared(wire::SESSION_COOKIE));
    response
}

fn backchannel_answer(status: StatusCode) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
    )
        .into_response()
}

/// `POST /auth/backchannel-logout`: no cookie, no CSRF header; 200 or 400.
pub async fn backchannel_logout(State(state): State<AppState>, request: Request) -> Response {
    let Ok(bytes) = axum::body::to_bytes(request.into_body(), MAX_LOGOUT_BODY_BYTES).await else {
        return backchannel_answer(StatusCode::BAD_REQUEST);
    };
    let Some(token) = url::form_urlencoded::parse(&bytes)
        .find(|(key, _)| key == "logout_token")
        .map(|(_, value)| value.into_owned())
    else {
        return backchannel_answer(StatusCode::BAD_REQUEST);
    };
    let Some(provider) = state.provider.get() else {
        tracing::warn!("a back-channel logout came before discovery was read");
        return backchannel_answer(StatusCode::BAD_REQUEST);
    };
    let now = chrono::Utc::now().timestamp();
    let client_id = &state.config.oidc.client_id;
    let mut checked = logout_token::validate(&token, &provider, client_id, now);
    // A key the provider rotated in: read the keys once more (at most once a minute), check again.
    let newer = if matches!(checked, Err(LogoutTokenError::UnknownKey)) {
        state.provider.reread_keys(&state, &provider).await
    } else {
        None
    };
    if let Some(newer) = &newer {
        checked = logout_token::validate(&token, newer, client_id, now);
    }
    let claims = match checked {
        Ok(claims) => claims,
        Err(error) => {
            tracing::warn!("back-channel logout refused: {error}");
            return backchannel_answer(StatusCode::BAD_REQUEST);
        }
    };
    match state
        .sessions
        .end_for_logout(
            &provider.issuer,
            claims.subject.as_deref(),
            claims.sid.as_deref(),
        )
        .await
    {
        Ok(_) => backchannel_answer(StatusCode::OK),
        Err(error) => {
            tracing::warn!("ending sessions for a back-channel logout failed: {error}");
            backchannel_answer(StatusCode::BAD_REQUEST)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn end_session_urls_carry_the_three_parameters() {
        let endpoint = Url::parse("https://idp.example/logout").expect("URL");
        let url = end_session_url(
            &endpoint,
            "x.y.z",
            "skopos-web",
            "https://skopos.example.com",
        );
        assert_eq!(
            url,
            "https://idp.example/logout?id_token_hint=x.y.z&client_id=skopos-web&post_logout_redirect_uri=https%3A%2F%2Fskopos.example.com%2F"
        );
    }
}

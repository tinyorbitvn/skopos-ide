//! The HTTP client the OpenID Connect crate uses, on the workspace's `reqwest` 0.13.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use axum::http::{Request, Response};
use openidconnect::AsyncHttpClient;

/// A failed request to the identity provider. The text never holds the URL, which may carry a
/// code or a token.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct OidcHttpError(String);

impl OidcHttpError {
    fn from_reqwest(context: &str, error: reqwest::Error) -> Self {
        Self(format!("{context}: {}", error.without_url()))
    }
}

/// Requests to the identity provider: a timeout, no redirects.
#[derive(Debug, Clone)]
pub struct OidcHttp {
    client: reqwest::Client,
}

impl OidcHttp {
    pub fn new(timeout: Duration) -> Result<Self, OidcHttpError> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| OidcHttpError::from_reqwest("cannot build the HTTP client", error))?;
        Ok(Self { client })
    }

    async fn send(&self, request: Request<Vec<u8>>) -> Result<Response<Vec<u8>>, OidcHttpError> {
        let (parts, body) = request.into_parts();
        let response = self
            .client
            .request(parts.method, parts.uri.to_string())
            .headers(parts.headers)
            .body(body)
            .send()
            .await
            .map_err(|error| {
                OidcHttpError::from_reqwest("the identity provider did not answer", error)
            })?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.bytes().await.map_err(|error| {
            OidcHttpError::from_reqwest("the identity provider's answer broke off", error)
        })?;
        let mut answer = Response::new(bytes.to_vec());
        *answer.status_mut() = status;
        *answer.headers_mut() = headers;
        Ok(answer)
    }

    /// GET `url` with `Authorization: Bearer <token>`: the status and the body (userinfo).
    pub async fn get_with_bearer(
        &self,
        url: &str,
        token: &str,
    ) -> Result<(u16, Vec<u8>), OidcHttpError> {
        let response = self
            .client
            .get(url)
            .bearer_auth(token)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|error| {
                OidcHttpError::from_reqwest("the identity provider did not answer", error)
            })?;
        let status = response.status().as_u16();
        let bytes = response.bytes().await.map_err(|error| {
            OidcHttpError::from_reqwest("the identity provider's answer broke off", error)
        })?;
        Ok((status, bytes.to_vec()))
    }
}

impl<'c> AsyncHttpClient<'c> for OidcHttp {
    type Error = OidcHttpError;
    type Future =
        Pin<Box<dyn Future<Output = Result<Response<Vec<u8>>, OidcHttpError>> + Send + 'c>>;

    fn call(&'c self, request: Request<Vec<u8>>) -> Self::Future {
        Box::pin(self.send(request))
    }
}

//! Calls to a target cluster with the server's own credential and no impersonation (decisions
//! 3 and 4 of the F1 brief): `SelfSubjectReview` for the status check, TokenRequest for a
//! renewal. Each call waits at most `CALL_LIMIT`.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::http::Uri;
use k8s_openapi::api::authentication::v1::{SelfSubjectReview, TokenRequest, TokenRequestSpec};
use k8s_openapi::api::core::v1::ServiceAccount;
use kube::api::{Api, PostParams};
use kube::client::ClientBuilder;
use kube::{Client, Config};
use skopos_core::auth_providers::{StaticToken, TokenLayer, TokenProvider};
use skopos_core::error::{sanitize_text, ErrorCode, IpcError};

use super::cell::ServiceAccountName;
use crate::credentials::ClusterConnection;
use crate::registry::production::pod_client::certificates;
use crate::registry::RegistryEntry;
use crate::secret::SecretString;

/// One call to a target cluster. The job of one cluster makes a few (Task 8 cuts it at 60 s).
pub const CALL_LIMIT: Duration = Duration::from_secs(10);
pub const SLOW_MESSAGE: &str = "the API server did not answer within 10 seconds";
/// The first token was not there within `CALL_LIMIT`: no request reached the API server yet.
pub const TOKEN_SLOW_MESSAGE: &str = "the token provider did not answer within 10 seconds";
pub const NO_CA_MESSAGE: &str = "the CA holds no certificate";
/// A target is trusted through its entry's (or its cloud's) CA only, never the system's roots.
pub const CA_NEEDED_MESSAGE: &str = "an HTTPS API server needs its CA";
pub const PROXY_NOT_A_URL_MESSAGE: &str = "the proxyUrl is not a URL";

/// Where a target cluster is reached: its connection's address and CA, the entry's `proxyUrl`.
#[derive(Debug, Clone, Copy)]
pub struct TargetAddress<'a> {
    pub server: &'a str,
    pub ca_pem: Option<&'a [u8]>,
    pub proxy_url: Option<&'a str>,
}

impl<'a> TargetAddress<'a> {
    pub fn of(connection: &'a ClusterConnection, entry: &'a RegistryEntry) -> TargetAddress<'a> {
        TargetAddress {
            server: &connection.server,
            ca_pem: connection.ca_pem.as_deref(),
            proxy_url: entry.proxy_url.as_deref(),
        }
    }
}

/// Why a call to a target cluster gave nothing. Every message is safe to write and log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetError {
    /// The token provider failed before any request: a cloud provider's own message.
    Token(IpcError),
    /// No client could be built: the address, the CA or the proxy.
    Setup(String),
    /// The API server refused, or could not be reached.
    Api(IpcError),
}

impl TargetError {
    pub fn message(&self) -> &str {
        match self {
            TargetError::Token(error) | TargetError::Api(error) => &error.message,
            TargetError::Setup(message) => message,
        }
    }
}

/// A token TokenRequest issued; `expires_at` is its `expirationTimestamp` in seconds.
#[derive(Debug, Clone)]
pub struct NewToken {
    pub token: SecretString,
    pub expires_at: Option<i64>,
}

/// `call`, or an unreachable error after `CALL_LIMIT`.
pub async fn bounded<T>(call: impl Future<Output = Result<T, IpcError>>) -> Result<T, IpcError> {
    match tokio::time::timeout(CALL_LIMIT, call).await {
        Ok(answer) => answer,
        Err(_) => Err(IpcError::new(ErrorCode::Unreachable, SLOW_MESSAGE)),
    }
}

async fn target_client(
    address: TargetAddress<'_>,
    token: Arc<dyn TokenProvider>,
) -> Result<Client, TargetError> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let uri: Uri = address.server.parse().map_err(|_| {
        TargetError::Setup(format!("the address {:?} is not a URL", address.server))
    })?;
    let https = uri.scheme_str() == Some("https");
    let mut config = Config::new(uri);
    if let Some(pem) = address.ca_pem {
        let roots =
            certificates(pem).ok_or_else(|| TargetError::Setup(NO_CA_MESSAGE.to_string()))?;
        config.root_cert = Some(roots);
    }
    if let Some(proxy) = address.proxy_url {
        let proxy: Uri = proxy
            .parse()
            .map_err(|_| TargetError::Setup(PROXY_NOT_A_URL_MESSAGE.to_string()))?;
        config.proxy_url = Some(proxy);
    }
    // Never the system's roots: kube would use the platform verifier without a CA.
    if https && config.root_cert.is_none() {
        return Err(TargetError::Setup(CA_NEEDED_MESSAGE.to_string()));
    }
    config.default_retry = false;
    config.connect_timeout = Some(CALL_LIMIT);
    config.read_timeout = Some(CALL_LIMIT);
    let layer = TokenLayer::new(token);
    match tokio::time::timeout(CALL_LIMIT, layer.prefetch()).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => return Err(TargetError::Token(error)),
        Err(_) => {
            return Err(TargetError::Token(IpcError::new(
                ErrorCode::Unreachable,
                TOKEN_SLOW_MESSAGE,
            )))
        }
    }
    let builder = ClientBuilder::try_from(config).map_err(|error| {
        TargetError::Setup(sanitize_text(&format!("cannot build the client: {error}")))
    })?;
    Ok(builder.with_layer(&layer).build())
}

/// `SelfSubjectReview` as the identity of `token`.
pub async fn review(
    address: TargetAddress<'_>,
    token: Arc<dyn TokenProvider>,
) -> Result<(), TargetError> {
    let client = target_client(address, token).await?;
    let reviews: Api<SelfSubjectReview> = Api::all(client);
    bounded(async {
        reviews
            .create(&PostParams::default(), &SelfSubjectReview::default())
            .await
            .map(|_| ())
            .map_err(IpcError::from)
    })
    .await
    .map_err(TargetError::Api)
}

/// A new token for `account`, asked with `token`, valid for `seconds`.
pub async fn request_token(
    address: TargetAddress<'_>,
    token: &SecretString,
    account: &ServiceAccountName,
    seconds: i64,
) -> Result<NewToken, TargetError> {
    let provider: Arc<dyn TokenProvider> = Arc::new(StaticToken::new(token.expose()));
    let client = target_client(address, provider).await?;
    let accounts: Api<ServiceAccount> = Api::namespaced(client, &account.namespace);
    let request = TokenRequest {
        spec: Some(TokenRequestSpec {
            expiration_seconds: Some(seconds),
            ..TokenRequestSpec::default()
        }),
        ..TokenRequest::default()
    };
    let answer = bounded(async {
        accounts
            .create_token_request(&account.name, &PostParams::default(), &request)
            .await
            .map_err(IpcError::from)
    })
    .await
    .map_err(TargetError::Api)?;
    let status = answer.status.ok_or_else(no_token)?;
    let expires_at = status
        .expiration_timestamp
        .map(|timestamp| timestamp.0.as_second());
    let text = status
        .token
        .filter(|text| !text.is_empty())
        .ok_or_else(no_token)?;
    Ok(NewToken {
        token: SecretString::new(text),
        expires_at,
    })
}

fn no_token() -> TargetError {
    TargetError::Api(IpcError::new(
        ErrorCode::Internal,
        "the TokenRequest answer holds no token",
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use futures::future::BoxFuture;
    use skopos_core::auth_providers::{StaticToken, Token, TokenProvider};
    use skopos_core::error::{CoreResult, ErrorCode, IpcError};
    use skopos_fakekube::{FakeKube, FakeKubeConfig};

    use super::*;
    use crate::credentials::production::cell::ServiceAccountName;
    use crate::secret::SecretString;

    const TARGET_USER: &str = "system:serviceaccount:skopos-web:skopos-web";
    const REVIEWS_PATH: &str = "/apis/authentication.k8s.io/v1/selfsubjectreviews";

    async fn target() -> FakeKube {
        let kube = FakeKube::start(FakeKubeConfig::default())
            .await
            .expect("the fake API server starts");
        kube.accept_token("target", TARGET_USER, "target-token");
        kube
    }

    fn address(server: &str) -> TargetAddress<'_> {
        TargetAddress {
            server,
            ca_pem: None,
            proxy_url: None,
        }
    }

    fn token(text: &str) -> Arc<dyn TokenProvider> {
        Arc::new(StaticToken::new(text))
    }

    struct Refusing;

    impl TokenProvider for Refusing {
        fn token(&self) -> BoxFuture<'_, CoreResult<Token>> {
            Box::pin(async {
                Err(IpcError::new(
                    ErrorCode::Unauthorized,
                    "The GKE metadata server answered HTTP 403.",
                ))
            })
        }
    }

    #[tokio::test]
    async fn a_review_with_a_known_token_works_and_sends_that_token() {
        let kube = target().await;
        review(address(&kube.url()), token("target-token"))
            .await
            .expect("a review");
        let labels: Vec<Option<String>> = kube
            .requests_to(REVIEWS_PATH)
            .into_iter()
            .map(|request| request.token_label)
            .collect();
        assert_eq!(labels, [Some("target".to_string())]);
    }

    #[tokio::test]
    async fn a_refused_token_is_unauthorized() {
        let kube = target().await;
        let Err(TargetError::Api(error)) = review(address(&kube.url()), token("wrong")).await
        else {
            panic!("a wrong token was not refused by the API server");
        };
        assert_eq!(error.code, ErrorCode::Unauthorized);
    }

    #[tokio::test]
    async fn a_closed_port_is_unreachable() {
        let Err(TargetError::Api(error)) =
            review(address("http://127.0.0.1:1"), token("target-token")).await
        else {
            panic!("port 1 answered");
        };
        assert_eq!(error.code, ErrorCode::Unreachable);
    }

    #[tokio::test]
    async fn a_provider_that_fails_is_a_token_error_with_its_message() {
        let kube = target().await;
        let Err(TargetError::Token(error)) = review(address(&kube.url()), Arc::new(Refusing)).await
        else {
            panic!("the provider's failure was not kept apart");
        };
        assert_eq!(error.message, "The GKE metadata server answered HTTP 403.");
        assert!(
            kube.requests_to(REVIEWS_PATH).is_empty(),
            "no request without a token"
        );
    }

    #[tokio::test]
    async fn an_address_a_ca_or_a_proxy_that_cannot_be_used_is_a_setup_error() {
        let Err(TargetError::Setup(message)) = review(address("not a url"), token("t")).await
        else {
            panic!("a bad address was used");
        };
        assert_eq!(message, "the address \"not a url\" is not a URL");
        let no_ca = TargetAddress {
            server: "https://alpha.example.com:6443",
            ca_pem: Some(b"text"),
            proxy_url: None,
        };
        let Err(TargetError::Setup(message)) = review(no_ca, token("t")).await else {
            panic!("a CA without a certificate was used");
        };
        assert_eq!(message, NO_CA_MESSAGE);
        let bad_proxy = TargetAddress {
            server: "https://alpha.example.com:6443",
            ca_pem: None,
            proxy_url: Some("not a url"),
        };
        let Err(TargetError::Setup(message)) = review(bad_proxy, token("t")).await else {
            panic!("a bad proxyUrl was used");
        };
        assert_eq!(message, PROXY_NOT_A_URL_MESSAGE);
        let Err(TargetError::Setup(message)) =
            review(address("https://alpha.example.com:6443"), token("t")).await
        else {
            panic!("an HTTPS address without a CA was used");
        };
        assert_eq!(message, CA_NEEDED_MESSAGE);
    }

    #[tokio::test]
    async fn a_token_request_gives_the_new_token_and_its_end() {
        let kube = target().await;
        kube.add_service_account("skopos-web", "skopos-web");
        kube.issue_service_account_tokens(true);
        let account = ServiceAccountName {
            namespace: "skopos-web".to_string(),
            name: "skopos-web".to_string(),
        };
        let new = request_token(
            address(&kube.url()),
            &SecretString::new("target-token"),
            &account,
            86_400,
        )
        .await
        .expect("a token");
        let issued = kube.issued_tokens();
        assert_eq!(issued.len(), 1);
        assert_eq!(new.token.expose(), issued[0].token);
        assert_eq!(new.expires_at, i64::try_from(issued[0].expires_at).ok());
        assert_eq!(issued[0].expiration_seconds, 86_400);
    }

    #[tokio::test]
    async fn a_token_request_the_server_refuses_keeps_its_code() {
        let kube = target().await;
        kube.add_service_account("skopos-web", "skopos-web");
        kube.fail_token_requests_with(Some(403));
        let account = ServiceAccountName {
            namespace: "skopos-web".to_string(),
            name: "skopos-web".to_string(),
        };
        let Err(TargetError::Api(error)) = request_token(
            address(&kube.url()),
            &SecretString::new("target-token"),
            &account,
            86_400,
        )
        .await
        else {
            panic!("a refused TokenRequest gave a token");
        };
        assert_eq!(error.code, ErrorCode::Forbidden);
    }
}

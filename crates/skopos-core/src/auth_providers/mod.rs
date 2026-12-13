//! Where a cluster client's bearer token comes from when a source gives it rather than a
//! kubeconfig (web spec §5.2 item 3, §5.9). The web server's AWS, Azure and GCP providers
//! implement `TokenProvider`; `TokenLayer` puts the token on every request of the client.

pub mod aws;
pub mod azure;
pub mod env;
#[cfg(test)]
pub(crate) mod fake;
pub mod gcp;
pub mod ids;
pub mod lookup;
pub mod refresh;
pub mod sigv4;
pub mod transport;

pub use aws::{aws_endpoint_lookup, aws_token_provider, AwsFields};
pub use azure::{azure_endpoint_lookup, azure_token_provider, AzureFields};
pub use env::CloudEnv;
pub use gcp::{gcp_endpoint_lookup, gcp_token_provider, GcpFields};
pub use lookup::{ClusterEndpoint, EndpointLookup};

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use http::header::AUTHORIZATION;
use http::{HeaderValue, Request, StatusCode};
use k8s_openapi::jiff::SignedDuration;
use tokio::sync::Mutex;

use crate::error::CoreResult;
use crate::secrets::Secret;

pub use futures::future::BoxFuture;
pub use k8s_openapi::jiff::Timestamp;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// A token is asked for again this long before it expires, as the exec plugin's is.
const REFRESH_AHEAD: SignedDuration = SignedDuration::from_secs(60);

/// A bearer token and when it stops working, if it says.
#[derive(Clone, Debug)]
pub struct Token {
    pub bearer: Secret,
    pub expires_at: Option<Timestamp>,
}

/// Gives a cluster client its bearer token (web spec §5.2 item 3). Asked before the client is
/// built, again when the token is about to expire, and again after a 401. A token is never
/// logged.
pub trait TokenProvider: Send + Sync {
    fn token(&self) -> BoxFuture<'_, CoreResult<Token>>;
}

/// One token that does not expire, such as a ServiceAccount token from a test.
pub struct StaticToken(Token);

impl StaticToken {
    pub fn new(bearer: impl Into<String>) -> StaticToken {
        StaticToken(Token {
            bearer: Secret::new(bearer.into()),
            expires_at: None,
        })
    }
}

impl TokenProvider for StaticToken {
    fn token(&self) -> BoxFuture<'_, CoreResult<Token>> {
        let token = self.0.clone();
        Box::pin(async move { Ok(token) })
    }
}

fn fresh(token: &Token) -> bool {
    match token.expires_at {
        None => true,
        Some(expires_at) => Timestamp::now() + REFRESH_AHEAD < expires_at,
    }
}

/// The token a client sends, shared by its requests. One request at a time asks the provider;
/// the others wait for its answer.
struct TokenAuth {
    provider: Arc<dyn TokenProvider>,
    cached: Mutex<Option<Token>>,
}

impl TokenAuth {
    async fn current(&self) -> CoreResult<Token> {
        let mut cached = self.cached.lock().await;
        if let Some(token) = cached.as_ref().filter(|token| fresh(token)) {
            return Ok(token.clone());
        }
        let token = self.provider.token().await?;
        *cached = Some(token.clone());
        Ok(token)
    }

    /// After a 401 for `sent`: the next request asks the provider again, unless another
    /// request already did.
    async fn forget(&self, sent: &Secret) {
        let mut cached = self.cached.lock().await;
        if cached.as_ref().is_some_and(|token| token.bearer == *sent) {
            *cached = None;
        }
    }
}

fn bearer(token: &Secret) -> Result<HeaderValue, BoxError> {
    let mut value = HeaderValue::try_from(format!("Bearer {}", token.expose()))
        .map_err(|_| -> BoxError { "the token is not a valid header value".into() })?;
    value.set_sensitive(true);
    Ok(value)
}

/// Adds the provider's token to every request of a client, WebSocket upgrades included.
#[derive(Clone)]
pub struct TokenLayer(Arc<TokenAuth>);

impl TokenLayer {
    pub fn new(provider: Arc<dyn TokenProvider>) -> TokenLayer {
        TokenLayer(Arc::new(TokenAuth {
            provider,
            cached: Mutex::new(None),
        }))
    }

    /// Asks for the first token before the client is built, so that a provider that fails
    /// ends the connect with its own message.
    pub async fn prefetch(&self) -> CoreResult<()> {
        self.0.current().await.map(|_| ())
    }
}

impl<S> tower_layer::Layer<S> for TokenLayer {
    type Service = TokenService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        TokenService {
            inner: Arc::new(Mutex::new(inner)),
            auth: self.0.clone(),
        }
    }
}

/// `kube`'s own stack cannot be cloned into each request, so the requests share it behind a
/// lock, as `ExecAuthService` does. The lock is held while a request is handed over, not
/// while it is answered.
pub struct TokenService<S> {
    inner: Arc<Mutex<S>>,
    auth: Arc<TokenAuth>,
}

impl<S, B, RB> tower_service::Service<Request<B>> for TokenService<S>
where
    S: tower_service::Service<Request<B>, Response = http::Response<RB>, Error = BoxError>
        + Send
        + 'static,
    S::Future: Send + 'static,
    B: Send + 'static,
    RB: Send + 'static,
{
    type Response = http::Response<RB>;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<http::Response<RB>, BoxError>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        // The stack's own readiness is awaited for each request, under the lock.
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, mut request: Request<B>) -> Self::Future {
        let inner = self.inner.clone();
        let auth = self.auth.clone();
        Box::pin(async move {
            let token = auth.current().await.map_err(|e| -> BoxError {
                format!("Getting a token failed: {}", e.message).into()
            })?;
            request
                .headers_mut()
                .insert(AUTHORIZATION, bearer(&token.bearer)?);
            let response = {
                let mut inner = inner.lock().await;
                std::future::poll_fn(|cx| inner.poll_ready(cx)).await?;
                inner.call(request)
            };
            let response = response.await?;
            if response.status() == StatusCode::UNAUTHORIZED {
                auth.forget(&token.bearer).await;
            }
            Ok(response)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex as StdMutex;

    use tower_layer::Layer as _;
    use tower_service::Service as _;

    use super::*;
    use crate::error::{ErrorCode, IpcError};

    /// A provider that counts its calls and gives `bearer-<n>` for call n, expiring `ttl`
    /// from now, or fails while `failing` is set.
    struct Counting {
        calls: AtomicUsize,
        ttl: Option<SignedDuration>,
        failing: std::sync::atomic::AtomicBool,
    }

    impl Counting {
        fn new(ttl: Option<SignedDuration>) -> Arc<Counting> {
            Arc::new(Counting {
                calls: AtomicUsize::new(0),
                ttl,
                failing: std::sync::atomic::AtomicBool::new(false),
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl TokenProvider for Counting {
        fn token(&self) -> BoxFuture<'_, CoreResult<Token>> {
            Box::pin(async move {
                let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
                if self.failing.load(Ordering::SeqCst) {
                    return Err(IpcError::new(
                        ErrorCode::Unauthorized,
                        "the role cannot be assumed",
                    ));
                }
                Ok(Token {
                    bearer: Secret::new(format!("bearer-{n}")),
                    expires_at: self.ttl.map(|ttl| Timestamp::now() + ttl),
                })
            })
        }
    }

    /// The stack under the layer: keeps each request's `Authorization` and answers with the
    /// next status of `statuses`, or 200.
    #[derive(Default)]
    struct Recorder {
        seen: Arc<StdMutex<Vec<Option<HeaderValue>>>>,
        statuses: Arc<StdMutex<VecDeque<StatusCode>>>,
    }

    impl tower_service::Service<Request<()>> for Recorder {
        type Response = http::Response<()>;
        type Error = BoxError;
        type Future = Pin<Box<dyn Future<Output = Result<http::Response<()>, BoxError>> + Send>>;

        fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
            Poll::Ready(Ok(()))
        }

        fn call(&mut self, request: Request<()>) -> Self::Future {
            self.seen
                .lock()
                .unwrap()
                .push(request.headers().get(AUTHORIZATION).cloned());
            let status = self
                .statuses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(StatusCode::OK);
            Box::pin(async move {
                let mut response = http::Response::new(());
                *response.status_mut() = status;
                Ok(response)
            })
        }
    }

    fn sent(seen: &Arc<StdMutex<Vec<Option<HeaderValue>>>>) -> Vec<String> {
        seen.lock()
            .unwrap()
            .iter()
            .map(|header| {
                header
                    .as_ref()
                    .map(|value| value.to_str().unwrap().to_owned())
                    .unwrap_or_default()
            })
            .collect()
    }

    #[tokio::test]
    async fn a_fresh_token_is_asked_for_once() {
        let provider = Counting::new(Some(SignedDuration::from_hours(1)));
        let recorder = Recorder::default();
        let seen = recorder.seen.clone();
        let layer = TokenLayer::new(provider.clone());
        layer.prefetch().await.unwrap();
        let mut service = layer.layer(recorder);

        service.call(Request::new(())).await.unwrap();
        service.call(Request::new(())).await.unwrap();

        assert_eq!(provider.calls(), 1);
        assert_eq!(sent(&seen), vec!["Bearer bearer-1", "Bearer bearer-1"]);
        let header = seen.lock().unwrap()[0].clone().unwrap();
        assert!(header.is_sensitive(), "the token is marked sensitive");
    }

    #[tokio::test]
    async fn a_token_about_to_expire_is_asked_for_again() {
        // Expires within the minute a token is renewed ahead of its expiry.
        let provider = Counting::new(Some(SignedDuration::from_secs(30)));
        let recorder = Recorder::default();
        let seen = recorder.seen.clone();
        let mut service = TokenLayer::new(provider.clone()).layer(recorder);

        service.call(Request::new(())).await.unwrap();
        service.call(Request::new(())).await.unwrap();

        assert_eq!(provider.calls(), 2);
        assert_eq!(sent(&seen), vec!["Bearer bearer-1", "Bearer bearer-2"]);
    }

    #[tokio::test]
    async fn a_401_makes_the_next_request_ask_again() {
        let provider = Counting::new(None);
        let recorder = Recorder::default();
        let seen = recorder.seen.clone();
        recorder
            .statuses
            .lock()
            .unwrap()
            .push_back(StatusCode::UNAUTHORIZED);
        let mut service = TokenLayer::new(provider.clone()).layer(recorder);

        let first = service.call(Request::new(())).await.unwrap();
        let second = service.call(Request::new(())).await.unwrap();

        assert_eq!(
            first.status(),
            StatusCode::UNAUTHORIZED,
            "a 401 is not replayed"
        );
        assert_eq!(second.status(), StatusCode::OK);
        assert_eq!(provider.calls(), 2);
        assert_eq!(sent(&seen), vec!["Bearer bearer-1", "Bearer bearer-2"]);
    }

    #[tokio::test]
    async fn a_failing_provider_fails_the_request_and_is_asked_again() {
        let provider = Counting::new(None);
        provider.failing.store(true, Ordering::SeqCst);
        let recorder = Recorder::default();
        let seen = recorder.seen.clone();
        let layer = TokenLayer::new(provider.clone());

        let prefetched = layer.prefetch().await.unwrap_err();
        assert_eq!(prefetched.message, "the role cannot be assumed");
        let mut service = layer.layer(recorder);
        let err = service.call(Request::new(())).await.unwrap_err();

        assert_eq!(
            err.to_string(),
            "Getting a token failed: the role cannot be assumed"
        );
        assert!(
            seen.lock().unwrap().is_empty(),
            "nothing reached the server"
        );

        provider.failing.store(false, Ordering::SeqCst);
        service.call(Request::new(())).await.unwrap();
        assert_eq!(provider.calls(), 3);
        assert_eq!(sent(&seen), vec!["Bearer bearer-3"]);
    }

    #[tokio::test]
    async fn a_static_token_never_expires() {
        let token = StaticToken::new("abc").token().await.unwrap();
        assert_eq!(token.bearer.expose(), "abc");
        assert_eq!(token.expires_at, None);
        assert_eq!(format!("{:?}", token.bearer), "‹redacted›");
    }

    /// An API server that answers every path as `/version` does on a cluster.
    async fn version_server() -> String {
        let router = axum::Router::new().fallback(|| async {
            axum::Json(serde_json::json!({
                "major": "1",
                "minor": "37",
                "gitVersion": "v1.37.0",
                "gitCommit": "fake",
                "gitTreeState": "clean",
                "buildDate": "2026-01-01T00:00:00Z",
                "goVersion": "go1.25",
                "compiler": "gc",
                "platform": "linux/amd64",
            }))
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        format!("http://{address}")
    }

    fn kube_client(server: &str, provider: Arc<dyn TokenProvider>) -> kube::Client {
        let config = kube::Config::new(server.parse::<http::Uri>().unwrap());
        kube::client::ClientBuilder::try_from(config)
            .unwrap()
            .with_layer(&TokenLayer::new(provider))
            .build()
    }

    /// What a caller of `kube` sees when the provider fails (program map §7, "From package A").
    #[tokio::test]
    async fn kube_shows_a_provider_failing_before_the_first_request() {
        let server = version_server().await;
        let provider = Counting::new(None);
        provider.failing.store(true, Ordering::SeqCst);
        let client = kube_client(&server, provider.clone());

        let error = IpcError::from(client.apiserver_version().await.unwrap_err());

        assert_eq!(provider.calls(), 1);
        assert_eq!(error.code, ErrorCode::Unreachable);
        assert_eq!(
            error.message,
            "ServiceError: Getting a token failed: the role cannot be assumed"
        );
    }

    #[tokio::test]
    async fn kube_shows_a_provider_that_starts_failing_later() {
        let server = version_server().await;
        // Expires within the minute a token is renewed ahead, so each request asks again.
        let provider = Counting::new(Some(SignedDuration::from_secs(30)));
        let client = kube_client(&server, provider.clone());
        client.apiserver_version().await.unwrap();

        provider.failing.store(true, Ordering::SeqCst);
        let error = IpcError::from(client.apiserver_version().await.unwrap_err());

        assert_eq!(provider.calls(), 2);
        assert_eq!(error.code, ErrorCode::Unreachable);
        assert_eq!(
            error.message,
            "ServiceError: Getting a token failed: the role cannot be assumed"
        );
    }
}

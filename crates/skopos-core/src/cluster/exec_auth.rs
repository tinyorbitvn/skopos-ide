//! A kubeconfig's exec credential plugin (`users[].user.exec`), run for the cluster's client
//! here instead of by `kube`.
//!
//! `kube` starts the plugin as a plain child process, which on Windows opens a console window
//! from the GUI app. It runs it three times to build one client. After a failed refresh it
//! keeps the old token, so every later request runs the plugin again: once an SSO sign-in
//! expires, windows flash for as long as the tables retry.
//!
//! Here the plugin runs with no window (`process::configure_auth_plugin`), once to build the
//! client and then once per token. A refresh runs as a task of its own, which every request
//! that needs the new token waits for, so a request that stops waiting does not stop the run
//! or start another one. After a run fails, the plugin does not run again for that
//! connection. Requests fail at once, and the manager ends the connection with
//! `FailureKind::SignInRequired` until the user connects again.
//!
//! The plugin gets what `kube` gives it: the arguments, the `env` entries,
//! `KUBERNETES_EXEC_INFO`, and the environment without `drop_env`. Only stdin and stderr
//! differ. `kube` passes the app's own to an interactive plugin, and a GUI app has none.
//! Here stdin is empty and stderr is read as the plugin writes it: a sign-in prompt in it,
//! such as a device code, goes to the window while the plugin waits (`sign_in`), and a
//! failure quotes it. A run that shows a prompt may take `Limits::sign_in` rather than
//! `Limits::run`, so that the person has time to sign in.

use std::future::Future;
use std::pin::Pin;
use std::process::{ExitStatus, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use base64::Engine as _;
use http::header::AUTHORIZATION;
use http::{HeaderValue, Request};
use k8s_openapi::jiff::{SignedDuration, Timestamp};
use kube::client::AuthError;
use kube::config::{AuthInfo, ExecAuthCluster, ExecConfig, ExecInteractiveMode};
use kube::Config;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{watch, Mutex};
use tokio::task::AbortHandle;
use tokio::time::Instant;

use super::sign_in::{read_stderr, SignInPrompt};
use crate::error::auth_error_text;
use crate::process::configure_auth_plugin;
use crate::secrets::Secret;

type BoxError = Box<dyn std::error::Error + Send + Sync>;
type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;
type Runner = Box<dyn Fn() -> BoxFuture<Result<Credential, AuthError>> + Send + Sync>;
/// Where a running plugin's sign-in prompt goes, and `None` once it is gone.
pub(crate) type PromptSink = Arc<dyn Fn(Option<SignInPrompt>) + Send + Sync>;

/// How long one run of the plugin may take.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub(crate) run: Duration,
    /// For a run that shows a sign-in prompt, counted from its start.
    pub(crate) sign_in: Duration,
}

/// Why a run gave no credential.
#[derive(Debug)]
pub(crate) enum RunError {
    /// It ran out of time; `prompted` when it was waiting for the person to sign in.
    TimedOut {
        after: Duration,
        prompted: bool,
    },
    Auth(AuthError),
}

impl From<AuthError> for RunError {
    fn from(err: AuthError) -> Self {
        Self::Auth(err)
    }
}

impl RunError {
    /// As `kube`'s error, for the requests that wait for a refresh.
    fn into_auth(self) -> AuthError {
        match self {
            Self::TimedOut { after, prompted } => AuthError::AuthExec(if prompted {
                format!("the sign-in was not finished within {} s", after.as_secs())
            } else {
                format!("the plugin did not finish within {} s", after.as_secs())
            }),
            Self::Auth(err) => err,
        }
    }
}

/// Takes the prompt away when its run ends, whichever way it ends.
struct ShownPrompt<'a> {
    sink: &'a PromptSink,
    shown: AtomicBool,
    /// Whether the run has shown a prompt at all.
    prompted: AtomicBool,
    /// The code the prompt gave, kept out of the failure that quotes stderr.
    code: std::sync::Mutex<Option<String>>,
}

impl<'a> ShownPrompt<'a> {
    fn new(sink: &'a PromptSink) -> Self {
        Self {
            sink,
            shown: AtomicBool::new(false),
            prompted: AtomicBool::new(false),
            code: std::sync::Mutex::new(None),
        }
    }

    fn show(&self, prompt: Option<SignInPrompt>) {
        if let Some(prompt) = &prompt {
            self.prompted.store(true, Ordering::Relaxed);
            if let Some(code) = &prompt.code {
                *self.code.lock().unwrap_or_else(PoisonError::into_inner) = Some(code.clone());
            }
        }
        self.shown.store(prompt.is_some(), Ordering::Relaxed);
        (self.sink)(prompt);
    }

    fn prompted(&self) -> bool {
        self.prompted.load(Ordering::Relaxed)
    }

    /// `stderr` without the code, which is for the person alone.
    fn without_code(&self, stderr: Vec<u8>) -> Vec<u8> {
        match &*self.code.lock().unwrap_or_else(PoisonError::into_inner) {
            Some(code) => String::from_utf8_lossy(&stderr)
                .replace(code.as_str(), "[code]")
                .into_bytes(),
            None => stderr,
        }
    }
}

impl Drop for ShownPrompt<'_> {
    fn drop(&mut self) {
        if self.shown.load(Ordering::Relaxed) {
            (self.sink)(None);
        }
    }
}

/// A token is asked for again this long before it expires, as `kube` does, so that it never
/// expires on the way.
const REFRESH_AHEAD: SignedDuration = SignedDuration::from_secs(60);

/// `KUBERNETES_EXEC_INFO`, field for field as `kube` writes it.
#[derive(Serialize)]
struct ExecInfo<'a> {
    kind: &'static str,
    #[serde(rename = "apiVersion")]
    api_version: Option<&'a str>,
    spec: ExecInfoSpec<'a>,
}

#[derive(Serialize)]
struct ExecInfoSpec<'a> {
    interactive: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    cluster: Option<&'a ExecAuthCluster>,
}

/// What the plugin prints. Only `status` is read.
#[derive(Deserialize)]
struct ExecCredential {
    status: Option<ExecStatus>,
}

#[derive(Deserialize)]
struct ExecStatus {
    #[serde(rename = "expirationTimestamp")]
    expiration_timestamp: Option<String>,
    token: Option<String>,
    #[serde(rename = "clientCertificateData")]
    client_certificate_data: Option<String>,
    #[serde(rename = "clientKeyData")]
    client_key_data: Option<String>,
}

/// What one run of the plugin gave.
pub(crate) enum Credential {
    Token {
        token: Secret,
        expires: Option<Timestamp>,
    },
    /// PEM text, as the plugin printed it.
    Certificate {
        certificate: String,
        key: Secret,
        expires: Option<Timestamp>,
    },
    /// Neither, so requests go without credentials, as with `kube`.
    None,
}

/// Runs the plugin once, within `limits`. Errors are `kube`'s own, which `error.rs` knows how
/// to word without quoting what the plugin printed on stdout.
async fn run_plugin(
    exec: &ExecConfig,
    limits: Limits,
    sink: &PromptSink,
) -> Result<Credential, RunError> {
    let program = exec.command.as_deref().ok_or(AuthError::MissingCommand)?;
    let cluster = if exec.provide_cluster_info {
        Some(
            exec.cluster
                .as_ref()
                .ok_or(AuthError::ExecMissingClusterInfo)?,
        )
    } else {
        None
    };
    let info = serde_json::to_string(&ExecInfo {
        kind: "ExecCredential",
        api_version: exec.api_version.as_deref(),
        spec: ExecInfoSpec {
            interactive: exec.interactive_mode != Some(ExecInteractiveMode::Never),
            cluster,
        },
    })
    .map_err(AuthError::AuthExecSerialize)?;

    let mut command = Command::new(program);
    command.args(exec.args.iter().flatten());
    for entry in exec.env.iter().flatten() {
        if let (Some(name), Some(value)) = (entry.get("name"), entry.get("value")) {
            command.env(name, value);
        }
    }
    command.env("KUBERNETES_EXEC_INFO", info);
    for name in exec.drop_env.iter().flatten() {
        command.env_remove(name);
    }
    configure_auth_plugin(&mut command);

    let started = Instant::now();
    let mut child = command.spawn().map_err(AuthError::AuthExecStart)?;
    let prompt = ShownPrompt::new(sink);
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    // stdout is drained alongside, or a plugin that fills the pipe would never end.
    let run = async {
        let stdout = async {
            let mut text = Vec::new();
            if let Some(mut stdout) = stdout {
                let _ = stdout.read_to_end(&mut text).await;
            }
            text
        };
        let stderr = async {
            match stderr {
                Some(stderr) => read_stderr(stderr, |shown| prompt.show(shown)).await,
                None => Vec::new(),
            }
        };
        tokio::join!(stdout, stderr, child.wait())
    };
    tokio::pin!(run);
    let mut limit = limits.run;
    // Dropping `run` drops the child, which `kill_on_drop` ends.
    let (stdout, stderr, status) = loop {
        match tokio::time::timeout_at(started + limit, &mut run).await {
            Ok(done) => break done,
            Err(_) if prompt.prompted() && limit < limits.sign_in => limit = limits.sign_in,
            Err(_) => {
                return Err(RunError::TimedOut {
                    after: limit,
                    prompted: prompt.prompted(),
                })
            }
        }
    };
    let status = status.map_err(AuthError::AuthExecStart)?;
    if !status.success() {
        // A plugin can print a credential before it fails, and nothing reads it here.
        return Err(AuthError::AuthExecRun {
            cmd: format!("{program:?}"),
            out: Box::new(Output {
                status,
                stdout: Vec::new(),
                stderr: prompt.without_code(stderr),
            }),
        }
        .into());
    }
    // YAML is a superset of JSON, and some plugins print YAML, which `kube` accepts too.
    let credential: ExecCredential = serde_saphyr::from_slice(&stdout)
        .map_err(|e| RunError::Auth(AuthError::AuthExecParse(Box::new(e))))?;
    let status = credential.status.ok_or(AuthError::ExecPluginFailed)?;
    let expires = status
        .expiration_timestamp
        .map(|text| text.parse::<Timestamp>())
        .transpose()
        .map_err(AuthError::MalformedTokenExpirationDate)?;
    if let (Some(certificate), Some(key)) = (status.client_certificate_data, status.client_key_data)
    {
        return Ok(Credential::Certificate {
            certificate,
            key: Secret::new(key),
            expires,
        });
    }
    Ok(match status.token {
        Some(token) => Credential::Token {
            token: Secret::new(token),
            expires,
        },
        None => Credential::None,
    })
}

/// The plugin `kube` would run for `auth_info`, taken out of it. `kube` uses an auth
/// provider, a user name with a password, a token or a token file first, and then never
/// gets as far as `exec`.
fn take_plugin(auth_info: &mut AuthInfo) -> Option<ExecConfig> {
    let earlier = auth_info.auth_provider.is_some()
        || (auth_info.username.is_some() && auth_info.password.is_some())
        || auth_info.token.is_some()
        || auth_info.token_file.is_some();
    if earlier {
        return None;
    }
    auth_info.exec.take()
}

/// How the client authenticates once `take_over` ran the plugin.
pub(crate) enum TakeOver {
    /// There is no plugin to run, or it gave no credential.
    NotUsed,
    /// Each request needs the plugin's token, through `ExecAuthLayer`.
    Token(Arc<ExecAuth>),
    /// The plugin gave a client certificate. It is now in the config for TLS, and the client
    /// is valid until it expires.
    Certificate { valid_until: Option<Timestamp> },
}

/// Takes the exec plugin out of `config`, so that `kube` never runs it, and runs it once
/// within `first`. Each later run, for a new token, gets `later`. Every run's prompt goes to
/// `sink`.
pub(crate) async fn take_over(
    config: &mut Config,
    first: Limits,
    later: Limits,
    sink: PromptSink,
) -> Result<TakeOver, RunError> {
    let Some(exec) = take_plugin(&mut config.auth_info) else {
        return Ok(TakeOver::NotUsed);
    };
    Ok(match run_plugin(&exec, first, &sink).await? {
        Credential::Token { token, expires } => {
            let exec = Arc::new(exec);
            let runner: Runner = Box::new(move || {
                let (exec, sink) = (exec.clone(), sink.clone());
                Box::pin(async move {
                    run_plugin(&exec, later, &sink)
                        .await
                        .map_err(RunError::into_auth)
                })
            });
            TakeOver::Token(Arc::new(ExecAuth::new(runner, token, expires)))
        }
        Credential::Certificate {
            certificate,
            key,
            expires,
        } => {
            set_identity(&mut config.auth_info, &certificate, &key);
            TakeOver::Certificate {
                valid_until: expires,
            }
        }
        Credential::None => TakeOver::NotUsed,
    })
}

/// The plugin's client certificate and key as the kubeconfig's own `-data` fields, which hold
/// base64. Each ends with a line break, as on `kube`'s own exec path, which joins the two.
fn set_identity(auth_info: &mut AuthInfo, certificate: &str, key: &Secret) {
    let encode = |pem: &str| {
        let pem = if pem.ends_with('\n') {
            pem.to_owned()
        } else {
            format!("{pem}\n")
        };
        base64::engine::general_purpose::STANDARD.encode(pem)
    };
    auth_info.client_certificate_data = Some(encode(certificate));
    auth_info.client_key_data = Some(encode(key.expose()).into());
}

/// A failure kept for the requests after it, since `AuthError` cannot be cloned.
#[derive(Clone)]
enum Remembered {
    Exit {
        cmd: String,
        status: ExitStatus,
        stderr: Vec<u8>,
    },
    Other(String),
}

impl Remembered {
    fn of(err: &AuthError) -> Self {
        match err {
            AuthError::AuthExecRun { cmd, out } => Self::Exit {
                cmd: cmd.clone(),
                status: out.status,
                stderr: out.stderr.clone(),
            },
            other => Self::Other(auth_error_text(other)),
        }
    }

    fn error(&self) -> AuthError {
        match self {
            Self::Exit {
                cmd,
                status,
                stderr,
            } => AuthError::AuthExecRun {
                cmd: cmd.clone(),
                out: Box::new(Output {
                    status: *status,
                    stdout: Vec::new(),
                    stderr: stderr.clone(),
                }),
            },
            Self::Other(text) => AuthError::AuthExec(text.clone()),
        }
    }
}

struct TokenState {
    token: Secret,
    expires: Option<Timestamp>,
    failure: Option<Remembered>,
    /// The refresh in progress, which requests wait for instead of starting another.
    running: Option<AbortHandle>,
}

/// The plugin's current token, and how to ask for the next one.
pub(crate) struct ExecAuth {
    run: Runner,
    state: std::sync::Mutex<TokenState>,
    /// Counts the refreshes that ended, for the requests that wait for one.
    finished: watch::Sender<u64>,
    /// What stopped the plugin, worded for people.
    failed: watch::Sender<Option<String>>,
}

impl ExecAuth {
    fn new(run: Runner, token: Secret, expires: Option<Timestamp>) -> Self {
        Self {
            run,
            state: std::sync::Mutex::new(TokenState {
                token,
                expires,
                failure: None,
                running: None,
            }),
            finished: watch::Sender::new(0),
            failed: watch::Sender::new(None),
        }
    }

    fn lock(&self) -> MutexGuard<'_, TokenState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The `Authorization` header. When the token is about to expire, after the refresh that
    /// is running, or one started for it. After a failed run, the same failure without
    /// running the plugin again.
    async fn header(self: &Arc<Self>) -> Result<HeaderValue, AuthError> {
        let mut finished = {
            let mut state = self.lock();
            if let Some(failure) = &state.failure {
                return Err(failure.error());
            }
            let expiring = state
                .expires
                .is_some_and(|expires| Timestamp::now() + REFRESH_AHEAD >= expires);
            if !expiring {
                return bearer(&state.token);
            }
            if state.running.is_none() {
                let auth = Arc::clone(self);
                let refresh = tokio::spawn(async move {
                    let result = (auth.run)().await;
                    auth.finish(result);
                });
                state.running = Some(refresh.abort_handle());
            }
            // Under the lock, so the refresh cannot end unseen.
            self.finished.subscribe()
        };
        // `self` holds the sender, so this ends when the refresh does.
        let _ = finished.changed().await;
        // The token the refresh gave, even if it expires soon too: asking again here would
        // run the plugin over and over for this one request.
        let state = self.lock();
        match &state.failure {
            Some(failure) => Err(failure.error()),
            None => bearer(&state.token),
        }
    }

    fn finish(&self, result: Result<Credential, AuthError>) {
        let mut state = self.lock();
        state.running = None;
        match result {
            Ok(Credential::Token { token, expires }) => {
                state.token = token;
                state.expires = expires;
            }
            Ok(_) => self.fail(&mut state, &AuthError::UnrefreshableTokenResponse),
            Err(err) => self.fail(&mut state, &err),
        }
        self.finished.send_modify(|count| *count += 1);
    }

    fn fail(&self, state: &mut TokenState, err: &AuthError) {
        state.failure = Some(Remembered::of(err));
        self.failed.send_replace(Some(auth_error_text(err)));
    }

    /// The connection ended: stops a refresh in progress, and the plugin never runs again
    /// for a copy of the client that is still in use.
    pub(crate) fn stop(&self) {
        let mut state = self.lock();
        if let Some(refresh) = state.running.take() {
            refresh.abort();
        }
        if state.failure.is_none() {
            state.failure = Some(Remembered::Other("the cluster disconnected".to_owned()));
        }
        self.finished.send_modify(|count| *count += 1);
    }

    /// Waits until a run fails, and says why.
    pub(crate) async fn failure(&self) -> String {
        let mut failed = self.failed.subscribe();
        // `self` holds the sender, so it cannot be dropped while this waits.
        let _ = failed.wait_for(Option::is_some).await;
        let text = failed.borrow().clone();
        text.unwrap_or_default()
    }
}

fn bearer(token: &Secret) -> Result<HeaderValue, AuthError> {
    let mut value = HeaderValue::try_from(format!("Bearer {}", token.expose()))
        .map_err(AuthError::InvalidBearerToken)?;
    value.set_sensitive(true);
    Ok(value)
}

/// Adds the plugin's token to every request of the client.
#[derive(Clone)]
pub(crate) struct ExecAuthLayer(pub(crate) Arc<ExecAuth>);

impl<S> tower_layer::Layer<S> for ExecAuthLayer {
    type Service = ExecAuthService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        ExecAuthService {
            inner: Arc::new(Mutex::new(inner)),
            auth: self.0.clone(),
        }
    }
}

/// `kube`'s own stack cannot be cloned into each request, so the requests share it behind a
/// lock. The lock is held while a request is handed over, not while it is answered.
pub(crate) struct ExecAuthService<S> {
    inner: Arc<Mutex<S>>,
    auth: Arc<ExecAuth>,
}

impl<S, B> tower_service::Service<Request<B>> for ExecAuthService<S>
where
    S: tower_service::Service<Request<B>, Error = BoxError> + Send + 'static,
    S::Future: Send + 'static,
    B: Send + 'static,
{
    type Response = S::Response;
    type Error = BoxError;
    type Future = BoxFuture<Result<S::Response, BoxError>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        // The stack's own readiness is awaited for each request, under the lock.
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, mut request: Request<B>) -> Self::Future {
        let inner = self.inner.clone();
        let auth = self.auth.clone();
        Box::pin(async move {
            let header = auth.header().await?;
            request.headers_mut().insert(AUTHORIZATION, header);
            let response = {
                let mut inner = inner.lock().await;
                std::future::poll_fn(|cx| inner.poll_ready(cx)).await?;
                inner.call(request)
            };
            response.await
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// A runner that counts its runs, takes `delay`, and gives `outcome`.
    fn counting(
        runs: &Arc<AtomicUsize>,
        delay: Duration,
        outcome: fn() -> Result<Credential, AuthError>,
    ) -> Runner {
        let runs = runs.clone();
        Box::new(move || {
            let runs = runs.clone();
            Box::pin(async move {
                runs.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(delay).await;
                outcome()
            })
        })
    }

    fn fresh() -> Result<Credential, AuthError> {
        Ok(Credential::Token {
            token: Secret::new("fresh"),
            expires: Some(Timestamp::now() + SignedDuration::from_hours(1)),
        })
    }

    /// Exit status 255, as `aws` ends with.
    #[cfg(unix)]
    fn status_255() -> ExitStatus {
        use std::os::unix::process::ExitStatusExt;
        ExitStatus::from_raw(255 << 8)
    }

    /// Exit status 255, as `aws` ends with.
    #[cfg(windows)]
    fn status_255() -> ExitStatus {
        use std::os::windows::process::ExitStatusExt;
        ExitStatus::from_raw(255)
    }

    fn expired_sso() -> Result<Credential, AuthError> {
        Err(AuthError::AuthExecRun {
            cmd: "\"/usr/local/bin/aws\"".to_owned(),
            out: Box::new(Output {
                status: status_255(),
                stdout: Vec::new(),
                stderr: b"Error when retrieving token from sso: Token has expired".to_vec(),
            }),
        })
    }

    fn auth(runner: Runner, expires: Option<Timestamp>) -> Arc<ExecAuth> {
        Arc::new(ExecAuth::new(runner, Secret::new("first"), expires))
    }

    fn expired() -> Option<Timestamp> {
        Some(Timestamp::now() - SignedDuration::from_secs(1))
    }

    async fn headers(auth: &Arc<ExecAuth>, count: usize) -> Vec<Result<HeaderValue, AuthError>> {
        let calls = (0..count).map(|_| {
            let auth = auth.clone();
            tokio::spawn(async move { auth.header().await })
        });
        futures::future::join_all(calls)
            .await
            .into_iter()
            .map(Result::unwrap)
            .collect()
    }

    #[tokio::test]
    async fn a_valid_token_is_used_without_running_the_plugin() {
        let runs = Arc::new(AtomicUsize::new(0));
        let in_an_hour = Some(Timestamp::now() + SignedDuration::from_hours(1));
        let auth = auth(counting(&runs, Duration::ZERO, fresh), in_an_hour);

        let header = auth.header().await.unwrap();

        assert_eq!(header, "Bearer first");
        assert!(header.is_sensitive());
        assert_eq!(runs.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_token_without_expiry_is_never_asked_for_again() {
        let runs = Arc::new(AtomicUsize::new(0));
        let auth = auth(counting(&runs, Duration::ZERO, fresh), None);

        headers(&auth, 3).await;

        assert_eq!(runs.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn requests_waiting_for_a_new_token_share_one_run() {
        let runs = Arc::new(AtomicUsize::new(0));
        let auth = auth(counting(&runs, Duration::from_millis(50), fresh), expired());

        let headers = headers(&auth, 8).await;

        assert_eq!(runs.load(Ordering::SeqCst), 1);
        for header in headers {
            assert_eq!(header.unwrap(), "Bearer fresh");
        }
    }

    #[tokio::test]
    async fn a_request_that_stops_waiting_leaves_the_run_to_the_next_one() {
        let runs = Arc::new(AtomicUsize::new(0));
        let auth = auth(
            counting(&runs, Duration::from_millis(200), fresh),
            expired(),
        );

        let lapsed = tokio::time::timeout(Duration::from_millis(20), auth.header()).await;
        let header = auth.header().await.unwrap();

        assert!(lapsed.is_err(), "the run took 200 ms");
        assert_eq!(header, "Bearer fresh");
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_token_that_comes_back_about_to_expire_is_used_once_per_request() {
        let runs = Arc::new(AtomicUsize::new(0));
        let auth = auth(
            counting(&runs, Duration::ZERO, || {
                Ok(Credential::Token {
                    token: Secret::new("short"),
                    expires: Some(Timestamp::now() + SignedDuration::from_secs(5)),
                })
            }),
            expired(),
        );

        let header = auth.header().await.unwrap();

        assert_eq!(header, "Bearer short");
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn stopping_ends_the_run_and_the_requests_that_wait_for_it() {
        let runs = Arc::new(AtomicUsize::new(0));
        let auth = auth(counting(&runs, Duration::from_secs(60), fresh), expired());
        let waiting = {
            let auth = auth.clone();
            tokio::spawn(async move { auth.header().await })
        };
        while runs.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }

        auth.stop();

        let waited = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("the waiting request was not let go")
            .unwrap();
        assert!(waited.is_err());
        assert!(auth.header().await.is_err());
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        // A stop is not a failure of the plugin, so the cluster is not told to sign in.
        assert!(auth.failed.borrow().is_none());
    }

    #[tokio::test]
    async fn a_failed_run_is_never_repeated_for_waiting_or_later_requests() {
        let runs = Arc::new(AtomicUsize::new(0));
        let auth = auth(
            counting(&runs, Duration::from_millis(50), expired_sso),
            expired(),
        );

        let waiting = headers(&auth, 8).await;
        let later = headers(&auth, 3).await;

        assert_eq!(runs.load(Ordering::SeqCst), 1);
        for result in waiting.into_iter().chain(later) {
            let err = result.unwrap_err();
            let text = auth_error_text(&err);
            assert!(text.contains("auth plugin \"aws\" failed"), "{text}");
            assert!(text.contains("Token has expired"), "{text}");
        }
    }

    #[tokio::test]
    async fn a_failure_is_announced_with_the_plugins_reason() {
        let runs = Arc::new(AtomicUsize::new(0));
        let auth = auth(counting(&runs, Duration::ZERO, expired_sso), expired());
        let waiting = {
            let auth = auth.clone();
            tokio::spawn(async move { auth.failure().await })
        };

        let _ = auth.header().await;

        let text = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .unwrap()
            .unwrap();
        assert!(
            text.contains("auth plugin \"aws\" failed with status 255"),
            "{text}"
        );
        assert!(text.contains("Token has expired"), "{text}");
        // Asked again later, it says the same at once.
        assert_eq!(auth.failure().await, text);
    }

    #[tokio::test]
    async fn a_run_that_gives_no_token_stops_the_plugin_too() {
        let runs = Arc::new(AtomicUsize::new(0));
        let auth = auth(
            counting(&runs, Duration::ZERO, || Ok(Credential::None)),
            expired(),
        );

        let first = auth.header().await;
        let second = auth.header().await;

        assert!(first.is_err());
        assert!(second.is_err());
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    /// The stack under the layer: counts the requests that reach it and keeps their header.
    #[derive(Default)]
    struct Recorder {
        seen: Arc<std::sync::Mutex<Vec<Option<HeaderValue>>>>,
    }

    impl tower_service::Service<Request<()>> for Recorder {
        type Response = ();
        type Error = BoxError;
        type Future = BoxFuture<Result<(), BoxError>>;

        fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
            Poll::Ready(Ok(()))
        }

        fn call(&mut self, request: Request<()>) -> Self::Future {
            let header = request.headers().get(AUTHORIZATION).cloned();
            self.seen.lock().unwrap().push(header);
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn the_layer_adds_the_token_and_stops_requests_after_a_failure() {
        use tower_layer::Layer as _;
        use tower_service::Service as _;
        let recorder = Recorder::default();
        let seen = recorder.seen.clone();
        let runs = Arc::new(AtomicUsize::new(0));
        let in_an_hour = Some(Timestamp::now() + SignedDuration::from_hours(1));
        let good = auth(counting(&runs, Duration::ZERO, fresh), in_an_hour);
        let mut service = ExecAuthLayer(good).layer(recorder);

        service.call(Request::new(())).await.unwrap();

        assert_eq!(
            *seen.lock().unwrap(),
            vec![Some(HeaderValue::from_static("Bearer first"))]
        );

        let recorder = Recorder::default();
        let seen = recorder.seen.clone();
        let failing = auth(counting(&runs, Duration::ZERO, expired_sso), expired());
        let mut service = ExecAuthLayer(failing).layer(recorder);

        let err = service.call(Request::new(())).await.unwrap_err();

        assert!(err.downcast_ref::<AuthError>().is_some(), "{err}");
        assert!(seen.lock().unwrap().is_empty());
    }

    fn user(yaml: &str) -> AuthInfo {
        serde_yaml_ng::from_str(yaml).unwrap()
    }

    const EXEC: &str = "exec: { apiVersion: client.authentication.k8s.io/v1, command: aws }";

    #[test]
    fn the_plugin_is_taken_only_where_kube_would_run_it() {
        let mut only_exec = user(EXEC);
        assert!(take_plugin(&mut only_exec).is_some());
        assert!(only_exec.exec.is_none(), "kube would still run it");

        let mut user_name_only = user(&format!("{{ username: me, {EXEC} }}"));
        assert!(take_plugin(&mut user_name_only).is_some());

        for earlier in [
            "token: abc",
            "tokenFile: /tmp/token",
            "username: me, password: secret",
            "auth-provider: { name: oidc, config: {} }",
        ] {
            let mut info = user(&format!("{{ {earlier}, {EXEC} }}"));
            assert!(take_plugin(&mut info).is_none(), "{earlier}");
            assert!(info.exec.is_some(), "{earlier}");
        }
    }

    #[test]
    fn a_client_certificate_becomes_base64_pem_ending_in_a_line_break() {
        let mut info = user(EXEC);
        let decode = |text: &str| {
            String::from_utf8(
                base64::engine::general_purpose::STANDARD
                    .decode(text)
                    .unwrap(),
            )
            .unwrap()
        };

        set_identity(
            &mut info,
            "-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----",
            &Secret::new("-----BEGIN PRIVATE KEY-----\nBB==\n-----END PRIVATE KEY-----\n"),
        );

        assert_eq!(
            decode(info.client_certificate_data.as_deref().unwrap()),
            "-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----\n"
        );
        let serialized = serde_json::to_value(&info).unwrap();
        assert_eq!(
            decode(serialized["client-key-data"].as_str().unwrap()),
            "-----BEGIN PRIVATE KEY-----\nBB==\n-----END PRIVATE KEY-----\n"
        );
    }
}

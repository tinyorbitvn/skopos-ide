//! The connect sequence: from a catalog entry to a client and a `ClusterInfo`.

use std::collections::BTreeMap;
use std::path::Path;
#[cfg(feature = "desktop")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use k8s_openapi::api::authorization::v1::{
    ResourceAttributes, SelfSubjectAccessReview, SelfSubjectAccessReviewSpec,
};
use k8s_openapi::api::core::v1::{Namespace, Node};
#[cfg(feature = "desktop")]
use k8s_openapi::jiff::Timestamp;
use kube::api::{ListParams, PostParams};
use kube::client::{AuthError, ClientBuilder};
use kube::config::{KubeConfigOptions, Kubeconfig, KubeconfigError};
use kube::{Api, Client, Config, Discovery};
use tokio::time::{timeout, timeout_at, Instant};

use super::distribution::detect_distribution;
#[cfg(feature = "desktop")]
use super::exec_auth::{self, ExecAuth, ExecAuthLayer, Limits, RunError, TakeOver};
use super::exec_command::{build_refusal, exec_command};
use super::identity::ClientIdentity;
use super::manager::{ClusterHandle, LogLevel};
use super::sign_in::PromptSink;
#[cfg(feature = "desktop")]
use super::sign_in::SignInPrompt;
use super::state::{ClusterInfo, FailureKind};
use crate::auth_providers::TokenLayer;
use crate::catalog::source::SourceCluster;
use crate::error::{
    auth_error_text, error_chain, find_auth_error, friendly_transport_message, sanitize_text,
    CoreResult, ErrorCode, IpcError,
};
use crate::kubeconfig::{extract_context, ContextEntry};
use crate::prefs::ClusterSettings;
use crate::tunnels::no_proxy::env_proxy;

/// Spec F3 only bounds `GET /version`, but a server that stalls afterwards must
/// not leave the cluster connecting forever. This is roomy, because discovery
/// on an old server takes one request per API group.
const LATER_STEP_LIMIT: Duration = Duration::from_secs(60);
const NODE_LIST_LIMIT: u32 = 50;

#[derive(Debug, Clone)]
pub struct ConnectTimeouts {
    pub version: Duration,
    /// Plugins can prompt in a browser.
    pub version_exec: Duration,
    /// For an exec plugin run that shows a sign-in prompt, such as a device code, which
    /// waits for the person (`exec_auth`).
    pub sign_in: Duration,
}

impl Default for ConnectTimeouts {
    fn default() -> Self {
        Self {
            version: Duration::from_secs(15),
            version_exec: Duration::from_secs(120),
            sign_in: Duration::from_secs(15 * 60),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Failure {
    pub(crate) kind: FailureKind,
    pub(crate) message: String,
    /// The sanitized original text when `message` was reworded; it goes to the log.
    pub(crate) detail: Option<String>,
}

impl Failure {
    pub(crate) fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: sanitize_text(&message.into()),
            detail: None,
        }
    }

    /// A transport failure: people get plain wording, the log keeps the original.
    fn transport(message: String) -> Self {
        match friendly_transport_message(&message) {
            Some(friendly) => Self {
                kind: FailureKind::Unreachable,
                message: friendly,
                detail: Some(sanitize_text(&message)),
            },
            None => Self::new(FailureKind::Unreachable, message),
        }
    }

    fn config(message: impl Into<String>) -> Self {
        Self::new(FailureKind::ConfigInvalid, message)
    }
}

pub(crate) struct Established {
    pub(crate) client: Client,
    /// The exec plugin the client runs for its tokens, if any. Once it fails, the manager
    /// ends the connection.
    #[cfg(feature = "desktop")]
    pub(crate) exec_auth: Option<Arc<ExecAuth>>,
    pub(crate) discovery: Arc<Discovery>,
    pub(crate) info: ClusterInfo,
    /// The kubeconfig's server URL for the context.
    pub(crate) server: Option<String>,
    pub(crate) proxy_origin: ProxyOrigin,
}

/// Where the `proxy-url` of `{id}.yaml` came from (tunnels spec §5.7).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum ProxyOrigin {
    /// The source kubeconfig's own, or none.
    #[default]
    Source,
    /// The tunnel's gateway URL, written over the source's own value, which exports put back.
    Tunnel { source_proxy_url: Option<String> },
}

/// The context's kubeconfig as the source file has it, and what `{id}.yaml` holds instead.
pub(crate) struct Prepared {
    pub(crate) source: Kubeconfig,
    pub(crate) proxy_origin: ProxyOrigin,
}

/// Writes the per-context kubeconfig to `dest` and reads it back. With a tunnel, `proxy` is
/// the gateway URL, which the file gets as its cluster's `proxy-url` (spec §5.7).
pub(crate) fn prepare_kubeconfig(
    entry: &ContextEntry,
    dest: &Path,
    proxy: Option<&str>,
) -> Result<Prepared, Failure> {
    extract_context(Path::new(&entry.source_path), &entry.context_name, dest).map_err(|e| {
        let kind = match e.code {
            ErrorCode::InvalidInput | ErrorCode::NotFound => FailureKind::ConfigInvalid,
            _ => FailureKind::Other,
        };
        let message = match e.code {
            ErrorCode::InvalidInput => e.message,
            _ => format!(
                "cannot prepare a kubeconfig from {}: {}",
                entry.source_path, e.message
            ),
        };
        Failure::new(kind, message)
    })?;
    let source = Kubeconfig::read_from(dest).map_err(|e| config_failure(&entry.source_path, &e))?;
    let Some(proxy) = proxy else {
        return Ok(Prepared {
            source,
            proxy_origin: ProxyOrigin::Source,
        });
    };
    write_proxy_url(dest, proxy).map_err(|e| {
        Failure::new(
            FailureKind::Other,
            format!(
                "cannot prepare a kubeconfig from {}: {}",
                entry.source_path, e.message
            ),
        )
    })?;
    let source_proxy_url = source
        .clusters
        .first()
        .and_then(|named| named.cluster.as_ref())
        .and_then(|cluster| cluster.proxy_url.clone());
    Ok(Prepared {
        source,
        proxy_origin: ProxyOrigin::Tunnel { source_proxy_url },
    })
}

/// Writes `{id}.yaml` for a list's cluster (`catalog::source`): its server, CA and proxy, and
/// a user with no credentials, since the token comes from the source on each request. Reads
/// it back as `prepare_kubeconfig` does.
pub(crate) fn prepare_source_kubeconfig(
    cluster: &SourceCluster,
    dest: &Path,
) -> Result<Prepared, Failure> {
    use base64::Engine as _;
    let mut details = serde_json::Map::new();
    details.insert("server".to_owned(), cluster.server.clone().into());
    if let Some(ca) = &cluster.ca_pem {
        details.insert(
            "certificate-authority-data".to_owned(),
            base64::engine::general_purpose::STANDARD.encode(ca).into(),
        );
    }
    if let Some(proxy) = &cluster.proxy_url {
        details.insert("proxy-url".to_owned(), proxy.clone().into());
    }
    let kubeconfig = serde_json::json!({
        "apiVersion": "v1",
        "kind": "Config",
        "clusters": [{ "name": cluster.id, "cluster": details }],
        "users": [{ "name": cluster.id, "user": {} }],
        "contexts": [{
            "name": cluster.name,
            "context": { "cluster": cluster.id, "user": cluster.id },
        }],
        "current-context": cluster.name,
    });
    let cannot = |message: String| {
        Failure::new(
            FailureKind::Other,
            format!(
                "cannot prepare a kubeconfig for {}: {message}",
                cluster.name
            ),
        )
    };
    let bytes = serde_json::to_vec_pretty(&kubeconfig).map_err(|e| cannot(e.to_string()))?;
    crate::kubeconfig::write_private(dest, &bytes).map_err(|e| cannot(e.message))?;
    let source = Kubeconfig::read_from(dest).map_err(|e| config_failure(&cluster.name, &e))?;
    Ok(Prepared {
        source,
        proxy_origin: ProxyOrigin::Source,
    })
}

/// The kubeconfig with every cluster's `proxy-url` set to `proxy`.
pub(crate) fn with_proxy_url(kubeconfig: &Kubeconfig, proxy: &str) -> Kubeconfig {
    let mut copy = kubeconfig.clone();
    for named in &mut copy.clusters {
        if let Some(cluster) = named.cluster.as_mut() {
            cluster.proxy_url = Some(proxy.to_owned());
        }
    }
    copy
}

/// Sets the `proxy-url` of every cluster of the private kubeconfig at `path`. Errors never
/// quote the file.
pub(crate) fn write_proxy_url(path: &Path, proxy: &str) -> CoreResult<()> {
    use serde_yaml_ng::Value;
    let text = std::fs::read_to_string(path)?;
    let mut doc: Value = serde_yaml_ng::from_str(&text)
        .map_err(|_| IpcError::new(ErrorCode::InvalidInput, "the kubeconfig is not valid YAML"))?;
    if let Some(clusters) = doc.get_mut("clusters").and_then(Value::as_sequence_mut) {
        for item in clusters {
            if let Some(Value::Mapping(cluster)) = item.get_mut("cluster") {
                cluster.insert(Value::from("proxy-url"), Value::from(proxy));
            }
        }
    }
    let text = serde_yaml_ng::to_string(&doc).map_err(|e| {
        IpcError::new(
            ErrorCode::Internal,
            format!("cannot write the kubeconfig: {e}"),
        )
    })?;
    crate::kubeconfig::write_private(path, text.as_bytes())
}

fn config_failure(source: &str, err: &KubeconfigError) -> Failure {
    match err {
        // The parser's text can quote the file, and so a credential.
        KubeconfigError::Parse(_) => Failure::config(format!(
            "{source} has a field of an unexpected type or format"
        )),
        _ => Failure::config(format!("{source}: {err}")),
    }
}

fn timed_out(what: &str, limit: Duration) -> Failure {
    Failure::new(
        FailureKind::Unreachable,
        format!("{what} timed out after {limit:?}"),
    )
}

/// Turns errors into `Failure`s, naming the context's exec plugin where it matters.
struct Classifier {
    exec_command: Option<String>,
}

impl Classifier {
    fn plugin_name(&self) -> String {
        match &self.exec_command {
            Some(command) => format!("exec plugin \"{command}\""),
            None => "the exec plugin".to_owned(),
        }
    }

    fn classify(&self, err: &kube::Error) -> Failure {
        if let Some(auth) = find_auth_error(err) {
            return self.classify_auth(auth);
        }
        match err {
            kube::Error::Api(status) => {
                let kind = match status.code {
                    401 => FailureKind::Unauthorized,
                    403 => FailureKind::Forbidden,
                    408 | 429 | 502 | 503 | 504 => FailureKind::Unreachable,
                    _ => FailureKind::Other,
                };
                let message = if status.message.is_empty() {
                    status.reason.clone()
                } else {
                    status.message.clone()
                };
                Failure::new(kind, message)
            }
            kube::Error::Service(_) | kube::Error::HyperError(_) | kube::Error::HttpError(_) => {
                Failure::transport(error_chain(err))
            }
            kube::Error::ProxyProtocolUnsupported { proxy_url } => Failure::config(format!(
                "the proxy URL uses an unsupported protocol: {}",
                proxy_url.scheme_str().unwrap_or("none")
            )),
            kube::Error::ProxyProtocolDisabled { .. }
            | kube::Error::RustlsTls(_)
            | kube::Error::TlsRequired
            | kube::Error::InferKubeconfig(_) => Failure::config(error_chain(err)),
            _ => Failure::new(FailureKind::Other, error_chain(err)),
        }
    }

    fn classify_auth(&self, err: &AuthError) -> Failure {
        // The plugin ran and failed. With an SSO-based plugin, its sign-in has expired.
        if matches!(err, AuthError::AuthExecRun { .. }) {
            return Failure::new(FailureKind::SignInRequired, auth_error_text(err));
        }
        if let Some(detail) = exec_failure_detail(err) {
            let name = self.plugin_name();
            return Failure::new(FailureKind::Other, format!("{name} {detail}"));
        }
        let kind = match err {
            AuthError::InvalidBasicAuth(_)
            | AuthError::InvalidBearerToken(_)
            | AuthError::ReadTokenFile(..) => FailureKind::ConfigInvalid,
            _ => FailureKind::Unauthorized,
        };
        Failure::new(kind, err.to_string())
    }
}

/// What went wrong on the exec path, other than the plugin failing, which
/// `auth_error_text` covers. It is written here and not taken from `AuthError`'s
/// text, which can quote the plugin's stdout, where the credential is.
fn exec_failure_detail(err: &AuthError) -> Option<String> {
    Some(match err {
        AuthError::AuthExecStart(source) => format!("could not start: {source}"),
        AuthError::AuthExecParse(_) | AuthError::AuthExecSerialize(_) => {
            "printed something other than an ExecCredential".to_owned()
        }
        AuthError::ExecPluginFailed => "returned no status".to_owned(),
        AuthError::MalformedTokenExpirationDate(_) => {
            "returned a malformed token expiration date".to_owned()
        }
        AuthError::MissingCommand | AuthError::ExecMissingClusterInfo | AuthError::AuthExec(_) => {
            format!("failed: {err}")
        }
        _ => return None,
    })
}

/// The allowance for the tunnel probe, the client build and `GET /version` together, because
/// `kube` runs an exec plugin while building the client.
pub(crate) fn connect_limit(entry: &ContextEntry, timeouts: &ConnectTimeouts) -> Duration {
    if entry.uses_exec {
        timeouts.version_exec
    } else {
        timeouts.version
    }
}

/// Everything after `prepare_kubeconfig`. `deadline` is the connect deadline, set before the
/// tunnel probe. An exec plugin's sign-in prompt goes to `sign_in`. The caller races this
/// against cancellation.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn establish(
    handle: &ClusterHandle,
    kubeconfig: Kubeconfig,
    entry: &ContextEntry,
    settings: &ClusterSettings,
    timeouts: &ConnectTimeouts,
    proxy: Option<&str>,
    identity: Option<&ClientIdentity>,
    mut deadline: Instant,
    sign_in: PromptSink,
) -> Result<Established, Failure> {
    let classifier = Classifier {
        exec_command: exec_command(&kubeconfig).map(|command| command.command),
    };
    let limit = connect_limit(entry, timeouts);

    let built = build_client(
        handle,
        kubeconfig,
        entry,
        &classifier,
        &mut deadline,
        timeouts,
        proxy,
        identity,
        sign_in,
    )
    .await?;
    let client = built.client;

    handle.log(LogLevel::Info, "checking version");
    let version = timeout_at(deadline, client.apiserver_version())
        .await
        .map_err(|_| timed_out("GET /version", limit))?
        .map_err(|e| classifier.classify(&e))?;

    handle.log(LogLevel::Info, "running discovery");
    let discovery = timeout(LATER_STEP_LIMIT, run_discovery(handle, client.clone()))
        .await
        .map_err(|_| timed_out("discovery", LATER_STEP_LIMIT))?
        .map_err(|e| classifier.classify(&e))?;

    handle.log(LogLevel::Info, "listing namespaces");
    let (namespaces, namespaces_restricted) =
        list_namespaces(handle, &client, entry, settings, &classifier).await?;

    handle.log(LogLevel::Info, "checking access");
    let is_admin = check_admin(handle, &client).await;

    handle.log(LogLevel::Info, "collecting metadata");
    let nodes = collect_nodes(handle, &client).await;

    let api_groups: Vec<String> = discovery.groups().map(|g| g.name().to_owned()).collect();
    let info = ClusterInfo {
        distribution: detect_distribution(
            &version.git_version,
            &nodes.labels,
            &api_groups,
            &nodes.provider_ids,
        ),
        version: version.git_version,
        node_count: nodes.count,
        namespaces,
        namespaces_restricted,
        is_admin,
    };
    Ok(Established {
        client,
        #[cfg(feature = "desktop")]
        exec_auth: built.exec_auth,
        discovery: Arc::new(discovery),
        info,
        server: entry.server.clone(),
        proxy_origin: ProxyOrigin::Source,
    })
}

/// The client `build_client` made, and on the desktop the exec plugin it runs for tokens.
struct Built {
    client: Client,
    #[cfg(feature = "desktop")]
    exec_auth: Option<Arc<ExecAuth>>,
}

/// What the client adds to each request for its credentials, besides what `kube` takes from
/// the kubeconfig itself.
enum AuthLayer {
    None,
    /// The exec plugin's token (`exec_auth`).
    #[cfg(feature = "desktop")]
    Exec(ExecAuthLayer),
    /// A source's token (`auth_providers`).
    Token(TokenLayer),
}

/// Lets `exec_auth` run the kubeconfig's exec plugin instead of `kube`, and gives its token
/// source and the expiry of a client certificate it gave. Moves `deadline` on when the plugin
/// showed a sign-in prompt, because the time the person took is theirs, not the server's.
#[cfg(feature = "desktop")]
async fn take_exec_auth(
    config: &mut Config,
    classifier: &Classifier,
    deadline: &mut Instant,
    timeouts: &ConnectTimeouts,
    limit: Duration,
    sign_in: PromptSink,
) -> Result<(Option<Arc<ExecAuth>>, Option<Timestamp>), Failure> {
    // `kube` would run an exec plugin three times to build the client, with a console window
    // each time on Windows, and again for every request once it fails (`exec_auth`). The run
    // keeps its own time, because a sign-in prompt gives it longer.
    let started = Instant::now();
    let first = Limits {
        run: deadline.saturating_duration_since(started),
        sign_in: timeouts.sign_in,
    };
    let later = Limits {
        run: timeouts.version_exec,
        sign_in: timeouts.sign_in,
    };
    let prompted = Arc::new(AtomicBool::new(false));
    let sign_in: PromptSink = {
        let prompted = prompted.clone();
        Arc::new(move |prompt: Option<SignInPrompt>| {
            if prompt.is_some() {
                prompted.store(true, Ordering::Relaxed);
            }
            sign_in(prompt);
        })
    };
    let take_over = exec_auth::take_over(config, first, later, sign_in)
        .await
        .map_err(|e| match e {
            RunError::TimedOut {
                prompted: false, ..
            } => timed_out(&classifier.plugin_name(), limit),
            RunError::TimedOut {
                after,
                prompted: true,
            } => Failure::new(
                FailureKind::SignInRequired,
                format!(
                    "{} timed out after {after:?} waiting for the sign-in",
                    classifier.plugin_name()
                ),
            ),
            RunError::Auth(e) => classifier.classify_auth(&e),
        })?;
    if prompted.load(Ordering::Relaxed) {
        *deadline = Instant::now() + limit;
    }
    Ok(match take_over {
        TakeOver::NotUsed => (None, None),
        TakeOver::Token(auth) => (Some(auth), None),
        TakeOver::Certificate { valid_until } => (None, valid_until),
    })
}

/// Moves `deadline` on when the plugin showed a sign-in prompt, because the time the person
/// took is theirs, not the server's.
#[allow(clippy::too_many_arguments)]
async fn build_client(
    handle: &ClusterHandle,
    kubeconfig: Kubeconfig,
    entry: &ContextEntry,
    classifier: &Classifier,
    deadline: &mut Instant,
    timeouts: &ConnectTimeouts,
    proxy: Option<&str>,
    identity: Option<&ClientIdentity>,
    sign_in: PromptSink,
) -> Result<Built, Failure> {
    let limit = connect_limit(entry, timeouts);
    // Before `kube` reads the kubeconfig: it would run the program while loading it.
    if let Some(message) = build_refusal(&kubeconfig) {
        return Err(Failure::new(FailureKind::Other, message));
    }
    let options = KubeConfigOptions {
        context: Some(entry.context_name.clone()),
        ..Default::default()
    };
    let own_proxy = kubeconfig
        .clusters
        .first()
        .and_then(|named| named.cluster.as_ref())
        .and_then(|cluster| cluster.proxy_url.clone())
        .filter(|url| !url.trim().is_empty());
    let mut config = Config::from_custom_kubeconfig(kubeconfig, &options)
        .await
        .map_err(|e| config_failure(&entry.source_path, &e))?;
    if config.accept_invalid_certs {
        // Nothing else says so, and whoever answers at the address gets the credentials.
        handle.log(
            LogLevel::Warn,
            "the kubeconfig turns off TLS verification for this cluster \
             (insecure-skip-tls-verify), so the server's identity is not checked",
        );
    }
    // Chosen here, after `kube` read the kubeconfig: `kube` checks NO_PROXY against the
    // proxy's own address, which drops a gateway on 127.0.0.1 and keeps a proxy NO_PROXY
    // exempts the server from (tunnels spec §5.7, §5.8).
    let chosen = match (proxy, identity) {
        (Some(gateway), _) => Some(gateway.to_owned()),
        // A source's cluster dials only the proxy its entry gives, never one from the
        // server's environment (web spec §5.2 item 5).
        (None, Some(_)) => own_proxy,
        (None, None) => own_proxy.or_else(|| {
            entry
                .server
                .as_deref()
                .and_then(|server| env_proxy(server, |name| std::env::var(name).ok()))
        }),
    };
    config.proxy_url = chosen
        .map(|url| url.parse::<http::Uri>())
        .transpose()
        .map_err(|_| Failure::config("the proxy URL is not valid"))?;
    // A 429 is an answer to show, such as an eviction a disruption budget refuses.
    // The default retry would hold the user's action for minutes.
    config.default_retry = false;
    // `kube` sends these on every request of the client, watches and WebSocket upgrades
    // included (web spec §5.6).
    if let Some(impersonation) = identity.and_then(|identity| identity.impersonation.as_ref()) {
        impersonation.apply(&mut config);
    }
    #[cfg(feature = "desktop")]
    let (exec_auth, valid_until) =
        take_exec_auth(&mut config, classifier, deadline, timeouts, limit, sign_in).await?;
    // A build without `desktop` refused every exec plugin before this point.
    #[cfg(not(feature = "desktop"))]
    let valid_until = {
        drop(sign_in);
        None
    };
    #[cfg(feature = "desktop")]
    let auth_layer = exec_auth
        .clone()
        .map_or(AuthLayer::None, |auth| AuthLayer::Exec(ExecAuthLayer(auth)));
    #[cfg(not(feature = "desktop"))]
    let auth_layer = AuthLayer::None;
    let auth_layer = match identity {
        Some(identity) => AuthLayer::Token(
            timeout_at(*deadline, token_layer(identity))
                .await
                .map_err(|_| timed_out("getting a token", limit))??,
        ),
        None => auth_layer,
    };
    // Blocks for as long as an auth provider's command runs, and cannot be stopped once
    // started.
    let build = tokio::task::spawn_blocking(move || {
        let builder = ClientBuilder::try_from(config)?.with_valid_until(valid_until);
        Ok::<_, kube::Error>(match auth_layer {
            AuthLayer::None => builder.build(),
            #[cfg(feature = "desktop")]
            AuthLayer::Exec(layer) => builder.with_layer(&layer).build(),
            AuthLayer::Token(layer) => builder.with_layer(&layer).build(),
        })
    });
    let client = timeout_at(*deadline, build)
        .await
        .map_err(|_| {
            let what = match classifier.exec_command {
                Some(_) => classifier.plugin_name(),
                None => "building the client".to_owned(),
            };
            timed_out(&what, limit)
        })?
        .map_err(|e| {
            Failure::new(
                FailureKind::Other,
                format!("building the client failed: {e}"),
            )
        })?
        .map_err(|e| match e {
            // Nothing has been requested yet, so a transport error here is a bad setting.
            kube::Error::HyperError(_) | kube::Error::HttpError(_) | kube::Error::Service(_) => {
                Failure::config(error_chain(&e))
            }
            _ => classifier.classify(&e),
        })?;
    Ok(Built {
        client,
        #[cfg(feature = "desktop")]
        exec_auth,
    })
}

/// The source's token on every request. The first token is asked for now, so that a provider
/// that fails ends the connect with its own message.
async fn token_layer(identity: &ClientIdentity) -> Result<TokenLayer, Failure> {
    let layer = TokenLayer::new(identity.token.clone());
    layer.prefetch().await.map_err(|e| {
        Failure::new(
            FailureKind::Unauthorized,
            format!("Getting a token failed: {}", e.message),
        )
    })?;
    Ok(layer)
}

pub(super) async fn run_discovery(
    handle: &ClusterHandle,
    client: Client,
) -> kube::Result<Discovery> {
    let aggregated = Discovery::new(client.clone()).run_aggregated().await;
    // A server without aggregated discovery answers in another format, or not at all.
    // A real problem, such as bad credentials, shows up again in the fallback.
    if let Ok(discovery) = aggregated {
        if discovery.groups().next().is_some() {
            return Ok(discovery);
        }
    }
    handle.log(
        LogLevel::Info,
        "aggregated discovery is not available, querying each API group",
    );
    Discovery::new(client).run().await
}

/// The namespaces to offer, and whether they come from a fallback.
async fn list_namespaces(
    handle: &ClusterHandle,
    client: &Client,
    entry: &ContextEntry,
    settings: &ClusterSettings,
    classifier: &Classifier,
) -> Result<(Vec<String>, bool), Failure> {
    let api = Api::<Namespace>::all(client.clone());
    let listed = timeout(LATER_STEP_LIMIT, api.list(&ListParams::default()))
        .await
        .map_err(|_| timed_out("listing namespaces", LATER_STEP_LIMIT))?;
    match listed {
        Ok(list) => {
            let names = list
                .items
                .into_iter()
                .filter_map(|namespace| namespace.metadata.name)
                .collect();
            Ok((names, false))
        }
        Err(kube::Error::Api(status)) if status.code == 403 => {
            let (names, origin) = fallback_namespaces(entry, settings);
            handle.log(
                LogLevel::Warn,
                format!(
                    "not allowed to list namespaces, using {origin}: {}",
                    names.join(", ")
                ),
            );
            Ok((names, true))
        }
        Err(e) => Err(classifier.classify(&e)),
    }
}

fn fallback_namespaces(
    entry: &ContextEntry,
    settings: &ClusterSettings,
) -> (Vec<String>, &'static str) {
    if !settings.accessible_namespaces.is_empty() {
        return (
            settings.accessible_namespaces.clone(),
            "the accessible namespaces setting",
        );
    }
    match entry.namespace.as_deref().filter(|n| !n.is_empty()) {
        Some(namespace) => (vec![namespace.to_owned()], "the context's namespace"),
        None => (vec!["default".to_owned()], "the default namespace"),
    }
}

async fn check_admin(handle: &ClusterHandle, client: &Client) -> bool {
    let review = SelfSubjectAccessReview {
        spec: SelfSubjectAccessReviewSpec {
            resource_attributes: Some(ResourceAttributes {
                verb: Some("*".to_owned()),
                resource: Some("*".to_owned()),
                group: Some("*".to_owned()),
                ..Default::default()
            }),
            ..Default::default()
        },
        ..Default::default()
    };
    let api = Api::<SelfSubjectAccessReview>::all(client.clone());
    let answer = timeout(
        LATER_STEP_LIMIT,
        api.create(&PostParams::default(), &review),
    )
    .await;
    let failed = match answer {
        Ok(Ok(review)) => return review.status.is_some_and(|status| status.allowed),
        Ok(Err(e)) => error_chain(&e),
        Err(_) => format!("timed out after {LATER_STEP_LIMIT:?}"),
    };
    handle.log(
        LogLevel::Warn,
        format!("cannot check admin access: {failed}"),
    );
    false
}

#[derive(Default)]
struct NodeFacts {
    count: Option<u32>,
    labels: Vec<BTreeMap<String, String>>,
    provider_ids: Vec<String>,
}

async fn collect_nodes(handle: &ClusterHandle, client: &Client) -> NodeFacts {
    let api = Api::<Node>::all(client.clone());
    let params = ListParams::default().limit(NODE_LIST_LIMIT);
    let failed = match timeout(LATER_STEP_LIMIT, api.list(&params)).await {
        Ok(Ok(list)) => {
            // The server reports what lies past the limit, where it can count that.
            let past_limit = list.metadata.remaining_item_count.unwrap_or(0);
            let count = i64::try_from(list.items.len())
                .ok()
                .and_then(|listed| u32::try_from(listed + past_limit).ok());
            let mut facts = NodeFacts {
                count,
                ..Default::default()
            };
            for node in list.items {
                facts.labels.extend(node.metadata.labels);
                facts
                    .provider_ids
                    .extend(node.spec.and_then(|spec| spec.provider_id));
            }
            return facts;
        }
        Ok(Err(e)) => error_chain(&e),
        Err(_) => format!("timed out after {LATER_STEP_LIMIT:?}"),
    };
    handle.log(LogLevel::Warn, format!("cannot list nodes: {failed}"));
    NodeFacts::default()
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;

    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse as _;
    use k8s_openapi::api::core::v1::Pod;
    use kube::api::WatchParams;
    use tokio::sync::broadcast;

    use super::*;
    use crate::auth_providers::StaticToken;
    use crate::cluster::{ClientIdentity, Impersonation, SignInPrompt};

    type Seen = Arc<StdMutex<Vec<(String, HeaderMap)>>>;

    /// An API server that records each request's path and headers. `/version` answers as a
    /// cluster does, an exec request gets a 400 Status (a refused upgrade), and anything else
    /// an empty 200.
    async fn recording_server() -> (String, Seen) {
        let seen: Seen = Arc::default();
        let recorded = seen.clone();
        let router = axum::Router::new().fallback(move |request: axum::extract::Request| {
            let recorded = recorded.clone();
            async move {
                let path = request.uri().path().to_owned();
                recorded
                    .lock()
                    .unwrap()
                    .push((path.clone(), request.headers().clone()));
                if path == "/version" {
                    return axum::Json(serde_json::json!({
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
                    .into_response();
                }
                if path.ends_with("/exec") {
                    return (
                        StatusCode::BAD_REQUEST,
                        axum::Json(serde_json::json!({
                            "kind": "Status",
                            "apiVersion": "v1",
                            "status": "Failure",
                            "message": "upgrade refused",
                            "reason": "BadRequest",
                            "code": 400,
                        })),
                    )
                        .into_response();
                }
                StatusCode::OK.into_response()
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (format!("http://{address}"), seen)
    }

    fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
        headers.get(name).and_then(|value| value.to_str().ok())
    }

    #[tokio::test]
    async fn every_request_carries_the_token_and_the_identity() {
        let (server, seen) = recording_server().await;
        let dir = tempfile::tempdir().unwrap();
        let kubeconfig = Kubeconfig::from_yaml(&format!(
            "apiVersion: v1\nkind: Config\nclusters:\n- name: web\n  cluster:\n    server: {server}\n\
             users:\n- name: web\n  user: {{}}\ncontexts:\n- name: web\n  context:\n    cluster: web\n    user: web\n"
        ))
        .unwrap();
        let entry = ContextEntry {
            id: "web".to_owned(),
            context_name: "web".to_owned(),
            cluster_name: "web".to_owned(),
            user_name: "web".to_owned(),
            namespace: None,
            server: Some(server.clone()),
            source_path: String::new(),
            uses_exec: false,
            exec_command: None,
            insecure_tls: false,
            problem: None,
        };
        let handle = ClusterHandle::new(&entry.id, dir.path(), broadcast::channel(16).0);
        let identity = ClientIdentity {
            token: Arc::new(StaticToken::new("secret-token")),
            impersonation: Some(
                Impersonation::new("alice", vec!["team-a".to_owned(), "team-b".to_owned()])
                    .unwrap(),
            ),
        };
        let sign_in: PromptSink = Arc::new(|_prompt: Option<SignInPrompt>| {});
        let mut deadline = Instant::now() + Duration::from_secs(15);

        let built = build_client(
            &handle,
            kubeconfig,
            &entry,
            &Classifier { exec_command: None },
            &mut deadline,
            &ConnectTimeouts::default(),
            None,
            Some(&identity),
            sign_in,
        )
        .await
        .unwrap();
        let client = built.client;
        client.apiserver_version().await.unwrap();
        let pods: Api<Pod> = Api::namespaced(client.clone(), "default");
        let _ = pods.watch(&WatchParams::default(), "0").await;
        let exec =
            http::Request::get("/api/v1/namespaces/default/pods/p/exec?command=true&stdout=true")
                .body(Vec::new())
                .unwrap();
        let _ = client.connect(exec).await;

        let seen = seen.lock().unwrap().clone();
        let paths: Vec<&str> = seen.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "/version",
                "/api/v1/namespaces/default/pods",
                "/api/v1/namespaces/default/pods/p/exec",
            ]
        );
        for (path, headers) in &seen {
            assert_eq!(
                header(headers, "authorization"),
                Some("Bearer secret-token"),
                "{path}"
            );
            assert_eq!(header(headers, "impersonate-user"), Some("alice"), "{path}");
            let groups: Vec<&str> = headers
                .get_all("impersonate-group")
                .iter()
                .filter_map(|value| value.to_str().ok())
                .collect();
            assert_eq!(groups, vec!["team-a", "team-b"], "{path}");
        }
    }
}

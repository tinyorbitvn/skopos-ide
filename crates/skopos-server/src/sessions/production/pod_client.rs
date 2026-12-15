//! The client for the pod's own API server, and the helpers both stores of package F2 share
//! (the session Secrets and the settings ConfigMaps; contracts 8.6: F1 builds its own client).
//! Errors and log lines made here name an operation and an HTTP status or a kind of failure,
//! never an object's name, its content or a token.

use std::future::Future;
use std::time::Duration;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;

use crate::credentials::in_cluster::InClusterEnv;
use crate::production::ProductionEnv;

/// The longest reason word kept from an API server's answer (`NotFound`, `Conflict`): the
/// reasons Kubernetes sends are single short words, and anything else is left out.
const REASON_MAX: usize = 40;

/// How long the stores wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreTimings {
    /// The longest one store call takes, its retries included; past it the call is dropped.
    /// Five seconds (contracts 8.7): under `Users`' ten for a settings save, and a request
    /// waits on every session call.
    pub call_limit: Duration,
    /// The first wait after a failed list or watch of a background loop, and the wait before
    /// the list that follows a watch that ended.
    pub pause_min: Duration,
    /// The longest such wait.
    pub pause_max: Duration,
    /// `timeoutSeconds` of a watch: the API server ends the watch then, and the loop lists
    /// again.
    pub watch_seconds: u32,
}

impl StoreTimings {
    /// Half a second first, so the stores catch up soon after a short outage of the API
    /// server; at most 30 seconds, so a long outage costs each loop one request every 30
    /// seconds. 290 seconds of watch stay under the 295 that `kube`'s `WatchParams` accept.
    pub fn production() -> StoreTimings {
        StoreTimings {
            call_limit: Duration::from_secs(5),
            pause_min: Duration::from_millis(500),
            pause_max: Duration::from_secs(30),
            watch_seconds: 290,
        }
    }
}

/// The wait between attempts of a background loop: `pause_min`, doubling up to `pause_max`,
/// and `pause_min` again after `reset`.
#[derive(Debug, Clone)]
pub struct Pause {
    next: Duration,
    min: Duration,
    max: Duration,
}

impl Pause {
    pub fn new(timings: &StoreTimings) -> Pause {
        Pause {
            next: timings.pause_min,
            min: timings.pause_min,
            max: timings.pause_max,
        }
    }

    /// The wait to sleep now; the one after it is twice as long, up to the maximum.
    pub fn wait(&mut self) -> Duration {
        let now = self.next;
        self.next = self.next.saturating_mul(2).min(self.max);
        now
    }

    pub fn reset(&mut self) {
        self.next = self.min;
    }
}

/// What a call to the API server failed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// The HTTP status of the API server's answer; `None` for a network failure or no answer
    /// within the call limit.
    pub code: Option<u16>,
    /// `<operation> failed: …`, safe for an error and a log line.
    pub text: String,
}

impl Failure {
    pub fn of(operation: &str, error: &kube::Error) -> Failure {
        let code = match error {
            kube::Error::Api(status) => Some(status.code),
            _ => None,
        };
        Failure {
            code,
            text: failure_text(operation, error),
        }
    }

    /// No answer within the call limit.
    pub fn late(operation: &str) -> Failure {
        Failure {
            code: None,
            text: format!("{operation} failed: no answer in time"),
        }
    }

    pub fn is(&self, code: u16) -> bool {
        self.code == Some(code)
    }
}

/// `<operation> failed: HTTP <code> <reason>` for an answer of the API server, or the kind of
/// failure. Never the error's own text: an API server's message names the object, and a
/// transport error can quote an address.
pub fn failure_text(operation: &str, error: &kube::Error) -> String {
    match error {
        kube::Error::Api(status) => {
            let reason = status.reason.as_str();
            let one_word = !reason.is_empty()
                && reason.len() <= REASON_MAX
                && reason.chars().all(|c| c.is_ascii_alphanumeric());
            if one_word {
                format!("{operation} failed: HTTP {} {reason}", status.code)
            } else {
                format!("{operation} failed: HTTP {}", status.code)
            }
        }
        kube::Error::HyperError(_) | kube::Error::Service(_) => {
            format!("{operation} failed: the API server could not be reached")
        }
        kube::Error::SerdeError(_) => format!("{operation} failed: the answer could not be read"),
        kube::Error::Auth(_) => format!("{operation} failed: the pod's token could not be read"),
        _ => format!("{operation} failed: the request could not be made"),
    }
}

/// `request`, with its error as a [`Failure`] that names `operation`.
pub async fn ask<T>(
    operation: &str,
    request: impl Future<Output = Result<T, kube::Error>>,
) -> Result<T, Failure> {
    request
        .await
        .map_err(|error| Failure::of(operation, &error))
}

/// `body` within `limit`. Past it `body` is dropped, whatever request it had sent, and the
/// answer is [`Failure::late`].
pub async fn within<T>(
    limit: Duration,
    operation: &str,
    body: impl Future<Output = Result<T, Failure>>,
) -> Result<T, Failure> {
    tokio::time::timeout(limit, body)
        .await
        .unwrap_or_else(|_| Err(Failure::late(operation)))
}

/// The pod's namespace and API server when both are known: the stores then live in the pod's
/// namespace. With only one of them the stores stay in memory and one line says so (the
/// merged test `production::tests::the_dev_registry_is_read_outside_a_pod_only` sets
/// `POD_NAMESPACE` alone and expects the server to start).
pub fn pod_target<'a>(env: &'a ProductionEnv, part: &str) -> Option<(&'a str, &'a InClusterEnv)> {
    match (env.namespace.as_deref(), env.in_cluster.as_ref()) {
        (Some(namespace), Some(in_cluster)) => Some((namespace, in_cluster)),
        (None, None) => None,
        _ => {
            tracing::warn!(
                "the {part} stay in memory: the pod's namespace and its API server are not both known"
            );
            None
        }
    }
}

/// A client for the pod's own API server: its address from the pod's environment, the CA and
/// the token from the ServiceAccount's files (`kube` reads both again about once a minute, so
/// a rotated token or CA is picked up), and no retries of `kube`'s own, since every store call
/// has its own limit.
pub fn build_pod_client(in_cluster: &InClusterEnv) -> Result<kube::Client, String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cluster_url = in_cluster
        .server
        .parse()
        .map_err(|_| "the pod's API server address is not a URL".to_string())?;
    let pem = std::fs::read(&in_cluster.ca_path)
        .map_err(|error| format!("the pod's CA file could not be read: {}", error.kind()))?;
    let roots: Vec<Vec<u8>> = CertificateDer::pem_slice_iter(&pem)
        .map(|certificate| certificate.map(|der| der.as_ref().to_vec()))
        .collect::<Result<_, _>>()
        .map_err(|_| "the pod's CA file holds no certificate".to_string())?;
    if roots.is_empty() {
        return Err("the pod's CA file holds no certificate".to_string());
    }
    let token_file = in_cluster
        .token_path
        .to_str()
        .ok_or_else(|| "the pod's token path is not UTF-8".to_string())?
        .to_string();
    let mut config = kube::Config::new(cluster_url);
    config.root_cert = Some(roots);
    config.root_cert_file = Some(in_cluster.ca_path.clone());
    config.auth_info.token_file = Some(token_file);
    config.default_retry = false;
    kube::Client::try_from(config)
        .map_err(|_| "the client for the pod's API server could not be built".to_string())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use k8s_openapi::api::core::v1::ConfigMap;
    use kube::api::{Api, ListParams};
    use kube::core::Status;
    use skopos_fakekube::{FakeKube, FakeKubeConfig};

    use super::*;
    use crate::config::ServerConfig;

    const MINIMAL: &str = "publicUrl: https://skopos.example.com\noidc:\n  issuerUrl: https://idp.example.com\n  clientId: skopos-web\n";

    fn api_error(code: u16, reason: &str, message: &str) -> kube::Error {
        kube::Error::Api(Status::failure(message, reason).with_code(code).boxed())
    }

    fn test_ca() -> Vec<u8> {
        rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])
            .expect("certificate")
            .cert
            .pem()
            .into_bytes()
    }

    fn pod_files(dir: &Path, server: &str, ca: &[u8], token: &str) -> InClusterEnv {
        let ca_path = dir.join("ca.crt");
        std::fs::write(&ca_path, ca).expect("CA file");
        let token_path = dir.join("token");
        std::fs::write(&token_path, token).expect("token file");
        InClusterEnv {
            server: server.to_string(),
            ca_path,
            token_path,
        }
    }

    fn env_with(namespace: Option<&str>, in_cluster: Option<InClusterEnv>) -> ProductionEnv {
        let config = ServerConfig::from_yaml(MINIMAL, "config.yaml").expect("config");
        let mut env = ProductionEnv::from_lookup(&config, Arc::new(|_: &str| None::<String>));
        env.namespace = namespace.map(str::to_string);
        env.in_cluster = in_cluster;
        env
    }

    #[test]
    fn a_failure_names_the_operation_and_the_status_never_the_message() {
        let failure = Failure::of(
            "get",
            &api_error(404, "NotFound", "secrets \"skopos-session-0a1b\" not found"),
        );
        assert_eq!(
            failure,
            Failure {
                code: Some(404),
                text: "get failed: HTTP 404 NotFound".to_string(),
            }
        );
        assert!(failure.is(404));
        assert!(!failure.is(409));
        let odd = api_error(500, "skopos-session-0a1b is broken", "boom");
        assert_eq!(failure_text("list", &odd), "list failed: HTTP 500");
    }

    #[test]
    fn a_failure_without_an_answer_names_its_kind() {
        let unreadable = kube::Error::SerdeError(
            serde_json::from_str::<u32>("refresh-secret").expect_err("not JSON"),
        );
        let failure = Failure::of("get", &unreadable);
        assert_eq!(failure.code, None);
        assert_eq!(failure.text, "get failed: the answer could not be read");
        let other = kube::Error::ReadEvents(std::io::Error::other("refresh-secret"));
        assert_eq!(
            failure_text("watch", &other),
            "watch failed: the request could not be made"
        );
        assert_eq!(
            Failure::late("save"),
            Failure {
                code: None,
                text: "save failed: no answer in time".to_string(),
            }
        );
    }

    #[test]
    fn a_pause_doubles_up_to_its_maximum_and_starts_again_after_a_reset() {
        let timings = StoreTimings {
            call_limit: Duration::from_secs(5),
            pause_min: Duration::from_secs(1),
            pause_max: Duration::from_secs(4),
            watch_seconds: 290,
        };
        let mut pause = Pause::new(&timings);
        let waits: Vec<u64> = (0..4).map(|_| pause.wait().as_secs()).collect();
        assert_eq!(waits, vec![1, 2, 4, 4]);
        pause.reset();
        assert_eq!(pause.wait(), Duration::from_secs(1));
    }

    #[test]
    fn the_stores_go_to_the_pod_only_with_its_namespace_and_its_api_server() {
        let dir = tempfile::tempdir().expect("temp dir");
        let pod = pod_files(dir.path(), "https://10.96.0.1:443", &test_ca(), "pod-token");
        let both = env_with(Some("skopos"), Some(pod.clone()));
        assert_eq!(pod_target(&both, "sessions"), Some(("skopos", &pod)));
        assert_eq!(pod_target(&env_with(None, None), "sessions"), None);
        assert_eq!(
            pod_target(&env_with(Some("skopos"), None), "sessions"),
            None
        );
        assert_eq!(
            pod_target(&env_with(None, Some(pod.clone())), "sessions"),
            None
        );
    }

    #[test]
    fn a_ca_file_that_is_missing_or_holds_no_certificate_is_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut pod = pod_files(dir.path(), "https://10.96.0.1:443", b"", "pod-token");
        assert_eq!(
            build_pod_client(&pod).err().as_deref(),
            Some("the pod's CA file holds no certificate")
        );
        pod.ca_path = dir.path().join("missing.crt");
        let refused = build_pod_client(&pod).err().unwrap_or_default();
        assert!(
            refused.starts_with("the pod's CA file could not be read: "),
            "{refused}"
        );
    }

    /// Real clock: the fake answers at once.
    #[tokio::test]
    async fn the_client_sends_the_token_of_the_pod_file() {
        let fake = FakeKube::start(FakeKubeConfig::default())
            .await
            .expect("the fake API server");
        fake.accept_token(
            "pod",
            "system:serviceaccount:skopos:skopos-web",
            "pod-token",
        );
        let dir = tempfile::tempdir().expect("temp dir");
        let pod = pod_files(dir.path(), &fake.url(), &test_ca(), "pod-token");
        let maps: Api<ConfigMap> =
            Api::namespaced(build_pod_client(&pod).expect("a client"), "skopos");
        assert!(ask("list", maps.list(&ListParams::default())).await.is_ok());
        let other = tempfile::tempdir().expect("temp dir");
        let wrong = pod_files(other.path(), &fake.url(), &test_ca(), "another-token");
        let maps: Api<ConfigMap> =
            Api::namespaced(build_pod_client(&wrong).expect("a client"), "skopos");
        let refused = ask("list", maps.list(&ListParams::default()))
            .await
            .expect_err("refused");
        assert_eq!(refused.code, Some(401));
        assert!(!refused.text.contains("another-token"), "{}", refused.text);
    }
}

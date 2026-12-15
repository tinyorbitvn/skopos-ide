//! The client for the pod's own API server (contracts 8.6, "Clients for the pod's own API
//! server"): the address and CA of `ProductionEnv::in_cluster`, and the ServiceAccount token
//! file read again shortly before the token it gave expires, and after a 401, so a rotated
//! token is used without a restart. F1's
//! registry store and credential jobs use it; package F2 builds its own.

use std::sync::Arc;

use axum::http::Uri;
use kube::client::ClientBuilder;
use kube::{Client, Config};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;
use skopos_core::auth_providers::{TokenLayer, TokenProvider};
use skopos_core::error::sanitize_text;

use crate::credentials::file_token::FileToken;
use crate::credentials::in_cluster::InClusterEnv;

/// The DER certificates of a PEM bundle; `None` when it holds none.
pub fn certificates(pem: &[u8]) -> Option<Vec<Vec<u8>>> {
    let certificates: Vec<Vec<u8>> = CertificateDer::pem_slice_iter(pem)
        .filter_map(Result::ok)
        .map(|certificate| certificate.as_ref().to_vec())
        .collect();
    if certificates.is_empty() {
        None
    } else {
        Some(certificates)
    }
}

/// A client for the pod's API server in `namespace`, or why there is none. The token file is
/// read once here, so a pod without one fails at start, and again shortly before the token it
/// gave expires, and after a 401.
pub async fn pod_client(in_cluster: &InClusterEnv, namespace: &str) -> Result<Client, String> {
    // `server_options` builds the registry first, before anything else installs a provider.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let uri: Uri = in_cluster.server.parse().map_err(|_| {
        format!(
            "the pod's API server address {:?} is not a URL",
            in_cluster.server
        )
    })?;
    let pem = tokio::fs::read(&in_cluster.ca_path)
        .await
        .map_err(|error| {
            format!(
                "cannot read the pod's CA {}: {}",
                in_cluster.ca_path.display(),
                error.kind()
            )
        })?;
    let roots = certificates(&pem).ok_or_else(|| {
        format!(
            "the pod's CA {} holds no certificate",
            in_cluster.ca_path.display()
        )
    })?;
    let mut config = Config::new(uri);
    config.default_namespace = namespace.to_string();
    config.root_cert = Some(roots);
    // kube re-reads this file about every minute, so a rotated CA is trusted without a restart.
    config.root_cert_file = Some(in_cluster.ca_path.clone());
    config.default_retry = false;
    let token: Arc<dyn TokenProvider> = Arc::new(FileToken::new(in_cluster.token_path.clone()));
    let layer = TokenLayer::new(token);
    layer.prefetch().await.map_err(|error| error.message)?;
    let builder = ClientBuilder::try_from(config)
        .map_err(|error| sanitize_text(&format!("cannot build the pod's client: {error}")))?;
    Ok(builder.with_layer(&layer).build())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use skopos_fakekube::{FakeKube, FakeKubeConfig};

    use super::*;

    const POD_USER: &str = "system:serviceaccount:skopos:skopos-web";

    fn test_ca() -> Vec<u8> {
        rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])
            .expect("certificate")
            .cert
            .pem()
            .into_bytes()
    }

    fn in_cluster(server: &str, dir: &Path) -> InClusterEnv {
        InClusterEnv {
            server: server.to_string(),
            ca_path: dir.join("ca.crt"),
            token_path: dir.join("token"),
        }
    }

    #[test]
    fn a_bundle_gives_its_certificates_and_text_gives_none() {
        let pem = test_ca();
        assert_eq!(certificates(&pem).map(|found| found.len()), Some(1));
        let mut two = pem.clone();
        two.extend_from_slice(&pem);
        assert_eq!(certificates(&two).map(|found| found.len()), Some(2));
        assert_eq!(certificates(b"not a certificate"), None);
    }

    #[tokio::test]
    async fn the_client_sends_the_token_file_without_its_newline() {
        let kube = FakeKube::start(FakeKubeConfig::default())
            .await
            .expect("the fake API server starts");
        kube.accept_token("pod", POD_USER, "pod-token");
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("ca.crt"), test_ca()).expect("ca");
        std::fs::write(dir.path().join("token"), "pod-token\n").expect("token");
        let Ok(client) = pod_client(&in_cluster(&kube.url(), dir.path()), "skopos").await else {
            panic!("the pod's client is built");
        };
        client.apiserver_version().await.expect("the fake answers");
        let labels: Vec<Option<String>> = kube
            .requests_to("/version")
            .into_iter()
            .map(|request| request.token_label)
            .collect();
        assert_eq!(labels, [Some("pod".to_string())]);
    }

    #[tokio::test]
    async fn a_missing_or_empty_ca_is_refused_by_its_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("token"), "pod-token").expect("token");
        let env = in_cluster("https://10.96.0.1:443", dir.path());
        let Err(missing) = pod_client(&env, "skopos").await else {
            panic!("a client without a CA file");
        };
        assert!(
            missing.starts_with("cannot read the pod's CA "),
            "{missing}"
        );
        assert!(missing.contains("ca.crt"), "{missing}");
        std::fs::write(dir.path().join("ca.crt"), "not a certificate").expect("ca");
        let Err(empty) = pod_client(&env, "skopos").await else {
            panic!("a client with a CA that holds no certificate");
        };
        assert!(empty.ends_with("holds no certificate"), "{empty}");
    }

    #[tokio::test]
    async fn a_missing_token_file_is_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("ca.crt"), test_ca()).expect("ca");
        let env = in_cluster("https://10.96.0.1:443", dir.path());
        let Err(message) = pod_client(&env, "skopos").await else {
            panic!("a client without a token file");
        };
        assert!(
            message.starts_with("cannot read the pod's service account token"),
            "{message}"
        );
    }
}

//! Where a cluster's API server is and which CA signs it, from the cloud (web spec §5.11): one
//! lookup per cloud kind, made with the same identity as the cluster's token and kept until the
//! caller forgets it.

use std::fmt;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;
use url::Url;
use x509_parser::prelude::{FromDer, X509Certificate};

use crate::auth_providers::refresh::Renewable;
use crate::auth_providers::{BoxFuture, Timestamp};
use crate::error::{CoreResult, ErrorCode, IpcError};

/// A cluster's API server and its CA, as the cloud gave them.
#[derive(Clone, PartialEq, Eq)]
pub struct ClusterEndpoint {
    /// `https://<host>` or `https://<host>:<port>`, nothing else.
    pub server: String,
    /// The CA bundle, PEM, every certificate in it parsed once.
    pub ca_pem: Vec<u8>,
}

impl fmt::Debug for ClusterEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClusterEndpoint")
            .field("server", &self.server)
            .field("ca_pem_bytes", &self.ca_pem.len())
            .finish()
    }
}

/// An endpoint stays until the caller forgets it (after a TLS or connection failure).
impl Renewable for ClusterEndpoint {
    fn usable_at(&self, _now: Timestamp) -> bool {
        true
    }
}

/// Gives a cluster's endpoint, asking the cloud the first time and after `forget`.
pub trait EndpointLookup: Send + Sync {
    fn endpoint(&self) -> BoxFuture<'_, CoreResult<ClusterEndpoint>>;
    /// Drops the kept endpoint, so the next `endpoint` asks the cloud again.
    fn forget(&self);
}

/// The endpoint `step` gave, if `server` is an HTTPS URL with a host, an optional port and
/// nothing else, and `ca_base64` is base64 (white space allowed) of PEM certificates.
pub fn checked_endpoint(step: &str, server: &str, ca_base64: &str) -> CoreResult<ClusterEndpoint> {
    let refused = |what: &str| IpcError::new(ErrorCode::Internal, format!("{step} gave {what}."));
    let url = Url::parse(server.trim())
        .map_err(|_| refused("an API server address that is not a URL"))?;
    if url.scheme() != "https" {
        return Err(refused("an API server address that is not HTTPS"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(refused("an API server address with a user part"));
    }
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return Err(refused("an API server address with a path"));
    }
    let host = url
        .host_str()
        .ok_or_else(|| refused("an API server address without a host"))?;
    let server = match url.port() {
        Some(port) => format!("https://{host}:{port}"),
        None => format!("https://{host}"),
    };

    let compact: String = ca_base64
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let ca_pem = STANDARD
        .decode(compact.as_bytes())
        .map_err(|_| refused("a CA bundle that is not base64"))?;
    let not_pem = || refused("a CA bundle that does not hold PEM certificates");
    let certificates = CertificateDer::pem_slice_iter(&ca_pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| not_pem())?;
    if certificates.is_empty()
        || certificates
            .iter()
            .any(|certificate| X509Certificate::from_der(certificate).is_err())
    {
        return Err(not_pem());
    }
    Ok(ClusterEndpoint { server, ca_pem })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth_providers::fake::test_ca_pem;

    fn ca() -> (String, String) {
        let pem = test_ca_pem();
        let encoded = STANDARD.encode(&pem);
        (pem, encoded)
    }

    #[test]
    fn an_https_address_and_a_pem_ca_are_kept() {
        let (pem, encoded) = ca();
        let endpoint = checked_endpoint(
            "EKS DescribeCluster",
            "https://ABCD1234EXAMPLE.gr7.eu-west-1.eks.amazonaws.com",
            &encoded,
        )
        .unwrap();
        assert_eq!(
            endpoint.server,
            "https://abcd1234example.gr7.eu-west-1.eks.amazonaws.com"
        );
        assert_eq!(endpoint.ca_pem, pem.as_bytes());
        assert!(endpoint.usable_at(Timestamp::now()));
        let debug = format!("{endpoint:?}");
        assert!(debug.contains("abcd1234example"));
        assert!(!debug.contains("BEGIN CERTIFICATE"));

        // Base64 wrapped over lines, as some answers carry it.
        let wrapped = encoded
            .as_bytes()
            .chunks(64)
            .map(|line| std::str::from_utf8(line).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        let ip = checked_endpoint("GKE clusters.get", "https://34.118.10.20", &wrapped).unwrap();
        assert_eq!(ip.server, "https://34.118.10.20");
        let default_port =
            checked_endpoint("Test step", "https://kube.example:443/", &encoded).unwrap();
        assert_eq!(default_port.server, "https://kube.example");
        let own_port =
            checked_endpoint("Test step", "https://kube.example:6443", &encoded).unwrap();
        assert_eq!(own_port.server, "https://kube.example:6443");
    }

    #[test]
    fn an_address_that_is_not_plain_https_is_refused() {
        let (_, encoded) = ca();
        let refused = |server: &str| {
            let error = checked_endpoint("EKS DescribeCluster", server, &encoded).unwrap_err();
            assert_eq!(error.code, ErrorCode::Internal);
            error.message
        };
        assert_eq!(
            refused("not a url"),
            "EKS DescribeCluster gave an API server address that is not a URL."
        );
        assert_eq!(
            refused("http://10.0.0.1"),
            "EKS DescribeCluster gave an API server address that is not HTTPS."
        );
        assert_eq!(
            refused("https://admin:pw@kube.example"),
            "EKS DescribeCluster gave an API server address with a user part."
        );
        for server in [
            "https://kube.example/api",
            "https://kube.example/?a=1",
            "https://kube.example/#top",
        ] {
            assert_eq!(
                refused(server),
                "EKS DescribeCluster gave an API server address with a path.",
                "{server}"
            );
        }
    }

    #[test]
    fn a_ca_that_is_not_base64_pem_certificates_is_refused() {
        let refused = |ca: &str| {
            checked_endpoint("GKE clusters.get", "https://34.118.10.20", ca)
                .unwrap_err()
                .message
        };
        assert_eq!(
            refused("not base64!"),
            "GKE clusters.get gave a CA bundle that is not base64."
        );
        let broken = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        for ca in [
            STANDARD.encode("hello"),
            String::new(),
            STANDARD.encode(broken),
        ] {
            assert_eq!(
                refused(&ca),
                "GKE clusters.get gave a CA bundle that does not hold PEM certificates.",
                "{ca}"
            );
        }
    }
}

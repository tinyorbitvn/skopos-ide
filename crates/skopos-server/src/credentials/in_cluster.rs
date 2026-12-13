//! The API server of the cluster that runs the pod, and the pod's ServiceAccount files.

use std::path::PathBuf;

pub const SERVICE_HOST_ENV: &str = "KUBERNETES_SERVICE_HOST";
pub const SERVICE_PORT_ENV: &str = "KUBERNETES_SERVICE_PORT";
pub const TOKEN_PATH: &str = "/var/run/secrets/kubernetes.io/serviceaccount/token";
pub const CA_PATH: &str = "/var/run/secrets/kubernetes.io/serviceaccount/ca.crt";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InClusterEnv {
    pub server: String,
    pub ca_path: PathBuf,
    pub token_path: PathBuf,
}

impl InClusterEnv {
    /// From the variables Kubernetes sets in every pod; `None` outside a pod or when the port
    /// is not a number.
    pub fn from_lookup(lookup: &dyn Fn(&str) -> Option<String>) -> Option<InClusterEnv> {
        let host = lookup(SERVICE_HOST_ENV)?;
        let port: u16 = lookup(SERVICE_PORT_ENV)?.trim().parse().ok()?;
        let host = host.trim();
        if host.is_empty() {
            return None;
        }
        let host = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        Some(InClusterEnv {
            server: format!("https://{host}:{port}"),
            ca_path: PathBuf::from(CA_PATH),
            token_path: PathBuf::from(TOKEN_PATH),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup(
        host: Option<&'static str>,
        port: Option<&'static str>,
    ) -> impl Fn(&str) -> Option<String> {
        move |name: &str| match name {
            SERVICE_HOST_ENV => host.map(str::to_string),
            SERVICE_PORT_ENV => port.map(str::to_string),
            _ => None,
        }
    }

    #[test]
    fn the_api_server_address_comes_from_the_service_variables() {
        let pod =
            InClusterEnv::from_lookup(&lookup(Some("10.96.0.1"), Some("443"))).expect("in a pod");
        assert_eq!(pod.server, "https://10.96.0.1:443");
        assert_eq!(pod.token_path, PathBuf::from(TOKEN_PATH));
        assert_eq!(pod.ca_path, PathBuf::from(CA_PATH));
        let ipv6 =
            InClusterEnv::from_lookup(&lookup(Some("fd00::1"), Some("443"))).expect("in a pod");
        assert_eq!(ipv6.server, "https://[fd00::1]:443");
        assert_eq!(InClusterEnv::from_lookup(&lookup(None, Some("443"))), None);
        assert_eq!(
            InClusterEnv::from_lookup(&lookup(Some("10.96.0.1"), Some("https"))),
            None
        );
    }
}

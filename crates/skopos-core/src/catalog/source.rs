//! Where a core's clusters come from (web spec §5.2 item 2). The desktop reads the kubeconfig
//! files of its preferences (`ClusterSource::Kubeconfig`); a server gives a list it can
//! replace at any time (`ClusterSource::List`), and core connects, reconnects or removes
//! clusters to match.

use std::collections::HashSet;
use std::ffi::OsString;
use std::sync::{Arc, Mutex, PoisonError};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;
use tokio::sync::watch;

use crate::auth_providers::TokenProvider;
use crate::cluster::{ClientIdentity, Impersonation};
use crate::error::{CoreResult, ErrorCode, IpcError};
use crate::kubeconfig::{ClusterId, ContextEntry, SyncSnapshot};
use crate::policy::ClusterPolicy;
use crate::resources::is_path_segment;

/// Where a core takes its clusters from.
pub enum ClusterSource {
    /// The kubeconfig files of the preferences, watched (the desktop). `kubeconfig_env` is
    /// `KUBECONFIG`, read only on the first run to seed the preferences.
    Kubeconfig { kubeconfig_env: Option<OsString> },
    /// A list the caller replaces at any time (a server).
    List(SourceList),
}

/// One cluster of a list: what its client is built from, and its policy.
#[derive(Clone)]
pub struct SourceCluster {
    /// Stable, one path segment: it names the cluster's files and its settings. A registry
    /// cluster's id is its registry name.
    pub id: ClusterId,
    /// The name the catalog shows when the person set none.
    pub name: String,
    /// `https://…` (or `http://…` for a test server).
    pub server: String,
    /// PEM certificates trusted for the server, beside none other. `None`: the system's.
    pub ca_pem: Option<Vec<u8>>,
    /// The only proxy the client uses; none from the process environment.
    pub proxy_url: Option<String>,
    /// The client's bearer token. Pass the same `Arc` again to keep a connection: another
    /// provider reconnects the cluster.
    pub token: Arc<dyn TokenProvider>,
    /// The person every request acts as; `None` sends them as the token's own identity.
    pub impersonation: Option<Impersonation>,
    /// Namespaces the person may use, joined with the cluster's saved accessible
    /// namespaces: the list a cluster that refuses to list namespaces falls back to.
    pub namespaces: Vec<String>,
    pub policy: ClusterPolicy,
}

impl SourceCluster {
    /// Whether a connection made for `self` still fits `other`: everything its client is
    /// built from is the same. The name and the policy are read at each call, so a change to
    /// them needs no reconnect.
    pub fn same_connection(&self, other: &SourceCluster) -> bool {
        self.id == other.id
            && self.server == other.server
            && self.ca_pem == other.ca_pem
            && self.proxy_url == other.proxy_url
            && self.impersonation == other.impersonation
            && self.namespaces == other.namespaces
            && Arc::ptr_eq(&self.token, &other.token)
    }

    /// The catalog's entry: a context named after the cluster, with no file behind it.
    pub(crate) fn entry(&self) -> ContextEntry {
        ContextEntry {
            id: self.id.clone(),
            context_name: self.name.clone(),
            cluster_name: self.name.clone(),
            user_name: self
                .impersonation
                .as_ref()
                .map(|impersonation| impersonation.user().to_owned())
                .unwrap_or_default(),
            namespace: None,
            server: Some(self.server.clone()),
            source_path: String::new(),
            uses_exec: false,
            exec_command: None,
            insecure_tls: false,
            problem: None,
        }
    }

    /// What `build_client` sends as and for.
    pub(crate) fn identity(&self) -> ClientIdentity {
        ClientIdentity {
            token: self.token.clone(),
            impersonation: self.impersonation.clone(),
        }
    }
}

fn refused(message: String) -> IpcError {
    IpcError::new(ErrorCode::InvalidInput, message)
}

/// Whether `url` is an absolute `http` or `https` URL with a host.
fn is_http_url(url: &str) -> bool {
    url.parse::<http::Uri>().is_ok_and(|uri| {
        matches!(uri.scheme_str(), Some("http" | "https")) && uri.authority().is_some()
    })
}

/// Why `clusters` cannot be a list. Messages name the cluster, never a URL or a CA.
fn check(clusters: &[SourceCluster]) -> CoreResult<()> {
    let mut ids = HashSet::new();
    for cluster in clusters {
        let id = &cluster.id;
        if !is_path_segment(id) || id.chars().any(char::is_control) {
            return Err(refused(format!(
                "A cluster id must be one path segment: {id:?}"
            )));
        }
        if !ids.insert(id.as_str()) {
            return Err(refused(format!("The cluster id {id} is listed twice")));
        }
        if cluster.name.trim().is_empty() {
            return Err(refused(format!("The name of cluster {id} is empty")));
        }
        if !is_http_url(&cluster.server) {
            return Err(refused(format!(
                "The server URL of cluster {id} is not an http or https URL"
            )));
        }
        if cluster
            .proxy_url
            .as_deref()
            .is_some_and(|url| !is_http_url(url))
        {
            return Err(refused(format!(
                "The proxy URL of cluster {id} is not an http or https URL"
            )));
        }
        if let Some(pem) = &cluster.ca_pem {
            let read = CertificateDer::pem_slice_iter(pem).collect::<Result<Vec<_>, _>>();
            if !read.is_ok_and(|certificates| !certificates.is_empty()) {
                return Err(refused(format!(
                    "The CA bundle of cluster {id} holds no certificate"
                )));
            }
        }
        if cluster
            .namespaces
            .iter()
            .any(|namespace| !is_path_segment(namespace))
        {
            return Err(refused(format!("A namespace of cluster {id} is not valid")));
        }
    }
    Ok(())
}

fn snapshot_of(clusters: &[SourceCluster]) -> SyncSnapshot {
    SyncSnapshot {
        entries: clusters.iter().map(SourceCluster::entry).collect(),
        warnings: Vec::new(),
    }
}

/// The clusters a server gives a core. Clones share one list, so the server keeps a clone and
/// replaces the list while the core follows it.
#[derive(Clone)]
pub struct SourceList {
    clusters: Arc<watch::Sender<Vec<SourceCluster>>>,
    /// The catalog's view of `clusters`, as the kubeconfig sync gives the desktop's.
    snapshots: Arc<watch::Sender<SyncSnapshot>>,
    /// Held across a replace, so two replaces cannot leave the two views apart.
    replacing: Arc<Mutex<()>>,
}

impl SourceList {
    pub fn new(clusters: Vec<SourceCluster>) -> CoreResult<SourceList> {
        check(&clusters)?;
        Ok(SourceList {
            snapshots: Arc::new(watch::Sender::new(snapshot_of(&clusters))),
            clusters: Arc::new(watch::Sender::new(clusters)),
            replacing: Arc::new(Mutex::new(())),
        })
    }

    /// Makes `clusters` the list. A list that fails the checks of `new` changes nothing.
    pub fn replace(&self, clusters: Vec<SourceCluster>) -> CoreResult<()> {
        check(&clusters)?;
        let _replacing = self
            .replacing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let snapshot = snapshot_of(&clusters);
        // The clusters first: a connect that reads the new catalog finds its cluster.
        self.clusters.send_replace(clusters);
        self.snapshots.send_replace(snapshot);
        Ok(())
    }

    pub fn clusters(&self) -> Vec<SourceCluster> {
        self.clusters.borrow().clone()
    }

    pub fn get(&self, id: &str) -> Option<SourceCluster> {
        self.clusters
            .borrow()
            .iter()
            .find(|cluster| cluster.id == id)
            .cloned()
    }

    pub fn subscribe(&self) -> watch::Receiver<Vec<SourceCluster>> {
        self.clusters.subscribe()
    }

    /// The catalog's view, for the core that follows this list.
    pub(crate) fn snapshots(&self) -> watch::Receiver<SyncSnapshot> {
        self.snapshots.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth_providers::StaticToken;

    fn cluster(id: &str) -> SourceCluster {
        SourceCluster {
            id: id.to_owned(),
            name: format!("Cluster {id}"),
            server: "https://10.0.0.1:6443".to_owned(),
            ca_pem: None,
            proxy_url: None,
            token: Arc::new(StaticToken::new("t")),
            impersonation: None,
            namespaces: Vec::new(),
            policy: ClusterPolicy::STRICT,
        }
    }

    fn refused(clusters: Vec<SourceCluster>) -> Option<String> {
        SourceList::new(clusters).err().map(|e| e.message)
    }

    #[test]
    fn a_list_checks_its_clusters() {
        assert_eq!(
            refused(vec![cluster("prod"), cluster("prod")]),
            Some("The cluster id prod is listed twice".to_owned())
        );
        for id in ["", "..", "a/b", "a%2Fb"] {
            assert!(refused(vec![cluster(id)]).is_some(), "{id}");
        }
        let with = |change: fn(&mut SourceCluster)| {
            let mut one = cluster("prod");
            change(&mut one);
            refused(vec![one])
        };
        assert!(with(|c| c.name = String::new()).is_some());
        assert!(with(|c| c.server = "10.0.0.1:6443".to_owned()).is_some());
        assert!(with(|c| c.server = "ftp://10.0.0.1".to_owned()).is_some());
        assert!(with(|c| c.proxy_url = Some("not a url".to_owned())).is_some());
        assert!(with(|c| c.ca_pem = Some(b"no certificate".to_vec())).is_some());
        assert!(with(|c| c.namespaces = vec!["a/b".to_owned()]).is_some());

        let ca = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])
            .unwrap()
            .cert
            .pem();
        assert_eq!(
            with_ca(ca.into_bytes()),
            None,
            "a PEM certificate is a CA bundle"
        );
        assert_eq!(refused(vec![cluster("prod"), cluster("dev")]), None);
    }

    fn with_ca(pem: Vec<u8>) -> Option<String> {
        let mut one = cluster("prod");
        one.ca_pem = Some(pem);
        one.proxy_url = Some("http://10.0.0.2:3128".to_owned());
        one.namespaces = vec!["shop".to_owned()];
        refused(vec![one])
    }

    #[test]
    fn a_refused_list_keeps_the_old_one() {
        let list = SourceList::new(vec![cluster("prod")]).unwrap();
        let shared = list.clone();
        let changes = list.subscribe();

        assert!(list.replace(vec![cluster("a/b")]).is_err());
        assert!(!changes.has_changed().unwrap());
        assert_eq!(shared.clusters().len(), 1);

        list.replace(vec![cluster("dev")]).unwrap();
        assert!(changes.has_changed().unwrap());
        assert!(shared.get("prod").is_none());
        assert_eq!(
            shared.get("dev").map(|c| c.name),
            Some("Cluster dev".to_owned())
        );
    }

    #[test]
    fn a_connection_changes_with_what_the_client_is_built_from() {
        let one = cluster("prod");
        let same = SourceCluster {
            name: "Production".to_owned(),
            policy: ClusterPolicy::PERMISSIVE,
            ..one.clone()
        };
        assert!(
            one.same_connection(&same),
            "the name and policy need no reconnect"
        );

        let changes: [fn(&mut SourceCluster); 6] = [
            |c| c.server = "https://10.0.0.9:6443".to_owned(),
            |c| c.ca_pem = Some(b"other".to_vec()),
            |c| c.proxy_url = Some("http://10.0.0.2:3128".to_owned()),
            |c| c.namespaces = vec!["shop".to_owned()],
            |c| {
                c.impersonation =
                    Some(Impersonation::new("alice", vec!["team-a".to_owned()]).unwrap())
            },
            |c| c.token = Arc::new(StaticToken::new("t")),
        ];
        for change in changes {
            let mut other = one.clone();
            change(&mut other);
            assert!(!one.same_connection(&other));
        }
    }
}

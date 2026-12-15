//! The registry's store in a pod (spec 5.10, contracts 8.6): one Secret per `clusters[]` entry
//! in the pod's namespace, named `skopos-cluster-<name>`, labelled `skopos-ide.app/kind:
//! cluster`, holding the keys of `EntryFiles`. The server writes to it only what
//! `credentials::production` writes (`renewed-token` and four status annotations).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use k8s_openapi::api::core::v1::Secret;
use kube::api::{Api, ListParams, WatchEvent, WatchParams};
use kube::Client;
use skopos_core::error::IpcError;
use tokio::sync::watch;

use crate::production::BackgroundTasks;
use crate::readiness::ReadyGate;
use crate::registry::{
    ClusterStore, EntryFiles, EntryRefusal, RefusalLog, RegistryFiles, CA_KEY, CONFIG_KEY,
    RENEWED_TOKEN_KEY, TOKEN_KEY,
};
use crate::secret::SecretString;

/// The label of every object the server keeps in its namespace (contracts 8.6).
pub const KIND_LABEL: &str = "skopos-ide.app/kind";
/// The label's value on a registry entry.
pub const CLUSTER_KIND: &str = "cluster";
/// `KIND_LABEL=CLUSTER_KIND`: the selector of the store's list and watch.
pub const CLUSTER_SELECTOR: &str = "skopos-ide.app/kind=cluster";
/// A registry entry's Secret is this prefix and the entry's name.
pub const ENTRY_PREFIX: &str = "skopos-cluster-";
/// Why a labelled Secret whose name lacks the prefix is left out.
pub const WRONG_NAME_REASON: &str = "its Secret name does not start with skopos-cluster-";

/// The Secret of registry entry `entry`.
pub fn secret_name(entry: &str) -> String {
    format!("{ENTRY_PREFIX}{entry}")
}

/// The files of each labelled Secret, keyed by entry name, and the Secrets left out. A text key
/// (`config.yaml`, `token`, `renewed-token`) that is not UTF-8 is `None`, as in the dev folder.
pub fn files_of<'a>(
    secrets: impl IntoIterator<Item = &'a Secret>,
) -> (BTreeMap<String, EntryFiles>, Vec<EntryRefusal>) {
    let mut files = BTreeMap::new();
    let mut refusals = Vec::new();
    for secret in secrets {
        let Some(secret_name) = secret.metadata.name.as_deref() else {
            continue;
        };
        let Some(entry) = secret_name.strip_prefix(ENTRY_PREFIX) else {
            refusals.push(EntryRefusal {
                name: secret_name.to_string(),
                reason: WRONG_NAME_REASON.to_string(),
            });
            continue;
        };
        let data = secret.data.as_ref();
        let bytes = |key: &str| {
            data.and_then(|data| data.get(key))
                .map(|value| value.0.clone())
        };
        let text = |key: &str| bytes(key).and_then(|value| String::from_utf8(value).ok());
        files.insert(
            entry.to_string(),
            EntryFiles {
                config_yaml: text(CONFIG_KEY),
                ca_crt: bytes(CA_KEY),
                token: text(TOKEN_KEY).map(SecretString::new),
                renewed_token: text(RENEWED_TOKEN_KEY).map(SecretString::new),
            },
        );
    }
    (files, refusals)
}

/// A watch asks the API server to end it after this many seconds, and the store lists again:
/// under five minutes, so a proxy that cuts quiet connections never leaves the store behind
/// for long.
pub const WATCH_SECONDS: u32 = 290;
/// A watch the API server did not end within this long is taken as a dead connection and
/// left (the server ends every watch after `WATCH_SECONDS`; kube sets no read timeout).
pub const WATCH_LIMIT: Duration = Duration::from_secs(320);
/// Every list waits at most this long; a pod whose first list does not answer starts with its
/// gate pending.
pub const LIST_LIMIT: Duration = Duration::from_secs(10);
/// A watch that ends with no event before this long counts as a failure for the wait before
/// the next list, so a stream that a proxy cuts at once is not listed again every second.
pub const QUIET_WATCH: Duration = Duration::from_secs(60);

/// How long the store waits before it lists again after a watch ended or failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Relist {
    /// After a watch that ended normally, and the first wait after a failure.
    pub first: Duration,
    /// The wait doubles after each failure and never grows past this.
    pub max: Duration,
    /// How long a watch may stay open before the store leaves it and lists again.
    pub watch_limit: Duration,
}

impl Relist {
    /// Decision 1 of the F1 brief: from one second, doubling, never more than thirty.
    pub const PRODUCTION: Relist = Relist {
        first: Duration::from_secs(1),
        max: Duration::from_secs(30),
        watch_limit: WATCH_LIMIT,
    };
}

/// The registry's store in a pod. `watch` gives the last good set: a list or a watch that
/// fails leaves it as it was.
pub struct KubeClusterStore {
    files: Arc<watch::Sender<RegistryFiles>>,
}

impl ClusterStore for KubeClusterStore {
    fn watch(&self) -> watch::Receiver<RegistryFiles> {
        self.files.subscribe()
    }
}

impl KubeClusterStore {
    /// Lists the registry's Secrets of `namespace` once, then follows them on a task of
    /// `background`. `gate` turns ready after the first list that works and stays ready.
    pub async fn start(
        client: Client,
        namespace: &str,
        gate: ReadyGate,
        background: &BackgroundTasks,
        relist: Relist,
    ) -> Arc<KubeClusterStore> {
        let files = Arc::new(watch::Sender::new(Arc::new(BTreeMap::new())));
        let mut follower = Follower {
            api: Api::namespaced(client, namespace),
            files: Arc::clone(&files),
            gate,
            relist,
            secrets: BTreeMap::new(),
            refusals: RefusalLog::new(),
            warned: None,
        };
        let version = follower.bounded_list().await;
        background.spawn(follower.follow(version));
        Arc::new(KubeClusterStore { files })
    }
}

enum WatchEnd {
    /// It ended, or sent an error event such as an expired version (410), after an event or
    /// after `QUIET_WATCH`.
    Closed,
    /// It ended at once with no event: the next wait grows as after a failure, with no log line.
    Early,
    /// It could not start or broke off; the message is safe to log.
    Failed(String),
}

/// What one watch event asks of the store.
enum EventStep {
    /// Store or replace this Secret under its name.
    Apply(String, Box<Secret>),
    /// Drop the Secret of this name.
    Remove(String),
    /// Nothing: a bookmark, or a Secret without a name.
    Ignore,
    /// End the watch and list again: an `ERROR` event, such as 410 for an expired version.
    ListAgain,
}

fn event_step(event: WatchEvent<Secret>) -> EventStep {
    match event {
        WatchEvent::Added(secret) | WatchEvent::Modified(secret) => {
            match secret.metadata.name.clone() {
                Some(name) => EventStep::Apply(name, Box::new(secret)),
                None => EventStep::Ignore,
            }
        }
        WatchEvent::Deleted(secret) => secret
            .metadata
            .name
            .map_or(EventStep::Ignore, EventStep::Remove),
        WatchEvent::Bookmark(_) => EventStep::Ignore,
        WatchEvent::Error(_) => EventStep::ListAgain,
    }
}

struct Follower {
    api: Api<Secret>,
    files: Arc<watch::Sender<RegistryFiles>>,
    gate: ReadyGate,
    relist: Relist,
    /// The labelled Secrets as the last list and the events since gave them, by Secret name.
    secrets: BTreeMap<String, Secret>,
    /// Wrong-name Secrets already logged; the parser's refusals are `Registry`'s to log.
    refusals: RefusalLog,
    /// The last failure logged, so a server that keeps failing is logged once per message.
    warned: Option<String>,
}

impl Follower {
    async fn follow(mut self, mut version: Option<String>) {
        let mut pause = self.relist.first;
        loop {
            if let Some(from) = version.take() {
                match tokio::time::timeout(self.relist.watch_limit, self.watch(&from)).await {
                    Ok(WatchEnd::Closed) => pause = self.relist.first,
                    Ok(WatchEnd::Early) => {}
                    Ok(WatchEnd::Failed(message)) => self.warn(message),
                    Err(_) => {
                        let limit = self.relist.watch_limit.as_secs();
                        self.warn(format!(
                            "the watch of the registry's Secrets did not end within {limit} seconds"
                        ));
                    }
                }
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(self.relist.max);
            version = self.bounded_list().await;
        }
    }

    /// `list`, given at most `LIST_LIMIT`.
    async fn bounded_list(&mut self) -> Option<String> {
        match tokio::time::timeout(LIST_LIMIT, self.list()).await {
            Ok(version) => version,
            Err(_) => {
                self.warn(format!(
                    "the registry's Secrets were not listed within {} seconds",
                    LIST_LIMIT.as_secs()
                ));
                None
            }
        }
    }

    /// Lists the labelled Secrets and publishes them. Gives the list's resource version, or
    /// `None` after a failure, when the last good set stays.
    async fn list(&mut self) -> Option<String> {
        let params = ListParams::default().labels(CLUSTER_SELECTOR);
        match self.api.list(&params).await {
            Ok(list) => {
                let version = list
                    .metadata
                    .resource_version
                    .clone()
                    .unwrap_or_else(|| "0".to_string());
                self.secrets = list
                    .items
                    .into_iter()
                    .filter_map(|secret| secret.metadata.name.clone().map(|name| (name, secret)))
                    .collect();
                self.publish();
                self.gate.set_ready();
                self.warned = None;
                Some(version)
            }
            Err(error) => {
                self.warn(format!(
                    "cannot list the registry's Secrets: {}",
                    IpcError::from(error).message
                ));
                None
            }
        }
    }

    async fn watch(&mut self, from: &str) -> WatchEnd {
        let params = WatchParams::default()
            .labels(CLUSTER_SELECTOR)
            .timeout(WATCH_SECONDS);
        let started = tokio::time::Instant::now();
        let mut delivered = false;
        let mut events = match self.api.watch(&params, from).await {
            Ok(events) => Box::pin(events),
            Err(error) => {
                return WatchEnd::Failed(format!(
                    "cannot watch the registry's Secrets: {}",
                    IpcError::from(error).message
                ))
            }
        };
        while let Some(event) = events.next().await {
            let event = match event {
                Ok(event) => event,
                Err(error) => {
                    return WatchEnd::Failed(format!(
                        "the watch of the registry's Secrets failed: {}",
                        IpcError::from(error).message
                    ))
                }
            };
            match event_step(event) {
                EventStep::Apply(name, secret) => {
                    self.secrets.insert(name, *secret);
                    self.publish();
                }
                EventStep::Remove(name) => {
                    if self.secrets.remove(&name).is_some() {
                        self.publish();
                    }
                }
                EventStep::Ignore => {}
                EventStep::ListAgain => break,
            }
            delivered = true;
        }
        if delivered || started.elapsed() >= QUIET_WATCH {
            WatchEnd::Closed
        } else {
            WatchEnd::Early
        }
    }

    /// Hands the whole set to the store's receivers, when it changed.
    fn publish(&mut self) {
        let (files, refusals) = files_of(self.secrets.values());
        for line in self.refusals.note(&refusals) {
            tracing::warn!("{line}");
        }
        let _ = self.files.send_if_modified(|current| {
            if **current == files {
                return false;
            }
            *current = Arc::new(files);
            true
        });
    }

    fn warn(&mut self, message: String) {
        if self.warned.as_deref() != Some(message.as_str()) {
            tracing::warn!("{message}");
            self.warned = Some(message);
        }
    }
}

#[cfg(test)]
mod tests {
    use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
    use k8s_openapi::ByteString;

    use super::*;

    fn secret(name: &str, data: &[(&str, &str)]) -> Secret {
        Secret {
            metadata: ObjectMeta {
                name: Some(name.to_string()),
                ..ObjectMeta::default()
            },
            data: Some(
                data.iter()
                    .map(|(key, value)| ((*key).to_string(), ByteString(value.as_bytes().to_vec())))
                    .collect(),
            ),
            ..Secret::default()
        }
    }

    #[test]
    fn a_secret_gives_the_files_of_its_entry() {
        let secrets = [secret(
            "skopos-cluster-alpha",
            &[
                (CONFIG_KEY, "credential:\n  kind: inCluster\n"),
                (CA_KEY, "ca bytes"),
                (TOKEN_KEY, "first"),
                (RENEWED_TOKEN_KEY, "second"),
            ],
        )];
        let (files, refusals) = files_of(&secrets);
        assert!(refusals.is_empty());
        assert_eq!(
            files.get("alpha"),
            Some(&EntryFiles {
                config_yaml: Some("credential:\n  kind: inCluster\n".to_string()),
                ca_crt: Some(b"ca bytes".to_vec()),
                token: Some(SecretString::new("first")),
                renewed_token: Some(SecretString::new("second")),
            })
        );
    }

    #[test]
    fn a_text_key_that_is_not_utf8_is_left_out_and_the_ca_is_kept() {
        let mut bad = secret("skopos-cluster-alpha", &[(TOKEN_KEY, "token")]);
        if let Some(data) = bad.data.as_mut() {
            data.insert(CONFIG_KEY.to_string(), ByteString(vec![0xff, 0xfe]));
            data.insert(CA_KEY.to_string(), ByteString(vec![0xff, 0xfe]));
        }
        let (files, _) = files_of([&bad]);
        let alpha = files.get("alpha").expect("alpha");
        assert_eq!(alpha.config_yaml, None);
        assert_eq!(alpha.ca_crt, Some(vec![0xff, 0xfe]));
        assert_eq!(alpha.token, Some(SecretString::new("token")));
    }

    #[test]
    fn a_secret_without_the_prefix_is_refused_and_the_others_kept() {
        let secrets = [
            secret("other-secret", &[(TOKEN_KEY, "x")]),
            secret("skopos-cluster-alpha", &[(TOKEN_KEY, "y")]),
        ];
        let (files, refusals) = files_of(&secrets);
        assert_eq!(
            files.keys().map(String::as_str).collect::<Vec<_>>(),
            ["alpha"]
        );
        assert_eq!(
            refusals,
            [EntryRefusal {
                name: "other-secret".to_string(),
                reason: WRONG_NAME_REASON.to_string(),
            }]
        );
        assert_eq!(
            refusals[0].to_string(),
            "the registry entry \"other-secret\" is left out: its Secret name does not start with skopos-cluster-"
        );
    }

    #[test]
    fn the_selector_is_the_label_and_its_value() {
        assert_eq!(CLUSTER_SELECTOR, format!("{KIND_LABEL}={CLUSTER_KIND}"));
        assert_eq!(KIND_LABEL, "skopos-ide.app/kind");
        assert_eq!(secret_name("alpha"), "skopos-cluster-alpha");
        assert!(WRONG_NAME_REASON.ends_with(ENTRY_PREFIX));
    }

    #[test]
    fn each_watch_event_applies_removes_or_ends_the_watch() {
        let event = |kind: &str, object: serde_json::Value| -> WatchEvent<Secret> {
            serde_json::from_value(serde_json::json!({ "type": kind, "object": object }))
                .expect("a watch event")
        };
        let secret = serde_json::json!({
            "apiVersion": "v1",
            "kind": "Secret",
            "metadata": { "name": "skopos-cluster-alpha", "resourceVersion": "7" },
        });
        for kind in ["ADDED", "MODIFIED"] {
            assert!(matches!(
                event_step(event(kind, secret.clone())),
                EventStep::Apply(name, _) if name == "skopos-cluster-alpha"
            ));
        }
        assert!(matches!(
            event_step(event("DELETED", secret)),
            EventStep::Remove(name) if name == "skopos-cluster-alpha"
        ));
        let bookmark = serde_json::json!({
            "apiVersion": "v1",
            "kind": "Secret",
            "metadata": { "resourceVersion": "8" },
        });
        assert!(matches!(
            event_step(event("BOOKMARK", bookmark)),
            EventStep::Ignore
        ));
        // What an API server sends when the watch's version is too old.
        let expired = serde_json::json!({
            "apiVersion": "v1",
            "kind": "Status",
            "metadata": {},
            "status": "Failure",
            "message": "too old resource version: 7 (12)",
            "reason": "Expired",
            "code": 410,
        });
        assert!(matches!(
            event_step(event("ERROR", expired)),
            EventStep::ListAgain
        ));
    }
}

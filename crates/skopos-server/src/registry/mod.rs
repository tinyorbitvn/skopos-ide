//! The cluster registry (spec 5.10): every entry's files from a [`ClusterStore`], parsed and
//! checked here. A refused entry is left out and logged once by name, never with its content.

pub mod dev_folder;
pub mod entry;
pub mod memory;
pub mod production;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;

pub use entry::{
    is_entry_name, parse_entry, CredentialSpec, EntryFiles, EntryRefusal, EntryRules,
    FeatureOverrides, GroupGrant, RegistryEntry, CA_KEY, CONFIG_KEY, NAME_MAX, RENEWED_TOKEN_KEY,
    TOKEN_KEY,
};

/// Every entry's files by registry name (the `<name>` of `skopos-cluster-<name>`).
pub type RegistryFiles = Arc<BTreeMap<String, EntryFiles>>;

/// Where the entries are kept: memory or a folder here, Secrets in a pod (package F1).
pub trait ClusterStore: Send + Sync + 'static {
    /// The current files; the receiver sees every later change.
    fn watch(&self) -> watch::Receiver<RegistryFiles>;
}

/// The refusals already logged, so each is logged once while it lasts.
#[derive(Debug, Default)]
pub struct RefusalLog {
    shown: BTreeMap<String, String>,
}

impl RefusalLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// The lines to log for this round's refusals: the new ones and the changed ones. A name
    /// that is no longer refused is forgotten, so a later refusal of it is logged again.
    pub fn note(&mut self, refusals: &[EntryRefusal]) -> Vec<String> {
        let mut lines = Vec::new();
        let mut current = BTreeMap::new();
        for refusal in refusals {
            if self.shown.get(&refusal.name) != Some(&refusal.reason) {
                lines.push(refusal.to_string());
            }
            current.insert(refusal.name.clone(), refusal.reason.clone());
        }
        self.shown = current;
        lines
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The accepted entries of a store.
pub struct Registry {
    store: Arc<dyn ClusterStore>,
    rules: EntryRules,
    entries: Mutex<Arc<Vec<RegistryEntry>>>,
    refusals: Mutex<RefusalLog>,
}

impl Registry {
    /// Reads the store's files at once.
    pub fn new(store: Arc<dyn ClusterStore>, rules: EntryRules) -> Arc<Registry> {
        let registry = Arc::new(Registry {
            store,
            rules,
            entries: Mutex::new(Arc::new(Vec::new())),
            refusals: Mutex::new(RefusalLog::new()),
        });
        registry.reload();
        registry
    }

    /// The accepted entries, in name order.
    pub fn entries(&self) -> Arc<Vec<RegistryEntry>> {
        Arc::clone(&lock(&self.entries))
    }

    /// The store's files and their changes, for the task that follows the registry.
    pub fn watch_files(&self) -> watch::Receiver<RegistryFiles> {
        self.store.watch()
    }

    /// Parses the store's current files again; `true` when the accepted entries changed.
    pub fn reload(&self) -> bool {
        let files = self.store.watch().borrow().clone();
        let mut entries = Vec::new();
        let mut refusals = Vec::new();
        for (name, entry_files) in files.iter() {
            match parse_entry(name, entry_files, self.rules) {
                Ok(entry) => entries.push(entry),
                Err(refusal) => refusals.push(refusal),
            }
        }
        for line in lock(&self.refusals).note(&refusals) {
            tracing::warn!("{line}");
        }
        let mut current = lock(&self.entries);
        if **current == entries {
            return false;
        }
        *current = Arc::new(entries);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;

    use super::memory::MemoryClusterStore;
    use super::*;
    use crate::secret::SecretString;

    fn refusal(name: &str, reason: &str) -> EntryRefusal {
        EntryRefusal {
            name: name.to_string(),
            reason: reason.to_string(),
        }
    }

    fn in_cluster(display_name: &str) -> EntryFiles {
        EntryFiles {
            config_yaml: Some(format!(
                "displayName: {display_name}\ncredential:\n  kind: inCluster\ngroups: []\n"
            )),
            ..EntryFiles::default()
        }
    }

    #[test]
    fn each_refusal_is_logged_once_while_it_lasts() {
        let mut log = RefusalLog::new();
        let first = [refusal("prod", "kind aws needs credential.region")];
        assert_eq!(
            log.note(&first),
            vec![
                "the registry entry \"prod\" is left out: kind aws needs credential.region"
                    .to_string()
            ]
        );
        assert!(log.note(&first).is_empty());
        let changed = [refusal(
            "prod",
            "its config.yaml does not match the registry format",
        )];
        assert_eq!(log.note(&changed).len(), 1);
        assert!(log.note(&[]).is_empty());
        assert_eq!(log.note(&changed).len(), 1);
    }

    #[test]
    fn the_registry_leaves_refused_entries_out_and_follows_its_store() {
        let mut files = BTreeMap::new();
        files.insert("local".to_string(), in_cluster("Local"));
        files.insert(
            "broken".to_string(),
            EntryFiles {
                config_yaml: Some("credential: [".to_string()),
                token: Some(SecretString::new("broken-token-value")),
                ..EntryFiles::default()
            },
        );
        let store = Arc::new(MemoryClusterStore::new(files));
        let registry = Registry::new(store.clone(), EntryRules::STRICT);
        let names: Vec<String> = registry
            .entries()
            .iter()
            .map(|entry| entry.name.clone())
            .collect();
        assert_eq!(names, ["local"]);
        assert!(!registry.reload(), "nothing changed");
        store.set("other", in_cluster("Other"));
        assert!(registry.reload());
        assert_eq!(registry.entries().len(), 2);
        store.remove("local");
        assert!(registry.reload());
        let names: Vec<String> = registry
            .entries()
            .iter()
            .map(|entry| entry.name.clone())
            .collect();
        assert_eq!(names, ["other"]);
        store.replace_all(BTreeMap::new());
        assert!(registry.reload());
        assert!(registry.entries().is_empty());
    }

    #[tokio::test]
    async fn a_store_change_wakes_the_watcher() {
        let store = Arc::new(MemoryClusterStore::new(BTreeMap::new()));
        let registry = Registry::new(store.clone(), EntryRules::STRICT);
        let mut files = registry.watch_files();
        let _ = files.borrow_and_update();
        store.set("local", in_cluster("Local"));
        tokio::time::timeout(Duration::from_secs(5), files.changed())
            .await
            .expect("a change within 5 s")
            .expect("the store is open");
        assert!(registry.reload());
    }

    #[test]
    fn the_entry_keys_are_named_from_the_registry_module() {
        assert_eq!(crate::registry::CONFIG_KEY, "config.yaml");
        assert_eq!(crate::registry::CA_KEY, "ca.crt");
        assert_eq!(crate::registry::TOKEN_KEY, "token");
        assert_eq!(crate::registry::RENEWED_TOKEN_KEY, "renewed-token");
        assert_eq!(crate::registry::NAME_MAX, 48);
    }
}

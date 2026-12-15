//! Run-time options that are not in the configuration file.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::audit::{AuditSink, StdoutSink};
use crate::clock::{Clock, SystemClock};
use crate::commands::CommandTable;
use crate::credentials::{BuiltinCredentials, CredentialSource};
use crate::production::BackgroundTasks;
use crate::readiness::Readiness;
use crate::registry::memory::MemoryClusterStore;
use crate::registry::{ClusterStore, EntryRules};
use crate::sessions::memory::MemorySessionStore;
use crate::sessions::SessionStore;
use crate::transport::tabs::TabCloseHook;
use crate::users::settings::{MemorySettingsStore, SettingsStore};
use crate::users::DEFAULT_USERS_ROOT;

/// Intervals and timeouts. The defaults are the contract's; tests shorten them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timings {
    /// WebSocket heartbeat and ping interval (contracts 2.5: 20 s).
    pub heartbeat: Duration,
    /// How often sessions past a limit end and refreshes start (spec 5.5: 10 s).
    pub maintenance: Duration,
    /// Timeout of each request to the identity provider.
    pub provider_timeout: Duration,
    /// Wait between failed discovery attempts.
    pub discovery_retry: Duration,
    /// How often the discovery document and its keys are read again.
    pub rediscover: Duration,
    /// Longest wait for a tab's close hook.
    pub hook_timeout: Duration,
    /// Longest wait for a person's settings to be saved. The person's next core waits for
    /// the save, so a store that hangs must not hold it for ever.
    pub settings_save_timeout: Duration,
    /// How long a person's settings files must stay unchanged before the timed save saves
    /// them (spec 5.8: 5 s), on the server's clock.
    pub settings_quiet: Duration,
    /// How often the timed save looks at the settings files of every running core.
    pub settings_check: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            heartbeat: Duration::from_secs(20),
            maintenance: Duration::from_secs(10),
            provider_timeout: Duration::from_secs(10),
            discovery_retry: Duration::from_secs(5),
            rediscover: Duration::from_secs(3600),
            hook_timeout: Duration::from_secs(10),
            settings_save_timeout: Duration::from_secs(10),
            settings_quiet: Duration::from_secs(5),
            settings_check: Duration::from_secs(1),
        }
    }
}

pub struct ServerOptions {
    pub clock: Arc<dyn Clock>,
    pub audit_sink: Arc<dyn AuditSink>,
    pub session_store: Arc<dyn SessionStore>,
    pub timings: Timings,
    /// Reported as `version` in `SessionInfo`.
    pub version: String,
    /// `POD_NAME`, written to audit lines as `replica`.
    pub replica: Option<String>,
    /// `POD_NAMESPACE`; wave 2 keeps its records there.
    pub namespace: Option<String>,
    /// Runs when a tab's socket closes, after the server stopped what the tab owned.
    pub tab_close_hook: Option<TabCloseHook>,
    /// The commands of `POST /api/call/{command}`.
    pub commands: CommandTable,
    /// Where the registry's entries come from (`registry::production::cluster_store`).
    pub cluster_store: Arc<dyn ClusterStore>,
    /// What an entry may name besides the contract's rules; tests allow loopback `http`.
    pub entry_rules: EntryRules,
    /// Makes each entry's connection (`credentials::production::credentials`).
    pub credentials: Arc<dyn CredentialSource>,
    /// Keeps each person's settings between cores (`users::production::settings_store`).
    pub settings_store: Arc<dyn SettingsStore>,
    /// The folder of every person's files: `<users_root>/<person hash>/`.
    pub users_root: PathBuf,
    /// The gates `/readyz` waits for besides the provider.
    pub readiness: Readiness,
    /// Tasks the production parts started; aborted when the server shuts down.
    pub background: BackgroundTasks,
}

impl ServerOptions {
    pub fn new() -> Self {
        Self {
            clock: Arc::new(SystemClock),
            audit_sink: Arc::new(StdoutSink),
            session_store: Arc::new(MemorySessionStore::new()),
            timings: Timings::default(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            replica: None,
            namespace: None,
            tab_close_hook: None,
            commands: CommandTable::web(),
            cluster_store: Arc::new(MemoryClusterStore::new(BTreeMap::new())),
            entry_rules: EntryRules::STRICT,
            credentials: Arc::new(BuiltinCredentials::new(None)),
            settings_store: Arc::new(MemorySettingsStore::new()),
            users_root: PathBuf::from(DEFAULT_USERS_ROOT),
            readiness: Readiness::new(),
            background: BackgroundTasks::new(),
        }
    }
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self::new()
    }
}

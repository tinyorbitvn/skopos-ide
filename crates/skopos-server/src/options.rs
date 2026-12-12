//! Run-time options that are not in the configuration file.

use std::sync::Arc;
use std::time::Duration;

use crate::audit::{AuditSink, StdoutSink};
use crate::clock::{Clock, SystemClock};
use crate::commands::CommandTable;
use crate::sessions::memory::MemorySessionStore;
use crate::sessions::SessionStore;
use crate::transport::tabs::TabCloseHook;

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
    /// Runs when a tab's socket closes; wave 2 stops what the tab owned there.
    pub tab_close_hook: Option<TabCloseHook>,
    /// The commands of `POST /api/call/{command}`; wave 2 registers its own here.
    pub commands: CommandTable,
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
            commands: CommandTable::wave_one(),
        }
    }
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self::new()
    }
}

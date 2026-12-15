//! What every handler shares.

use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use axum_extra::extract::cookie::Key;
use chrono::TimeDelta;

use crate::audit::Audit;
use crate::clock::Clock;
use crate::commands::CommandTable;
use crate::config::{LoadedConfig, ServerConfig};
use crate::oidc::http::{OidcHttp, OidcHttpError};
use crate::oidc::provider::ProviderSlot;
use crate::oidc::refresh::Refresher;
use crate::options::{ServerOptions, Timings};
use crate::production::BackgroundTasks;
use crate::readiness::Readiness;
use crate::secret::SecretString;
use crate::sessions::{SessionLimits, Sessions};
use crate::transport::origin_log::OriginLog;
use crate::transport::tabs::TabRegistry;
use crate::users::clusters::Prefixes;
use crate::users::{tab_close_hook, Users, UsersConfig, UsersParts, UsersSlot};

#[derive(Clone)]
pub struct AppState(Arc<ServerInner>);

pub struct ServerInner {
    pub config: ServerConfig,
    pub public_origin: String,
    /// Derived from `cookie-key`; encrypts the login cookie.
    pub cookie_key: Key,
    pub client_secret: SecretString,
    pub clock: Arc<dyn Clock>,
    pub audit: Audit,
    pub sessions: Arc<Sessions>,
    pub tabs: TabRegistry,
    pub users: Arc<Users>,
    pub origin_log: OriginLog,
    pub commands: CommandTable,
    pub http: OidcHttp,
    pub provider: ProviderSlot,
    pub refresher: Refresher,
    pub timings: Timings,
    pub version: String,
    pub replica: Option<String>,
    pub namespace: Option<String>,
    pub readiness: Readiness,
    pub background: BackgroundTasks,
}

impl Deref for AppState {
    type Target = ServerInner;

    fn deref(&self) -> &ServerInner {
        &self.0
    }
}

impl AppState {
    pub fn new(loaded: LoadedConfig, options: ServerOptions) -> Result<Self, OidcHttpError> {
        let LoadedConfig {
            config,
            public_origin,
            secrets,
        } = loaded;
        let audit = Audit::new(
            options.audit_sink,
            Arc::clone(&options.clock),
            options.replica.clone(),
        );
        let limits = SessionLimits {
            idle: TimeDelta::minutes(i64::from(config.session.idle_minutes)),
            absolute: TimeDelta::hours(i64::from(config.session.max_hours)),
            per_user: usize::try_from(config.limits.sessions_per_user).unwrap_or(usize::MAX),
        };
        let sessions = Arc::new(Sessions::new(
            options.session_store,
            Arc::clone(&options.clock),
            audit.clone(),
            limits,
        ));
        let slot: UsersSlot = Arc::new(OnceLock::new());
        let tabs = TabRegistry::new(
            Some(tab_close_hook(Arc::clone(&slot), options.tab_close_hook)),
            options.timings.hook_timeout,
        );
        let users = Arc::new(Users::new(UsersParts {
            config: UsersConfig {
                root: options.users_root,
                prefixes: Prefixes {
                    user: config.oidc.username_prefix.clone(),
                    group: config.oidc.groups_prefix.clone(),
                },
                features: config.features.clone(),
                limits: config.limits.clone(),
                settings_save_timeout: options.timings.settings_save_timeout,
                settings_quiet: options.timings.settings_quiet,
                settings_check: options.timings.settings_check,
            },
            clock: Arc::clone(&options.clock),
            cluster_store: options.cluster_store,
            entry_rules: options.entry_rules,
            credentials: options.credentials,
            settings: options.settings_store,
            tabs: tabs.clone(),
        }));
        let _ = slot.set(Arc::downgrade(&users));
        let http = OidcHttp::new(options.timings.provider_timeout)?;
        Ok(Self(Arc::new(ServerInner {
            cookie_key: Key::derive_from(&secrets.cookie_key),
            client_secret: secrets.client_secret,
            config,
            public_origin,
            clock: options.clock,
            audit,
            sessions,
            tabs,
            users,
            origin_log: OriginLog::new(),
            commands: options.commands,
            http,
            provider: ProviderSlot::new(),
            refresher: Refresher::new(),
            timings: options.timings,
            version: options.version,
            replica: options.replica,
            namespace: options.namespace,
            readiness: options.readiness,
            background: options.background,
        })))
    }

    /// The provider's discovery document has been read and every store is in sync.
    pub fn is_ready(&self) -> bool {
        self.provider.get().is_some() && self.readiness.all_ready()
    }

    /// `publicUrl` without a trailing slash (it has no path).
    pub fn public_url(&self) -> &str {
        &self.public_origin
    }
}

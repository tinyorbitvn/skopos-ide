//! The server's production parts. `main.rs` asks each module for its own through one function:
//! `registry::production::cluster_store`, `credentials::production::credentials`,
//! `sessions::production::session_store` and `users::production::settings_store`. Packages F1
//! and F2 replace those functions' bodies (and add child modules under them); this file stays.

use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures::future::BoxFuture;
use futures::FutureExt;
use tokio::task::JoinHandle;

use crate::clock::{Clock, SystemClock};
use crate::config::ServerConfig;
use crate::credentials::in_cluster::InClusterEnv;
use crate::options::ServerOptions;
use crate::readiness::Readiness;
use crate::users::DEFAULT_USERS_ROOT;
use crate::{credentials, registry, sessions, users};

/// A folder of registry entries for a run outside a pod (one sub-folder per cluster).
pub const DEV_REGISTRY_ENV: &str = "SKOPOS_SERVER_DEV_REGISTRY";
/// The folder of every person's files; [`DEFAULT_USERS_ROOT`] when unset.
pub const USERS_ROOT_ENV: &str = "SKOPOS_SERVER_USERS_ROOT";
pub const POD_NAME_ENV: &str = "POD_NAME";
pub const POD_NAMESPACE_ENV: &str = "POD_NAMESPACE";

/// Why a production part did not start. Never holds a token or a file's content.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{part}: {message}")]
pub struct StartError {
    pub part: &'static str,
    pub message: String,
}

impl StartError {
    pub fn new(part: &'static str, message: impl Into<String>) -> Self {
        Self {
            part,
            message: message.into(),
        }
    }
}

/// What a late job gets: parts that `AppState::new` makes after the production parts.
#[derive(Clone)]
pub struct LateParts {
    pub users: Arc<users::Users>,
    pub clock: Arc<dyn Clock>,
}

type LateJob = Box<dyn FnOnce(LateParts) -> BoxFuture<'static, ()> + Send>;

#[derive(Default)]
struct Tasks {
    /// The production parts' own tasks (`spawn`): the server aborts them last.
    parts: Vec<JoinHandle<()>>,
    /// Late jobs that run: aborted with the server's own tasks, before the cores stop.
    late: Vec<JoinHandle<()>>,
    /// Late jobs registered before the server started them.
    waiting: Vec<LateJob>,
    /// Set by `start_late`: a job registered while it is set starts at once.
    started: Option<LateParts>,
    /// Set by `stop_late`: a job registered from then on never runs.
    stopped: bool,
}

/// Tasks the production parts start (watches, a store's own writer), and late jobs: work that
/// needs the people's parts, which exist only once the server made its state. The server
/// aborts them when it shuts down.
#[derive(Clone, Default)]
pub struct BackgroundTasks {
    tasks: Arc<Mutex<Tasks>>,
}

fn lock(tasks: &Mutex<Tasks>) -> MutexGuard<'_, Tasks> {
    tasks.lock().unwrap_or_else(PoisonError::into_inner)
}

impl BackgroundTasks {
    pub fn new() -> Self {
        Self::default()
    }

    /// A task of a production part. At the server's stop it is aborted last, after every
    /// person's settings were saved, so a store's own task is alive for the last saves.
    pub fn spawn<F>(&self, task: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let handle = tokio::spawn(task);
        lock(&self.tasks).parts.push(handle);
    }

    /// Registers a job that needs [`LateParts`]. Purpose: package F1's status check and token
    /// renewal read `Users::providers()` and the registry, without a second credential source.
    /// `server::start` starts the jobs registered before it, right after `AppState::new`; a
    /// job registered after that starts at once, and one registered after the server's stop
    /// never runs.
    ///
    /// A late job counts as one of the server's own tasks for the stop order: it reads
    /// connections and the registry, which no save needs, and a renewal that ran while the
    /// cores stop could hand a stopping core a connection. So it is aborted before the cores
    /// stop, with the maintenance and follow tasks; the tasks of `spawn` are aborted last.
    pub fn spawn_late<F, Fut>(&self, job: F)
    where
        F: FnOnce(LateParts) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let job: LateJob = Box::new(move |parts| job(parts).boxed());
        let parts = {
            let mut tasks = lock(&self.tasks);
            if tasks.stopped {
                return;
            }
            match tasks.started.clone() {
                Some(parts) => parts,
                None => {
                    tasks.waiting.push(job);
                    return;
                }
            }
        };
        self.run_late(vec![job], parts);
    }

    /// Starts the waiting late jobs with `parts`, and those registered from now on. Called
    /// once, by `server::start`, right after `AppState::new`.
    pub(crate) fn start_late(&self, parts: LateParts) {
        let waiting = {
            let mut tasks = lock(&self.tasks);
            if tasks.stopped || tasks.started.is_some() {
                return;
            }
            tasks.started = Some(parts.clone());
            std::mem::take(&mut tasks.waiting)
        };
        self.run_late(waiting, parts);
    }

    /// Aborts the late jobs; one registered from now on never runs.
    pub(crate) fn stop_late(&self) {
        // The jobs and parts taken out are dropped at the end, outside the lock.
        let (late, _waiting, _started) = {
            let mut tasks = lock(&self.tasks);
            tasks.stopped = true;
            (
                std::mem::take(&mut tasks.late),
                std::mem::take(&mut tasks.waiting),
                tasks.started.take(),
            )
        };
        for task in late {
            task.abort();
        }
    }

    /// Aborts every task: the late jobs, then the production parts' own tasks.
    pub fn abort_all(&self) {
        self.stop_late();
        let parts = std::mem::take(&mut lock(&self.tasks).parts);
        for task in parts {
            task.abort();
        }
    }

    /// Calls each job outside the lock, then keeps its task, or aborts it when the server
    /// stopped meanwhile.
    fn run_late(&self, jobs: Vec<LateJob>, parts: LateParts) {
        for job in jobs {
            let handle = tokio::spawn(job(parts.clone()));
            let mut tasks = lock(&self.tasks);
            if tasks.stopped {
                handle.abort();
            } else {
                tasks.late.push(handle);
            }
        }
    }
}

/// Reads one variable of the process environment.
pub type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// What every production part may read. Built once in `main.rs`.
pub struct ProductionEnv {
    pub config: ServerConfig,
    /// `POD_NAMESPACE`: set in a pod, where the stores live in this namespace.
    pub namespace: Option<String>,
    /// `POD_NAME`.
    pub replica: Option<String>,
    /// `SKOPOS_SERVER_DEV_REGISTRY`; read only when `namespace` is unset.
    pub dev_registry: Option<PathBuf>,
    pub users_root: PathBuf,
    /// The pod's API server and ServiceAccount files.
    pub in_cluster: Option<InClusterEnv>,
    pub clock: Arc<dyn Clock>,
    pub readiness: Readiness,
    pub background: BackgroundTasks,
    lookup: EnvLookup,
}

impl ProductionEnv {
    pub fn from_env(config: &ServerConfig) -> ProductionEnv {
        Self::from_lookup(config, Arc::new(|name: &str| std::env::var(name).ok()))
    }

    /// An empty value counts as unset.
    pub fn from_lookup(config: &ServerConfig, lookup: EnvLookup) -> ProductionEnv {
        let value = |name: &str| lookup(name).filter(|value| !value.is_empty());
        let namespace = value(POD_NAMESPACE_ENV);
        let replica = value(POD_NAME_ENV);
        let dev_registry = value(DEV_REGISTRY_ENV).map(PathBuf::from);
        let users_root =
            value(USERS_ROOT_ENV).map_or_else(|| PathBuf::from(DEFAULT_USERS_ROOT), PathBuf::from);
        let in_cluster = InClusterEnv::from_lookup(&value);
        ProductionEnv {
            config: config.clone(),
            namespace,
            replica,
            dev_registry,
            users_root,
            in_cluster,
            clock: Arc::new(SystemClock),
            readiness: Readiness::new(),
            background: BackgroundTasks::new(),
            lookup,
        }
    }

    /// A variable of the process environment; empty counts as unset.
    pub fn var(&self, name: &str) -> Option<String> {
        (self.lookup)(name).filter(|value| !value.is_empty())
    }
}

/// The server's options with every production part.
pub async fn server_options(env: &ProductionEnv) -> Result<ServerOptions, StartError> {
    let mut options = ServerOptions::new();
    options.clock = Arc::clone(&env.clock);
    options.replica = env.replica.clone();
    options.namespace = env.namespace.clone();
    options.users_root = env.users_root.clone();
    options.readiness = env.readiness.clone();
    options.background = env.background.clone();
    options.cluster_store = registry::production::cluster_store(env).await?;
    options.credentials = credentials::production::credentials(env).await?;
    options.session_store = sessions::production::session_store(env).await?;
    options.settings_store = users::production::settings_store(env).await?;
    Ok(options)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    const MINIMAL: &str = "publicUrl: https://skopos.example.com\noidc:\n  issuerUrl: https://idp.example.com\n  clientId: skopos-web\n";

    fn env_with(vars: &[(&str, &str)]) -> ProductionEnv {
        let config = ServerConfig::from_yaml(MINIMAL, "config.yaml").expect("config");
        let vars: BTreeMap<String, String> = vars
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        ProductionEnv::from_lookup(&config, Arc::new(move |name: &str| vars.get(name).cloned()))
    }

    #[test]
    fn the_environment_names_the_pod_and_the_folders() {
        let outside = env_with(&[(POD_NAME_ENV, "")]);
        assert_eq!(outside.namespace, None);
        assert_eq!(outside.replica, None, "empty counts as unset");
        assert_eq!(outside.users_root, PathBuf::from(DEFAULT_USERS_ROOT));
        assert_eq!(outside.in_cluster, None);
        let pod = env_with(&[
            (POD_NAMESPACE_ENV, "skopos"),
            (POD_NAME_ENV, "skopos-web-0"),
            (USERS_ROOT_ENV, "/data/users"),
            ("KUBERNETES_SERVICE_HOST", "10.96.0.1"),
            ("KUBERNETES_SERVICE_PORT", "443"),
        ]);
        assert_eq!(pod.namespace.as_deref(), Some("skopos"));
        assert_eq!(pod.replica.as_deref(), Some("skopos-web-0"));
        assert_eq!(pod.users_root, PathBuf::from("/data/users"));
        assert_eq!(
            pod.in_cluster
                .as_ref()
                .map(|in_cluster| in_cluster.server.as_str()),
            Some("https://10.96.0.1:443")
        );
        assert_eq!(pod.var(POD_NAMESPACE_ENV).as_deref(), Some("skopos"));
        assert_eq!(pod.var("UNSET_FOR_THIS_TEST"), None);
    }

    #[tokio::test]
    async fn the_dev_registry_is_read_outside_a_pod_only() {
        let dir = tempfile::tempdir().expect("temp dir");
        let alpha = dir.path().join("alpha");
        std::fs::create_dir_all(&alpha).expect("folder");
        std::fs::write(
            alpha.join("config.yaml"),
            "credential:\n  kind: inCluster\n",
        )
        .expect("config");
        let folder = dir.path().display().to_string();

        let outside = env_with(&[(DEV_REGISTRY_ENV, folder.as_str())]);
        let options = server_options(&outside).await.expect("options");
        let names: Vec<String> = options
            .cluster_store
            .watch()
            .borrow()
            .keys()
            .cloned()
            .collect();
        assert_eq!(names, ["alpha"]);
        assert!(outside.readiness.all_ready());
        assert_eq!(outside.readiness.pending(), Vec::<&str>::new());

        let pod = env_with(&[
            (DEV_REGISTRY_ENV, folder.as_str()),
            (POD_NAMESPACE_ENV, "skopos"),
        ]);
        let options = server_options(&pod).await.expect("options");
        assert!(options.cluster_store.watch().borrow().is_empty());
        assert_eq!(options.namespace.as_deref(), Some("skopos"));

        let missing = dir.path().join("missing").display().to_string();
        let refused = server_options(&env_with(&[(DEV_REGISTRY_ENV, missing.as_str())]))
            .await
            .err()
            .expect("a missing folder is refused");
        assert_eq!(refused.part, "registry");
    }
}

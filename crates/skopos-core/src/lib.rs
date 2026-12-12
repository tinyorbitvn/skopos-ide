#[cfg(feature = "desktop")]
pub mod agents;
pub mod app_core;
pub mod app_info;
pub mod auth_providers;
pub mod blocking;
pub mod catalog;
#[cfg(feature = "desktop")]
pub mod cloud;
pub mod cluster;
#[cfg(feature = "desktop")]
pub(crate) mod cluster_env;
pub mod endpoint;
pub mod error;
pub mod external_url;
pub mod graph;
#[cfg(feature = "desktop")]
pub mod helm;
pub mod kubeconfig;
pub mod map_export;
pub mod metrics;
pub mod navigation;
mod netpol;
pub mod openapi;
pub mod paths;
pub mod policy;
pub mod portforward;
pub mod prefs;
#[cfg(feature = "desktop")]
pub mod process;
pub(crate) mod progress;
pub mod quit;
pub mod reachability;
pub mod resources;
pub mod save_file;
pub mod secrets;
pub mod sessions;
#[cfg(feature = "desktop")]
pub mod shell_env;
pub mod store;
mod subscriptions;
pub mod terminal_env;
pub mod tool_name;
pub mod tool_versions;
#[cfg(feature = "desktop")]
pub mod tools;
pub mod topology;
pub mod tunnels;
pub mod ui_state;
pub mod updates;
pub mod windows;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert!(!super::VERSION.is_empty());
    }
}

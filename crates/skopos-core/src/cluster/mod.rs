//! Cluster connections.

mod connect;
mod control_plane;
mod distribution;
#[cfg(feature = "desktop")]
mod exec_auth;
mod exec_command;
mod identity;
mod manager;
mod raw;
mod sign_in;
mod state;

#[cfg(feature = "desktop")]
pub(crate) use connect::prepare_kubeconfig;
pub use connect::ConnectTimeouts;
pub(crate) use connect::ProxyOrigin;
#[cfg(feature = "desktop")]
pub(crate) use connect::{with_proxy_url, write_proxy_url};
pub use control_plane::{
    ApiServer, ControlPlane, ControlPlaneComponent, HealthCheck, HealthState, Leader, PodCounts,
};
pub use distribution::detect_distribution;
pub(crate) use exec_command::ExecConsent;
#[cfg(feature = "desktop")]
pub(crate) use exec_command::{exec_command, ExecCommand};
pub use exec_command::{ExecCommandKind, ExecEnvVar, ExecRequest, ExecRequestDetails};
pub use identity::{ClientIdentity, Impersonation};
pub(crate) use manager::{ClusterManager, HeldExec};
pub use manager::{ConnectionLogEntry, LogLevel};
pub(crate) use raw::get_raw;
pub use sign_in::SignInPrompt;
pub use state::{ClusterInfo, ConnectionState, FailureKind};

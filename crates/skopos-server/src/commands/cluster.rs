//! The web's `cluster` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/cluster.rs`. Package F3b registers them.

use super::CommandTable;

/// Commands of this file that the desktop does not have.
pub const WEB_ONLY: &[&str] = &[];
/// Desktop commands of this file that the web never registers.
pub const LEFT_OUT: &[&str] = &[
    "cluster_exec_allow",
    "cluster_exec_forget",
    "cluster_exec_request",
    "cluster_exec_request_details",
    "cluster_sign_in",
];

/// Adds this file's commands to `table`.
pub fn register(_table: &mut CommandTable) {}

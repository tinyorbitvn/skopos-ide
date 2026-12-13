//! The web's `actions` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/actions.rs`. Package F3a registers them.

use super::CommandTable;

/// Commands of this file that the desktop does not have.
pub const WEB_ONLY: &[&str] = &[];
/// Desktop commands of this file that the web never registers.
pub const LEFT_OUT: &[&str] = &["service_account_kubeconfig_save"];

/// Adds this file's commands to `table`.
pub fn register(_table: &mut CommandTable) {}

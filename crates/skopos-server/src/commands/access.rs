//! The web's `access` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/access.rs`. Package F3a registers them.

use super::CommandTable;

/// Commands of this file that the desktop does not have.
pub const WEB_ONLY: &[&str] = &[];
/// Desktop commands of this file that the web never registers.
pub const LEFT_OUT: &[&str] = &["cert_user_create_start", "cert_user_create_cancel"];

/// Adds this file's commands to `table`.
pub fn register(_table: &mut CommandTable) {}

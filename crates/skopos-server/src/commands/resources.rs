//! The web's `resources` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/resources.rs`. Package F3a registers them.

use super::CommandTable;

/// Commands of this file that the desktop does not have.
pub const WEB_ONLY: &[&str] = &[];
/// Desktop commands of this file that the web never registers.
pub const LEFT_OUT: &[&str] = &[];

/// Adds this file's commands to `table`.
pub fn register(_table: &mut CommandTable) {}

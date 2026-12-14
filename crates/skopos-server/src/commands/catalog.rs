//! The web's `catalog` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/catalog.rs`. This file registers `catalog_list`; package
//! F3b registers the rest.

use serde_json::Value;

use super::args::to_result;
use super::{CallContext, CommandResult, CommandSpec, CommandTable};

/// Commands of this file that the desktop does not have.
pub const WEB_ONLY: &[&str] = &[];
/// Desktop commands of this file that the web never registers: on the web the registry is
/// the only source of clusters, and a pasted kubeconfig would put a personal credential on the
/// server.
pub const LEFT_OUT: &[&str] = &["catalog_add_pasted", "catalog_remove_pasted"];

/// Adds this file's commands to `table`.
pub fn register(table: &mut CommandTable) {
    table.register("catalog_list", CommandSpec::new(catalog_list));
}

/// The caller's clusters: the registry entries that share a group with them.
async fn catalog_list(context: CallContext, _args: Value) -> CommandResult {
    let person = context.person().await?;
    to_result(&person.core().catalog_list())
}

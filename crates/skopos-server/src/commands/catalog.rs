//! The web's `catalog` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/catalog.rs`. The catalog is the caller's own: the registry
//! entries that share a group with them. The folder tree is saved in their own store, so
//! its commands declare no audit line.

use serde::Deserialize;
use serde_json::Value;
use skopos_core::blocking::blocking;
use skopos_core::kubeconfig::ClusterId;

use super::args::{answer, parse_args, to_result};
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
    table.register("catalog_warnings", CommandSpec::new(catalog_warnings));
    table.register("catalog_folders", CommandSpec::new(catalog_folders));
    table.register(
        "catalog_folder_create",
        CommandSpec::new(catalog_folder_create),
    );
    table.register(
        "catalog_folder_rename",
        CommandSpec::new(catalog_folder_rename),
    );
    table.register("catalog_folder_move", CommandSpec::new(catalog_folder_move));
    table.register(
        "catalog_folder_delete",
        CommandSpec::new(catalog_folder_delete),
    );
    table.register(
        "catalog_cluster_place",
        CommandSpec::new(catalog_cluster_place),
    );
}

/// The caller's clusters: the registry entries that share a group with them.
async fn catalog_list(context: CallContext, _args: Value) -> CommandResult {
    let person = context.person().await?;
    to_result(&person.core().catalog_list())
}

/// The kubeconfig sync's warnings; a registry list has none.
async fn catalog_warnings(context: CallContext, _args: Value) -> CommandResult {
    let person = context.person().await?;
    to_result(&person.core().catalog_warnings())
}

async fn catalog_folders(context: CallContext, _args: Value) -> CommandResult {
    let person = context.person().await?;
    to_result(&person.core().catalog_folders())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateArgs {
    parent: Option<String>,
    name: String,
}

async fn catalog_folder_create(context: CallContext, args: Value) -> CommandResult {
    let CreateArgs { parent, name } = parse_args(&args)?;
    let person = context.person().await?;
    let core = person.core().clone();
    answer(blocking(move || core.catalog_folder_create(parent.as_deref(), &name)).await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenameArgs {
    id: String,
    name: String,
}

async fn catalog_folder_rename(context: CallContext, args: Value) -> CommandResult {
    let RenameArgs { id, name } = parse_args(&args)?;
    let person = context.person().await?;
    let core = person.core().clone();
    answer(blocking(move || core.catalog_folder_rename(&id, &name)).await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MoveArgs {
    id: String,
    parent: Option<String>,
}

async fn catalog_folder_move(context: CallContext, args: Value) -> CommandResult {
    let MoveArgs { id, parent } = parse_args(&args)?;
    let person = context.person().await?;
    let core = person.core().clone();
    answer(blocking(move || core.catalog_folder_move(&id, parent.as_deref())).await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteArgs {
    id: String,
}

async fn catalog_folder_delete(context: CallContext, args: Value) -> CommandResult {
    let DeleteArgs { id } = parse_args(&args)?;
    let person = context.person().await?;
    let core = person.core().clone();
    answer(blocking(move || core.catalog_folder_delete(&id)).await)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlaceArgs {
    cluster: ClusterId,
    folder: Option<String>,
}

/// Puts one of the caller's clusters in a folder; core answers `no cluster <id>` for a
/// cluster that is not in their list.
async fn catalog_cluster_place(context: CallContext, args: Value) -> CommandResult {
    let PlaceArgs { cluster, folder } = parse_args(&args)?;
    let person = context.person().await?;
    let core = person.core().clone();
    answer(blocking(move || core.catalog_cluster_place(&cluster, folder.as_deref())).await)
}

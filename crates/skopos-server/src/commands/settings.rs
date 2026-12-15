//! The web's `settings` commands, named and shaped as the desktop's
//! `crates/skopos-app/src/commands/settings.rs`. Each reads or writes the caller's own store,
//! so none declares an audit line. The store applies the web's settings policy on every
//! save: what would make the server dial an address, read its files or keep a terminal
//! variable is reset.

use serde::Deserialize;
use serde_json::Value;
use skopos_core::blocking::blocking;
use skopos_core::kubeconfig::ClusterId;
use skopos_core::prefs::{ClusterSettings, Prefs};

use super::args::{answer, parse_args, to_result};
use super::{CallContext, CommandResult, CommandSpec, CommandTable};

/// Commands of this file that the desktop does not have.
pub const WEB_ONLY: &[&str] = &[];
/// Desktop commands of this file that the web never registers: secret terminal variables
/// live in the desktop's keychain, and the web keeps no terminal variable (its settings
/// policy resets `terminalEnv`).
pub const LEFT_OUT: &[&str] = &["terminal_env_secrets_saved", "terminal_env_secrets_set"];

/// Adds this file's commands to `table`.
pub fn register(table: &mut CommandTable) {
    table.register(
        "cluster_settings_get",
        CommandSpec::new(cluster_settings_get),
    );
    table.register(
        "cluster_settings_set",
        CommandSpec::new(cluster_settings_set),
    );
    table.register("hotbar_get", CommandSpec::new(hotbar_get));
    table.register("hotbar_set", CommandSpec::new(hotbar_set));
    table.register("prefs_get", CommandSpec::new(prefs_get));
    table.register("prefs_set", CommandSpec::new(prefs_set));
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdArgs {
    id: ClusterId,
}

/// The caller's settings of one cluster; the defaults for one they never set.
async fn cluster_settings_get(context: CallContext, args: Value) -> CommandResult {
    let IdArgs { id } = parse_args(&args)?;
    let person = context.person().await?;
    to_result(&person.core().cluster_settings_get(&id))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingsArgs {
    id: ClusterId,
    settings: ClusterSettings,
}

async fn cluster_settings_set(context: CallContext, args: Value) -> CommandResult {
    let SettingsArgs { id, settings } = parse_args(&args)?;
    let person = context.person().await?;
    let core = person.core().clone();
    answer(blocking(move || core.cluster_settings_set(&id, settings)).await)
}

/// The caller's pinned clusters that are in their list now.
async fn hotbar_get(context: CallContext, _args: Value) -> CommandResult {
    let person = context.person().await?;
    to_result(&person.core().hotbar_get())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HotbarArgs {
    ids: Vec<ClusterId>,
}

async fn hotbar_set(context: CallContext, args: Value) -> CommandResult {
    let HotbarArgs { ids } = parse_args(&args)?;
    let person = context.person().await?;
    let core = person.core().clone();
    answer(blocking(move || core.hotbar_set(ids)).await)
}

async fn prefs_get(context: CallContext, _args: Value) -> CommandResult {
    let person = context.person().await?;
    to_result(&person.core().prefs_get())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrefsArgs {
    prefs: Prefs,
}

async fn prefs_set(context: CallContext, args: Value) -> CommandResult {
    let PrefsArgs { prefs } = parse_args(&args)?;
    let person = context.person().await?;
    let core = person.core().clone();
    answer(blocking(move || core.prefs_set(prefs)).await)
}

use skopos_core::blocking::blocking;
use skopos_core::error::IpcError;
use skopos_core::kubeconfig::ClusterId;
use skopos_core::prefs::{ClusterSettings, Prefs, TerminalEnvVar};
use skopos_core::terminal_env::TerminalEnvSecret;
use tauri::State;

use crate::state::AppState;

#[tauri::command]
pub async fn cluster_settings_get(
    state: State<'_, AppState>,
    id: ClusterId,
) -> Result<ClusterSettings, IpcError> {
    Ok(state.core.cluster_settings_get(&id))
}

#[tauri::command]
pub async fn cluster_settings_set(
    state: State<'_, AppState>,
    id: ClusterId,
    settings: ClusterSettings,
) -> Result<(), IpcError> {
    let core = state.core.clone();
    blocking(move || core.cluster_settings_set(&id, settings)).await
}

#[tauri::command]
pub async fn terminal_env_secrets_saved(
    state: State<'_, AppState>,
    cluster_id: ClusterId,
) -> Result<Vec<String>, IpcError> {
    // The keychain can wait on its user, so it is not asked on an async thread.
    let core = state.core.clone();
    blocking(move || core.terminal_env_secrets_saved(&cluster_id)).await
}

#[tauri::command]
pub async fn terminal_env_secrets_set(
    state: State<'_, AppState>,
    cluster_id: ClusterId,
    env: Vec<TerminalEnvVar>,
    values: Vec<TerminalEnvSecret>,
) -> Result<(), IpcError> {
    let core = state.core.clone();
    blocking(move || core.terminal_env_secrets_set(&cluster_id, env, values)).await
}

#[tauri::command]
pub async fn hotbar_get(state: State<'_, AppState>) -> Result<Vec<ClusterId>, IpcError> {
    Ok(state.core.hotbar_get())
}

#[tauri::command]
pub async fn hotbar_set(state: State<'_, AppState>, ids: Vec<ClusterId>) -> Result<(), IpcError> {
    let core = state.core.clone();
    blocking(move || core.hotbar_set(ids)).await
}

#[tauri::command]
pub async fn prefs_get(state: State<'_, AppState>) -> Result<Prefs, IpcError> {
    Ok(state.core.prefs_get())
}

#[tauri::command]
pub async fn prefs_set(state: State<'_, AppState>, prefs: Prefs) -> Result<(), IpcError> {
    let core = state.core.clone();
    blocking(move || core.prefs_set(prefs)).await
}

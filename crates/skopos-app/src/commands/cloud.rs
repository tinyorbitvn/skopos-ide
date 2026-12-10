//! The cloud wizard and Sign in again (cloud wizard spec §5.2). Everything happens in core;
//! runs and prepared imports belong to the calling window.

use skopos_core::cloud::{
    AwsAccount, AwsConfigView, AwsProfile, AwsProfileSave, AwsSsoSession, AzureSubscription,
    CloudCluster, CloudProvider, CloudRunEvent, CloudTool, CloudToolStatus, ClusterSignIn,
    DiscoverRequest, Discovery, GcpConfiguration, GcpProject, ImportItem, ImportOutcome,
    PreparedCluster, SignInStatus, SignInTarget,
};
use skopos_core::error::IpcError;
use skopos_core::kubeconfig::ClusterId;
use tauri::ipc::Channel;
use tauri::{State, WebviewWindow};
use tokio::sync::mpsc;

use crate::state::AppState;

const RUN_BACKLOG: usize = 64;

/// Hands a run's events to the window. A run whose window is gone ends with its window
/// (`subscriptions_stop_owned`), so the forward just stops.
fn forward(mut rx: mpsc::Receiver<CloudRunEvent>, channel: Channel<CloudRunEvent>) {
    tauri::async_runtime::spawn(async move {
        while let Some(event) = rx.recv().await {
            if channel.send(event).is_err() {
                break;
            }
        }
    });
}

#[tauri::command]
pub async fn cloud_tools(
    state: State<'_, AppState>,
    provider: CloudProvider,
) -> Result<Vec<CloudToolStatus>, IpcError> {
    Ok(state.core.cloud_tools(provider).await)
}

#[tauri::command]
pub async fn cloud_aws_config(state: State<'_, AppState>) -> Result<AwsConfigView, IpcError> {
    state.core.cloud_aws_config().await
}

#[tauri::command]
pub async fn cloud_aws_session_save(
    state: State<'_, AppState>,
    session: AwsSsoSession,
) -> Result<AwsConfigView, IpcError> {
    state.core.cloud_aws_session_save(session).await
}

#[tauri::command]
pub async fn cloud_sign_in_status(
    state: State<'_, AppState>,
    target: SignInTarget,
) -> Result<SignInStatus, IpcError> {
    state.core.cloud_sign_in_status(target).await
}

#[tauri::command]
pub async fn cloud_sign_in(
    window: WebviewWindow,
    state: State<'_, AppState>,
    target: SignInTarget,
    on_event: Channel<CloudRunEvent>,
) -> Result<String, IpcError> {
    let (tx, rx) = mpsc::channel(RUN_BACKLOG);
    let run = state
        .core
        .cloud_sign_in(target, window.label().to_owned(), tx)
        .await?;
    forward(rx, on_event);
    Ok(run)
}

#[tauri::command]
pub async fn cloud_run_cancel(state: State<'_, AppState>, run_id: String) -> Result<(), IpcError> {
    state.core.cloud_run_cancel(&run_id);
    Ok(())
}

#[tauri::command]
pub async fn cloud_aws_accounts(
    state: State<'_, AppState>,
    session: String,
) -> Result<Vec<AwsAccount>, IpcError> {
    state.core.cloud_aws_accounts(session).await
}

#[tauri::command]
pub async fn cloud_aws_roles(
    state: State<'_, AppState>,
    session: String,
    account_id: String,
) -> Result<Vec<String>, IpcError> {
    state.core.cloud_aws_roles(session, account_id).await
}

#[tauri::command]
pub async fn cloud_aws_profile_save(
    state: State<'_, AppState>,
    profile: AwsProfileSave,
) -> Result<AwsProfile, IpcError> {
    state.core.cloud_aws_profile_save(profile).await
}

#[tauri::command]
pub async fn cloud_aws_regions(
    state: State<'_, AppState>,
    profile: String,
) -> Result<Vec<String>, IpcError> {
    state.core.cloud_aws_regions(profile).await
}

#[tauri::command]
pub async fn cloud_azure_subscriptions(
    state: State<'_, AppState>,
) -> Result<Vec<AzureSubscription>, IpcError> {
    state.core.cloud_azure_subscriptions().await
}

#[tauri::command]
pub async fn cloud_gcp_configurations(
    state: State<'_, AppState>,
) -> Result<Vec<GcpConfiguration>, IpcError> {
    state.core.cloud_gcp_configurations().await
}

#[tauri::command]
pub async fn cloud_gcp_configuration_create(
    state: State<'_, AppState>,
    name: String,
) -> Result<Vec<GcpConfiguration>, IpcError> {
    state.core.cloud_gcp_configuration_create(name).await
}

#[tauri::command]
pub async fn cloud_gcp_projects(
    state: State<'_, AppState>,
    configuration: String,
) -> Result<Vec<GcpProject>, IpcError> {
    state.core.cloud_gcp_projects(configuration).await
}

#[tauri::command]
pub async fn cloud_install_plugin(
    window: WebviewWindow,
    state: State<'_, AppState>,
    tool: CloudTool,
    on_event: Channel<CloudRunEvent>,
) -> Result<String, IpcError> {
    let (tx, rx) = mpsc::channel(RUN_BACKLOG);
    let run = state
        .core
        .cloud_install_plugin(tool, window.label().to_owned(), tx)
        .await?;
    forward(rx, on_event);
    Ok(run)
}

#[tauri::command]
pub async fn cloud_discover(
    state: State<'_, AppState>,
    request: DiscoverRequest,
) -> Result<Discovery, IpcError> {
    state.core.cloud_discover(request).await
}

#[tauri::command]
pub async fn cloud_import_prepare(
    window: WebviewWindow,
    state: State<'_, AppState>,
    clusters: Vec<CloudCluster>,
) -> Result<Vec<PreparedCluster>, IpcError> {
    state
        .core
        .cloud_import_prepare(window.label().to_owned(), clusters)
        .await
}

#[tauri::command]
pub async fn cloud_import_add(
    window: WebviewWindow,
    state: State<'_, AppState>,
    items: Vec<ImportItem>,
) -> Result<Vec<ImportOutcome>, IpcError> {
    state
        .core
        .cloud_import_add(window.label().to_owned(), items)
        .await
}

#[tauri::command]
pub async fn cloud_import_discard(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<(), IpcError> {
    state.core.cloud_import_discard(window.label());
    Ok(())
}

#[tauri::command]
pub async fn cluster_cloud_sign_in_target(
    state: State<'_, AppState>,
    id: ClusterId,
) -> Result<Option<ClusterSignIn>, IpcError> {
    state.core.cluster_cloud_sign_in_target(id).await
}

#[tauri::command]
pub async fn cluster_cloud_sign_in(
    window: WebviewWindow,
    state: State<'_, AppState>,
    id: ClusterId,
    on_event: Channel<CloudRunEvent>,
) -> Result<String, IpcError> {
    let (tx, rx) = mpsc::channel(RUN_BACKLOG);
    let run = state
        .core
        .cluster_cloud_sign_in(id, window.label().to_owned(), tx)
        .await?;
    forward(rx, on_event);
    Ok(run)
}

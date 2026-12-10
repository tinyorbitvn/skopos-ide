//! Google Cloud through the `gcloud` CLI (spec §6.3): configurations, the signed-in account,
//! the wizard's `gcloud auth login`, projects, GKE discovery, prepare and the plugin install.
//! Every run in a configuration names it with `CLOUDSDK_ACTIVE_CONFIG_NAME` after checking that
//! gcloud lists it (plan deviation 39). Core never runs `gcloud config set`, never activates a
//! configuration and never reads gcloud's config folder.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::aws::os_args;
use super::cli::{cap, capture, capture_with_limit, succeeded, Cli, LISTING_LIMIT};
use super::import;
use super::runs::{RunCommand, RunKind};
use super::{
    validate, CloudCluster, CloudProvider, CloudTool, Discovery, GcpConfiguration, GcpProject,
    LocationFailure, PreparedCredential, SignInStatus,
};
use crate::error::{sanitize_text, CoreResult, ErrorCode, IpcError};
use crate::process::ProcessOutput;

/// How long one `gcloud` run other than the sign-in and the install may take.
pub(crate) const GCLOUD_TIMEOUT: Duration = Duration::from_secs(60);
/// Picks gcloud's configuration for one run, over its active one (facts §4).
pub(crate) const CONFIG_VAR: &str = "CLOUDSDK_ACTIVE_CONFIG_NAME";

pub(crate) type Env = Vec<(OsString, OsString)>;

/// A non-empty string at `pointer`, trimmed.
fn text(item: &Value, pointer: &str) -> Option<String> {
    item.pointer(pointer)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// A value the rules refused, as a message may quote it.
fn shown(value: &str) -> String {
    cap(&sanitize_text(value), 100)
}

/// A GKE cluster's identity (spec §6.3, plan deviation 48).
pub(crate) fn identity(project: &str, location: &str, name: &str) -> String {
    format!("projects/{project}/locations/{location}/clusters/{name}")
}

/// The environment of a run in `configuration`: the folder, no prompts, the configuration.
pub(crate) fn env_for(cli: &Cli, configuration: &str) -> Env {
    let mut env = cli.gcloud_env();
    env.push((CONFIG_VAR.into(), configuration.into()));
    env
}

/// Runs `gcloud` with `env`. A run that exits with an error is still `Ok`; a listing cut at
/// `LISTING_LIMIT` is an error (plan deviation 51).
pub(crate) async fn run(cli: &Cli, args: &[&str], env: Env) -> CoreResult<ProcessOutput> {
    let program = cli.require(CloudTool::Gcloud)?;
    let output = capture_with_limit(
        &program,
        os_args(args),
        env,
        GCLOUD_TIMEOUT,
        CancellationToken::new(),
        LISTING_LIMIT,
    )
    .await?;
    complete(output)
}

/// Half an answer is never parsed.
fn complete(output: ProcessOutput) -> CoreResult<ProcessOutput> {
    if output.stdout_truncated {
        return Err(IpcError::new(
            ErrorCode::Internal,
            "gcloud printed more than 8 MiB, which is more than the wizard reads.",
        ));
    }
    Ok(output)
}

/// gcloud's configurations, by name. In a fresh config folder gcloud makes `default` itself
/// (facts §2).
pub(crate) async fn configurations(cli: &Cli) -> CoreResult<Vec<GcpConfiguration>> {
    list_configurations(cli, cli.gcloud_env()).await
}

/// The list under `env`, which names the config folder.
async fn list_configurations(cli: &Cli, env: Env) -> CoreResult<Vec<GcpConfiguration>> {
    let output = run(
        cli,
        &["config", "configurations", "list", "--format=json"],
        env,
    )
    .await
    .and_then(|output| succeeded("gcloud", output))?;
    parse_configurations(&output.stdout)
        .map_err(|message| IpcError::new(ErrorCode::Internal, message))
}

/// `name`, `is_active` and `properties.core.{account,project}` of each entry (facts §2), once
/// each, by name. Names gcloud's rule refuses are left out (plan deviation 53).
fn parse_configurations(stdout: &[u8]) -> Result<Vec<GcpConfiguration>, String> {
    let items: Vec<Value> = serde_json::from_slice(stdout).map_err(|_| {
        "gcloud config configurations list printed something other than its JSON answer.".to_owned()
    })?;
    let mut found: Vec<GcpConfiguration> = Vec::new();
    for item in &items {
        let Some(name) = text(item, "/name") else {
            continue;
        };
        if validate::gcloud_configuration(&name).is_err() || found.iter().any(|c| c.name == name) {
            continue;
        }
        found.push(GcpConfiguration {
            is_active: item
                .get("is_active")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            account: text(item, "/properties/core/account")
                .map(|account| cap(&sanitize_text(&account), 200)),
            project: text(item, "/properties/core/project")
                .map(|project| cap(&sanitize_text(&project), 100)),
            name,
        });
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}

/// Refuses `name` unless gcloud lists it under `env` (plan deviation 39): a run in a
/// configuration that is gone reads nothing and exits 0 (facts §4).
pub(crate) async fn require_configuration(cli: &Cli, env: Env, name: &str) -> CoreResult<()> {
    validate::gcloud_configuration(name)?;
    if list_configurations(cli, env)
        .await?
        .iter()
        .any(|listed| listed.name == name)
    {
        return Ok(());
    }
    Err(IpcError::new(
        ErrorCode::NotFound,
        format!("gcloud has no configuration named {name}. Pick another one, or create it again."),
    ))
}

/// `gcloud config configurations create NAME --no-activate` (plan deviation 40). gcloud's own
/// refusal, such as a name that exists, is the error.
pub(crate) async fn create_configuration(cli: &Cli, name: &str) -> CoreResult<()> {
    validate::gcloud_configuration(name)?;
    run(
        cli,
        &["config", "configurations", "create", name, "--no-activate"],
        cli.gcloud_env(),
    )
    .await
    .and_then(|output| succeeded("gcloud", output))?;
    Ok(())
}

/// Signed in when `gcloud auth list` in the configuration marks an account `ACTIVE` (plan
/// deviation 42). An expired token still lists as `ACTIVE`; the first connect finds it.
pub(crate) async fn status(cli: &Cli, configuration: &str) -> CoreResult<SignInStatus> {
    require_configuration(cli, cli.gcloud_env(), configuration).await?;
    let account = active_account(cli, configuration).await?;
    Ok(SignInStatus {
        signed_in: account.is_some(),
        expires_at: None,
        account: account.map(|account| cap(&sanitize_text(&account), 200)),
    })
}

/// The account `gcloud auth list` marks `ACTIVE` in `configuration`, as gcloud printed it.
/// The caller checked that the configuration exists.
async fn active_account(cli: &Cli, configuration: &str) -> CoreResult<Option<String>> {
    let output = run(
        cli,
        &["auth", "list", "--format=json"],
        env_for(cli, configuration),
    )
    .await
    .and_then(|output| succeeded("gcloud", output))?;
    parse_active_account(&output.stdout)
        .map_err(|message| IpcError::new(ErrorCode::Internal, message))
}

/// The `account` of the entry whose `status` is `ACTIVE` (facts §5: `store.py` `AcctInfo`).
/// Signed out, gcloud prints `[]`.
fn parse_active_account(stdout: &[u8]) -> Result<Option<String>, String> {
    let items: Vec<Value> = serde_json::from_slice(stdout)
        .map_err(|_| "gcloud auth list printed something other than its JSON answer.".to_owned())?;
    Ok(items
        .iter()
        .find(|item| text(item, "/status").as_deref() == Some("ACTIVE"))
        .and_then(|item| text(item, "/account")))
}

/// The account a configuration's GKE entries are pinned to (plan deviation 36): the one
/// `gcloud auth list` marks active, if the rule takes it. `Err` is the message each of the
/// configuration's rows shows. The caller checked that the configuration exists.
pub(crate) async fn pinned_account(cli: &Cli, configuration: &str) -> Result<String, String> {
    let account = active_account(cli, configuration)
        .await
        .map_err(|error| error.message)?
        .ok_or_else(|| {
            format!(
                "gcloud auth list shows no active account for the configuration \
                 {configuration}. Go back to Sign in."
            )
        })?;
    validate::gcloud_account(&account).map_err(|error| error.message)?;
    Ok(account)
}

/// Writes `cluster`'s kubeconfig to `file` with `gcloud container clusters get-credentials`
/// in its configuration, pins its user to `account` (plan deviation 35), then renames and
/// checks it (spec §6.3, §7.2). `cluster` passed `check_cluster`.
pub(crate) async fn prepare(
    cli: &Cli,
    gcloud: &Path,
    account: &str,
    cluster: &CloudCluster,
    context_name: &str,
    file: &Path,
) -> Result<PreparedCredential, String> {
    let project = cluster.project.as_deref().unwrap_or_default();
    // gcloud splits `KUBECONFIG` on the path-list separator and writes to the first entry
    // (facts §8, `kubeconfig.py:296-304`), so a staging path holding one would send the write
    // elsewhere. Not `std::env::join_paths`: it quotes on Windows, and gcloud does not unquote.
    if has_path_separator(file) {
        return Err(
            "The app's data folder path contains the path-list separator, which gcloud \
                    cannot use."
                .into(),
        );
    }
    let mut env = env_for(cli, &cluster.profile);
    env.push(("KUBECONFIG".into(), file.as_os_str().to_owned()));
    let args = os_args(&[
        "container",
        "clusters",
        "get-credentials",
        &cluster.name,
        "--location",
        &cluster.location,
        "--project",
        project,
    ]);
    let ran = capture(gcloud, args, env, GCLOUD_TIMEOUT, CancellationToken::new())
        .await
        .and_then(|output| succeeded("gcloud", output));
    if let Err(error) = ran {
        return Err(error.message);
    }
    let (file, name) = (file.to_path_buf(), context_name.to_owned());
    let (account, configuration) = (account.to_owned(), cluster.profile.clone());
    crate::blocking::blocking(move || {
        Ok(import::pin_gke_user_in(&file, &account, &configuration)
            .and_then(|()| import::post_process(&file, &name, CloudProvider::Gcp)))
    })
    .await
    .map_err(|error| error.message)?
}

/// Whether `file` holds the path-list separator (`:` on unix, `;` on Windows), which gcloud
/// splits `KUBECONFIG` on.
fn has_path_separator(file: &Path) -> bool {
    let separator = if cfg!(windows) { ';' } else { ':' };
    file.to_string_lossy().contains(separator)
}

/// The wizard's `gcloud auth login` in the configuration (plan deviation 42). Prompts stay on:
/// the sign-in is the one run that may ask (plan deviation 41).
pub(crate) async fn sign_in_command(cli: &Cli, configuration: &str) -> CoreResult<RunCommand> {
    require_configuration(cli, cli.gcloud_env(), configuration).await?;
    let mut env = cli.gcloud_folder_env();
    env.push((CONFIG_VAR.into(), configuration.into()));
    Ok(RunCommand {
        program: cli.require(CloudTool::Gcloud)?,
        args: os_args(&["auth", "login"]),
        env,
        tool: "gcloud auth login".to_owned(),
        kind: RunKind::SignIn,
    })
}

/// `gcloud components install gke-gcloud-auth-plugin --quiet` (spec §5.1, plan deviation 44).
/// A component manager that is disabled answers with the package command itself (facts §11).
pub(crate) fn install_command(cli: &Cli) -> CoreResult<RunCommand> {
    Ok(RunCommand {
        program: cli.require(CloudTool::Gcloud)?,
        args: os_args(&["components", "install", "gke-gcloud-auth-plugin", "--quiet"]),
        env: cli.gcloud_env(),
        tool: "gcloud components install".to_owned(),
        kind: RunKind::Install,
    })
}

/// gcloud's own folder. On Unix links are resolved: package managers link gcloud from another
/// folder (`/usr/bin/gcloud` into the SDK's `bin`).
fn gcloud_folder(gcloud: &Path) -> Option<PathBuf> {
    #[cfg(unix)]
    let gcloud = std::fs::canonicalize(gcloud).ok()?;
    #[cfg(not(unix))]
    let gcloud = gcloud.to_path_buf();
    gcloud.parent().map(Path::to_path_buf)
}

/// After an install that ended well, the plugin must be on the search path (plan deviation
/// 44). Else the message names gcloud's folder, where the install puts it.
pub(crate) fn after_install(cli: &Cli) -> Result<(), String> {
    if cli.find(CloudTool::GkeGcloudAuthPlugin).is_some() {
        return Ok(());
    }
    let restart = "If you just installed it, restart SkoposIDE.";
    let Some(folder) = cli
        .find(CloudTool::Gcloud)
        .and_then(|gcloud| gcloud_folder(&gcloud))
    else {
        return Err(format!(
            "gcloud components install finished, but gke-gcloud-auth-plugin is not on PATH. \
             {restart}"
        ));
    };
    let shown = folder.display();
    let there = crate::tools::find_on_path(
        CloudTool::GkeGcloudAuthPlugin.binary(),
        Some(folder.as_os_str()),
    );
    Err(match there {
        Some(_) => format!(
            "gke-gcloud-auth-plugin is in {shown}, which is not on PATH. Add that folder to \
             PATH. {restart}"
        ),
        None => format!(
            "gcloud components install finished, but gke-gcloud-auth-plugin is not on PATH or \
             in {shown}. {restart}"
        ),
    })
}

/// Whether a failed install's message is gcloud's `UpdaterDisabledError`: a package manager
/// (apt, yum) owns this gcloud (facts §11, read from source
/// `core/updater/update_manager.py:615-690`). Not its `RequiresAdminRightsError` for a folder
/// the person cannot write, which also starts "You cannot perform this action because". Core
/// matches gcloud's text here so the window never has to (plan deviation 44). A failure keeps
/// only the last five stderr lines (`Seen::failure`), so the phrases cover the texts' later
/// lines too.
pub(crate) fn package_managed(message: &str) -> bool {
    [
        "is disabled for this installation",
        "to achieve the same result for this installation",
        "managed by an external package manager",
        "unavailable through the packaging system",
    ]
    .iter()
    .any(|phrase| message.contains(phrase))
}

/// The projects the configuration's account can see (spec §6.3), by name. gcloud leaves out
/// deleted projects by itself (facts §6).
pub(crate) async fn projects(cli: &Cli, configuration: &str) -> CoreResult<Vec<GcpProject>> {
    require_configuration(cli, cli.gcloud_env(), configuration).await?;
    let output = run(
        cli,
        &["projects", "list", "--format=json"],
        env_for(cli, configuration),
    )
    .await
    .and_then(|output| succeeded("gcloud", output))?;
    parse_projects(&output.stdout).map_err(|message| IpcError::new(ErrorCode::Internal, message))
}

/// Entries whose `lifecycleState`, when there, is `ACTIVE` and whose `projectId` passes the
/// rule, once each (plan deviation 45). A missing name shows the id.
fn parse_projects(stdout: &[u8]) -> Result<Vec<GcpProject>, String> {
    let items: Vec<Value> = serde_json::from_slice(stdout).map_err(|_| {
        "gcloud projects list printed something other than its JSON answer.".to_owned()
    })?;
    let mut found: Vec<GcpProject> = Vec::new();
    for item in &items {
        if text(item, "/lifecycleState").is_some_and(|state| state != "ACTIVE") {
            continue;
        }
        let Some(id) = text(item, "/projectId") else {
            continue;
        };
        if validate::gcp_project_id(&id).is_err() || found.iter().any(|p| p.id == id) {
            continue;
        }
        let name = text(item, "/name")
            .map(|name| cap(&sanitize_text(&name), 100))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| id.clone());
        found.push(GcpProject { id, name });
    }
    found.sort_by_cached_key(|p| (p.name.to_lowercase(), p.id.clone()));
    Ok(found)
}

/// The GKE clusters in each project, in every location, one `gcloud container clusters list` at
/// a time (plan deviation 26), in the configuration. `projects` are checked and unique, the
/// configuration exists, and `added` holds the identities already in the catalog. A project
/// that fails, such as one whose Kubernetes Engine API is off, is that project's failure line.
pub(crate) async fn discover(
    cli: &Cli,
    configuration: &str,
    projects: Vec<String>,
    added: &HashSet<String>,
) -> CoreResult<Discovery> {
    let mut clusters = Vec::new();
    let mut failures = Vec::new();
    for project in projects {
        let listed = run(
            cli,
            &[
                "container",
                "clusters",
                "list",
                "--project",
                &project,
                "--format=json",
            ],
            env_for(cli, configuration),
        )
        .await
        .and_then(|output| succeeded("gcloud", output))
        .map_err(|error| error.message)
        .and_then(|output| parse_listing(&output.stdout));
        let items = match listed {
            Ok(items) => items,
            Err(message) => {
                failures.push(LocationFailure {
                    location: project.clone(),
                    message,
                });
                continue;
            }
        };
        for item in &items {
            match listed_cluster(configuration, &project, item, added) {
                Ok(cluster) => clusters.push(cluster),
                Err(message) => failures.push(LocationFailure {
                    location: project.clone(),
                    message,
                }),
            }
        }
    }
    clusters.sort_by(|a, b| {
        (&a.project, &a.name, &a.identity).cmp(&(&b.project, &b.name, &b.identity))
    });
    failures.sort_by(|a, b| (&a.location, &a.message).cmp(&(&b.location, &b.message)));
    Ok(Discovery { clusters, failures })
}

fn parse_listing(stdout: &[u8]) -> Result<Vec<Value>, String> {
    serde_json::from_slice(stdout).map_err(|_| {
        "gcloud container clusters list printed something other than its JSON answer.".to_owned()
    })
}

/// One `gcloud container clusters list` entry, if its values pass the rules. Only `name` and
/// `location` (else the older `zone`) are read (facts §7).
fn listed_cluster(
    configuration: &str,
    project: &str,
    item: &Value,
    added: &HashSet<String>,
) -> Result<CloudCluster, String> {
    let name = text(item, "/name").unwrap_or_default();
    if validate::gke_cluster_name(&name).is_err() {
        return Err(format!(
            "The CLI listed a cluster whose name is not valid: {}",
            shown(&name)
        ));
    }
    let location = text(item, "/location")
        .or_else(|| text(item, "/zone"))
        .unwrap_or_default();
    if validate::gcp_location(&location).is_err() {
        return Err(format!(
            "The CLI listed the cluster {name} with a location that is not valid: {}",
            shown(&location)
        ));
    }
    let identity = identity(project, &location, &name);
    Ok(CloudCluster {
        provider: CloudProvider::Gcp,
        already_added: added.contains(&identity),
        identity,
        context_name: format!("{configuration}/{name}"),
        location,
        profile: configuration.to_owned(),
        resource_group: None,
        project: Some(project.to_owned()),
        name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_staging_path_with_the_separator_is_refused() {
        assert!(has_path_separator(Path::new("/data/a:b/staging/x.yaml")));
        assert!(!has_path_separator(Path::new("/data/ab/staging/x.yaml")));
    }
    /// `gcloud` linked from a folder on the search path into an SDK `bin` folder, as package
    /// managers install it. Nothing here runs: the files are only found.
    #[cfg(unix)]
    #[test]
    fn after_an_install_the_plugin_must_be_on_the_search_path() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let on_path = root.path().join("bin");
        let sdk_bin = root.path().join("sdk").join("bin");
        std::fs::create_dir_all(&on_path).unwrap();
        std::fs::create_dir_all(&sdk_bin).unwrap();
        let executable = |path: &std::path::Path| {
            std::fs::write(path, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        executable(&sdk_bin.join("gcloud"));
        std::os::unix::fs::symlink(sdk_bin.join("gcloud"), on_path.join("gcloud")).unwrap();
        let cli = Cli::new(root.path());
        cli.set_hooks(crate::cloud::CloudTestHooks {
            search_path: Some(on_path.clone().into_os_string()),
            ..Default::default()
        });
        let shown = std::fs::canonicalize(&sdk_bin)
            .unwrap()
            .display()
            .to_string();

        assert_eq!(
            after_install(&cli).unwrap_err(),
            format!(
                "gcloud components install finished, but gke-gcloud-auth-plugin is not on PATH \
                 or in {shown}. If you just installed it, restart SkoposIDE."
            )
        );
        executable(&sdk_bin.join("gke-gcloud-auth-plugin"));
        assert_eq!(
            after_install(&cli).unwrap_err(),
            format!(
                "gke-gcloud-auth-plugin is in {shown}, which is not on PATH. Add that folder to \
                 PATH. If you just installed it, restart SkoposIDE."
            )
        );
        executable(&on_path.join("gke-gcloud-auth-plugin"));
        assert_eq!(after_install(&cli), Ok(()));
    }

    /// gcloud's `UpdaterDisabledError` texts (facts §11, read from source
    /// `core/updater/update_manager.py:615-690`), as the run's last stderr lines carry them.
    #[test]
    fn a_package_managed_gcloud_is_told_apart() {
        for managed in [
            "ERROR: (gcloud.components.install)\nYou cannot perform this action because the Google Cloud CLI component manager\nis disabled for this installation. You can run the following command\nto achieve the same result for this installation:\nsudo apt-get install google-cloud-cli-gke-gcloud-auth-plugin",
            "ERROR: (gcloud.components.install) You cannot perform this action because this Google Cloud CLI installation is managed by an external package manager.\nPlease consider using a separate installation of the Google Cloud CLI created through the default mechanism described at: https://cloud.google.com/sdk/",
            "ERROR: (gcloud.components.install)\nThe gke-gcloud-auth-plugin component(s) is unavailable through the packaging system\nyou are currently using.",
        ] {
            assert!(package_managed(managed), "{managed}");
        }
        // Windows, bundled Python, no prompt (update_manager.py:1841-1869), and an SDK folder
        // the person cannot write (core/exceptions.py:79-104): not a package.
        for other in [
            "ERROR: Cannot use bundled Python installation to update Google Cloud CLI in\nnon-interactive mode. Please run again in interactive mode.",
            "ERROR: (gcloud.components.install) You cannot perform this action because you do not have permission to modify the Google Cloud SDK installation directory [/opt/google-cloud-sdk].\nRe-run the command with sudo: sudo /opt/google-cloud-sdk/bin/gcloud ...",
            "ERROR: (gcloud.components.install) Failed to fetch component listing from server.",
            "",
        ] {
            assert!(!package_managed(other), "{other}");
        }
    }
    use serde_json::json;

    #[test]
    fn configurations_keep_valid_names_with_their_account_and_project() {
        let listed = json!([
            { "is_active": true, "name": "default",
              "properties": { "core": { "account": null, "project": null }, "compute": { "region": null } } },
            { "is_active": false, "name": "work",
              "properties": { "core": { "account": "dev@example.com", "project": "my-proj" } } },
            { "is_active": false, "name": "Bad_Name", "properties": {} },
            { "is_active": false, "name": "work", "properties": {} }
        ]);
        let found = parse_configurations(listed.to_string().as_bytes()).unwrap();
        assert_eq!(
            found,
            vec![
                GcpConfiguration {
                    name: "default".into(),
                    is_active: true,
                    account: None,
                    project: None,
                },
                GcpConfiguration {
                    name: "work".into(),
                    is_active: false,
                    account: Some("dev@example.com".into()),
                    project: Some("my-proj".into()),
                },
            ]
        );
        assert!(parse_configurations(b"not json").is_err());
    }

    #[test]
    fn the_active_account_is_the_one_marked_active() {
        assert_eq!(parse_active_account(b"[]").unwrap(), None);
        let listed = json!([
            { "account": "old@example.com", "status": "" },
            { "account": "dev@example.com", "status": "ACTIVE" }
        ]);
        assert_eq!(
            parse_active_account(listed.to_string().as_bytes())
                .unwrap()
                .as_deref(),
            Some("dev@example.com")
        );
        assert!(parse_active_account(b"No credentialed accounts.").is_err());
    }

    #[test]
    fn a_cut_listing_is_an_error() {
        let cut = ProcessOutput {
            code: Some(0),
            stdout: b"[".to_vec(),
            stdout_truncated: true,
            ..ProcessOutput::default()
        };
        assert_eq!(
            complete(cut).unwrap_err().message,
            "gcloud printed more than 8 MiB, which is more than the wizard reads."
        );
        let whole = ProcessOutput {
            code: Some(0),
            stdout: b"[]".to_vec(),
            ..ProcessOutput::default()
        };
        assert!(complete(whole).is_ok());
    }

    #[test]
    fn projects_keep_the_active_valid_ones_once() {
        let listed = json!([
            { "projectId": "web-prod", "name": "Web (prod)", "lifecycleState": "ACTIVE",
              "projectNumber": "111" },
            { "projectId": "old-one", "name": "Old", "lifecycleState": "DELETE_REQUESTED" },
            { "projectId": "example.com:legacy", "name": "Legacy" },
            { "projectId": "Bad_Id", "name": "Bad", "lifecycleState": "ACTIVE" },
            { "projectId": "web-prod", "name": "Again", "lifecycleState": "ACTIVE" },
            { "projectId": "no-name", "lifecycleState": "ACTIVE" }
        ]);
        let found = parse_projects(listed.to_string().as_bytes()).unwrap();
        let shown: Vec<(&str, &str)> = found
            .iter()
            .map(|project| (project.id.as_str(), project.name.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("example.com:legacy", "Legacy"),
                ("no-name", "no-name"),
                ("web-prod", "Web (prod)")
            ]
        );
        assert!(parse_projects(b"ERROR: (gcloud.projects.list)").is_err());
    }

    #[test]
    fn listed_clusters_pass_the_rules() {
        let added = HashSet::from([identity("web-prod", "us-central1-a", "gke-old")]);
        let web = listed_cluster(
            "work",
            "web-prod",
            &json!({ "name": "gke-web", "location": "us-central1", "zone": "us-central1",
                     "status": "RUNNING" }),
            &added,
        )
        .unwrap();
        assert_eq!(
            web,
            CloudCluster {
                provider: CloudProvider::Gcp,
                identity: "projects/web-prod/locations/us-central1/clusters/gke-web".into(),
                name: "gke-web".into(),
                location: "us-central1".into(),
                profile: "work".into(),
                resource_group: None,
                project: Some("web-prod".into()),
                context_name: "work/gke-web".into(),
                already_added: false,
            }
        );
        // The older `zone` stands in for a missing `location`.
        let old = listed_cluster(
            "work",
            "web-prod",
            &json!({ "name": "gke-old", "zone": "us-central1-a" }),
            &added,
        )
        .unwrap();
        assert_eq!(old.location, "us-central1-a");
        assert!(old.already_added);
        assert_eq!(
            listed_cluster(
                "work",
                "web-prod",
                &json!({ "name": "Web App", "location": "us-central1" }),
                &added
            )
            .unwrap_err(),
            "The CLI listed a cluster whose name is not valid: Web App"
        );
        assert_eq!(
            listed_cluster(
                "work",
                "web-prod",
                &json!({ "name": "gke-x", "location": "--zone=x" }),
                &added
            )
            .unwrap_err(),
            "The CLI listed the cluster gke-x with a location that is not valid: --zone=x"
        );
    }
}

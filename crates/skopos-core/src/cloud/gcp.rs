//! Google Cloud through the `gcloud` CLI (spec §6.3): configurations, the signed-in account,
//! the wizard's `gcloud auth login`, projects, GKE discovery, prepare and the plugin install.
//! Every run in a configuration names it with `CLOUDSDK_ACTIVE_CONFIG_NAME` after checking that
//! gcloud lists it (plan deviation 39). Core never runs `gcloud config set`, never activates a
//! configuration and never reads gcloud's config folder.

use std::ffi::OsString;
use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::aws::os_args;
use super::cli::{cap, capture_with_limit, succeeded, Cli, LISTING_LIMIT};
use super::runs::SignInCommand;
use super::{validate, CloudTool, GcpConfiguration, SignInStatus};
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

/// The wizard's `gcloud auth login` in the configuration (plan deviation 42). Prompts stay on:
/// the sign-in is the one run that may ask (plan deviation 41).
pub(crate) async fn sign_in_command(cli: &Cli, configuration: &str) -> CoreResult<SignInCommand> {
    require_configuration(cli, cli.gcloud_env(), configuration).await?;
    let mut env = cli.gcloud_folder_env();
    env.push((CONFIG_VAR.into(), configuration.into()));
    Ok(SignInCommand {
        program: cli.require(CloudTool::Gcloud)?,
        args: os_args(&["auth", "login"]),
        env,
        tool: "gcloud auth login".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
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
}

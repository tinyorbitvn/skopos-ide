//! Azure through the `az` CLI (spec §6.2): the signed-in account and the wizard's `az login`.
//! Every value from the window or the CLI passes `validate` before it reaches a command line;
//! display names never do. Core never reads the CLI's token cache.

use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::aws::os_args;
use super::cli::{cap, capture, Cli};
use super::runs::SignInCommand;
use super::{CloudTool, SignInStatus};
use crate::error::{sanitize_text, CoreResult};
use crate::process::ProcessOutput;

/// How long one `az` run other than `az login` may take.
pub(crate) const AZ_TIMEOUT: Duration = Duration::from_secs(60);

/// Runs `az` with the config folder core uses. A run that exits with an error is still `Ok`.
pub(crate) async fn run_az(cli: &Cli, args: &[&str]) -> CoreResult<ProcessOutput> {
    let program = cli.require(CloudTool::Az)?;
    capture(
        &program,
        os_args(args),
        cli.azure_env(),
        AZ_TIMEOUT,
        CancellationToken::new(),
    )
    .await
}

/// Signed in when `az account show` exits 0 (spec §6.2); the account is its `user.name`
/// (plan deviation 25). A CLI that cannot run at all is an error.
pub(crate) async fn status(cli: &Cli) -> CoreResult<SignInStatus> {
    let output = run_az(cli, &["account", "show", "--output", "json"]).await?;
    if !output.success() {
        return Ok(SignInStatus {
            signed_in: false,
            expires_at: None,
            account: None,
        });
    }
    Ok(SignInStatus {
        signed_in: true,
        expires_at: None,
        account: account_name(&output.stdout),
    })
}

/// `user.name` of `az account show`'s JSON (azure-cli `profile.py`: `_USER_ENTITY`,
/// `_USER_NAME`).
fn account_name(stdout: &[u8]) -> Option<String> {
    let account: Value = serde_json::from_slice(stdout).ok()?;
    let name = account.get("user")?.get("name")?.as_str()?.trim();
    (!name.is_empty()).then(|| cap(&sanitize_text(name), 200))
}

/// The wizard's `az login`. The subscription selector is off, since the run has no terminal to
/// answer it (phase 1 deviation 17).
pub(crate) fn sign_in_command(cli: &Cli) -> CoreResult<SignInCommand> {
    let mut env = cli.azure_env();
    env.push(("AZURE_CORE_LOGIN_EXPERIENCE_V2".into(), "off".into()));
    Ok(SignInCommand {
        program: cli.require(CloudTool::Az)?,
        args: os_args(&["login"]),
        env,
        tool: "az login".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_account_is_the_user_name() {
        let shown = br#"{"id":"0b1f6471-1bf0-4dda-aec3-111122223333","user":{"name":"dev@example.com","type":"user"}}"#;
        assert_eq!(account_name(shown).as_deref(), Some("dev@example.com"));
        assert_eq!(account_name(br#"{"user":{"name":"  "}}"#), None);
        assert_eq!(account_name(br#"{"id":"x"}"#), None);
        assert_eq!(account_name(b"not json"), None);
    }
}

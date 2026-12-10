//! AWS IAM Identity Center and EKS (spec §6.1).

pub(crate) mod cache;
pub(crate) mod config;
pub(crate) mod eks;
pub(crate) mod portal;

use std::ffi::OsString;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::cli::{self, Cli};
use super::{AwsConfigView, CloudTool, SignInTarget};
use crate::error::{CoreResult, ErrorCode, IpcError};
use crate::process::ProcessOutput;

/// Runs `aws` with the config file core reads. An error carries the CLI's own message.
pub(crate) async fn run_aws(
    cli: &Cli,
    args: Vec<OsString>,
    timeout: Duration,
    cancel: CancellationToken,
) -> CoreResult<ProcessOutput> {
    let program = cli.require(CloudTool::Aws)?;
    let output = cli::capture(&program, args, cli.aws_env(), timeout, cancel).await?;
    cli::succeeded("aws", output)
}

pub(crate) fn os_args(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// What names the target's token cache file: the session name, or a legacy profile's start URL.
pub(crate) fn session_key(view: &AwsConfigView, target: &SignInTarget) -> CoreResult<String> {
    match target {
        SignInTarget::AwsSession { name } => view
            .sessions
            .iter()
            .find(|session| session.name == *name)
            .map(|session| session.name.clone())
            .ok_or_else(|| {
                IpcError::new(
                    ErrorCode::NotFound,
                    format!(
                        "There is no SSO session named {name} in {}.",
                        view.config_path
                    ),
                )
            }),
        SignInTarget::AwsProfile { name } => view
            .profiles
            .iter()
            .find(|profile| profile.name == *name)
            .map(|profile| {
                profile
                    .sso_session
                    .clone()
                    .unwrap_or_else(|| profile.start_url.clone())
            })
            .ok_or_else(|| {
                IpcError::new(
                    ErrorCode::NotFound,
                    format!(
                        "There is no SSO profile named {name} in {}.",
                        view.config_path
                    ),
                )
            }),
        SignInTarget::Azure {} | SignInTarget::Gcp { .. } => Err(IpcError::new(
            ErrorCode::InvalidInput,
            "An Azure sign-in has no AWS token cache.",
        )),
    }
}

//! AWS IAM Identity Center and EKS (spec §6.1).

pub(crate) mod config;

use std::ffi::OsString;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::cli::{self, Cli};
use super::CloudTool;
use crate::error::CoreResult;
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

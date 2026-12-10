//! Finding the cloud CLIs and running them (spec §5.1). Every run goes through `process::run`
//! with an argument array, nothing on stdin, a timeout and a cancel token. Logs name the
//! program, the number of arguments and the exit status, never the arguments.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use regex::Regex;
use tokio_util::sync::CancellationToken;

use super::{CloudTool, CloudToolStatus};
use crate::error::{sanitize_text, CoreResult, ErrorCode, IpcError};
use crate::process::{Output, ProcessOutput, ProcessSpec};

/// How long `--version` may take (spec §5.1).
const VERSION_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a quick command such as `aws configure set` may take.
pub(crate) const QUICK_TIMEOUT: Duration = Duration::from_secs(20);
const CAPTURE_LIMIT: usize = 1024 * 1024;
/// The most stdout a gcloud listing may print (plan deviation 51): a configuration list is
/// about 35 KB per configuration (facts §2).
pub(crate) const LISTING_LIMIT: usize = 8 * 1024 * 1024;
/// The longest tool message an error carries (spec §10.1).
pub(crate) const MESSAGE_LIMIT: usize = 4096;
/// `sso-session` sections arrived in AWS CLI 2.9.0.
const AWS_MINIMUM: (u64, u64, u64) = (2, 9, 0);

static AWS_VERSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"aws-cli/(\d+)\.(\d+)\.(\d+)").expect("a valid pattern"));

/// A `v<major>.<minor>…` token, as the plugin's `--version` likely prints (open question 5).
static PLUGIN_VERSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bv\d+\.\d+[0-9A-Za-z.+-]*").expect("a valid pattern"));

/// Where tests put the fake CLIs, the fake portal, the AWS config, and the Azure CLI's and
/// gcloud's config folders. The app sets them only in e2e builds.
#[derive(Debug, Clone, Default)]
pub struct CloudTestHooks {
    /// Looked up instead of `PATH`.
    pub search_path: Option<OsString>,
    /// The portal's base URL instead of `https://portal.sso.<region>.amazonaws.com`.
    pub aws_portal_base: Option<String>,
    /// Instead of `AWS_CONFIG_FILE` or `~/.aws/config`.
    pub aws_config_file: Option<PathBuf>,
    /// Set as `AZURE_CONFIG_DIR` on every `az` run core starts for the wizard, instead of
    /// leaving the CLI its own folder (`AZURE_CONFIG_DIR` or `~/.azure`).
    pub azure_config_dir: Option<PathBuf>,
    /// Set as `CLOUDSDK_CONFIG` on every `gcloud` run core starts, instead of leaving gcloud
    /// its own folder (`CLOUDSDK_CONFIG` or its default; plan deviation 43).
    pub gcloud_config_dir: Option<PathBuf>,
}

pub(crate) struct Cli {
    home: PathBuf,
    hooks: Mutex<CloudTestHooks>,
}

impl Cli {
    pub(crate) fn new(home: &Path) -> Cli {
        Cli {
            home: home.to_path_buf(),
            hooks: Mutex::new(CloudTestHooks::default()),
        }
    }

    fn guard(&self) -> MutexGuard<'_, CloudTestHooks> {
        self.hooks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn set_hooks(&self, hooks: CloudTestHooks) {
        *self.guard() = hooks;
    }

    pub(crate) fn hooks(&self) -> CloudTestHooks {
        self.guard().clone()
    }

    pub(crate) fn find(&self, tool: CloudTool) -> Option<PathBuf> {
        let search = self
            .hooks()
            .search_path
            .or_else(|| std::env::var_os("PATH"));
        crate::tools::find_on_path(tool.binary(), search.as_deref())
    }

    pub(crate) fn require(&self, tool: CloudTool) -> CoreResult<PathBuf> {
        self.find(tool).ok_or_else(|| missing(tool))
    }

    /// The file `aws` reads, as `aws` picks it: `AWS_CONFIG_FILE`, else `~/.aws/config`.
    pub(crate) fn aws_config_file(&self) -> PathBuf {
        if let Some(path) = self.hooks().aws_config_file {
            return path;
        }
        match std::env::var("AWS_CONFIG_FILE")
            .ok()
            .filter(|value| !value.is_empty())
        {
            Some(value) => match value.strip_prefix("~/") {
                Some(rest) => self.home.join(rest),
                None => PathBuf::from(value),
            },
            None => self.home.join(".aws").join("config"),
        }
    }

    /// Where `aws sso login` keeps its tokens. The CLI has no setting for it.
    pub(crate) fn aws_cache_dir(&self) -> PathBuf {
        self.home.join(".aws").join("sso").join("cache")
    }

    /// The environment of every `aws` run: the config file core reads, and no pager.
    pub(crate) fn aws_env(&self) -> Vec<(OsString, OsString)> {
        vec![
            (
                "AWS_CONFIG_FILE".into(),
                self.aws_config_file().into_os_string(),
            ),
            ("AWS_PAGER".into(), OsString::new()),
        ]
    }

    /// The environment of every `az` run core starts for the wizard: the hook's config folder
    /// in tests, else nothing, so the CLI keeps its own (`AZURE_CONFIG_DIR` or `~/.azure`).
    pub(crate) fn azure_env(&self) -> Vec<(OsString, OsString)> {
        self.hooks()
            .azure_config_dir
            .map(|dir| (OsString::from("AZURE_CONFIG_DIR"), dir.into_os_string()))
            .into_iter()
            .collect()
    }

    /// The config folder of every `gcloud` run core starts: the hook's in tests, else nothing,
    /// so gcloud keeps its own (`CLOUDSDK_CONFIG` or its default; plan deviation 43).
    pub(crate) fn gcloud_folder_env(&self) -> Vec<(OsString, OsString)> {
        self.hooks()
            .gcloud_config_dir
            .map(|dir| (OsString::from("CLOUDSDK_CONFIG"), dir.into_os_string()))
            .into_iter()
            .collect()
    }

    /// The environment of every `gcloud` run but the sign-in: the folder, and no prompts (plan
    /// deviation 41).
    pub(crate) fn gcloud_env(&self) -> Vec<(OsString, OsString)> {
        let mut env = self.gcloud_folder_env();
        env.push(("CLOUDSDK_CORE_DISABLE_PROMPTS".into(), "1".into()));
        env
    }

    pub(crate) async fn status(&self, tool: CloudTool) -> CloudToolStatus {
        let mut status = CloudToolStatus {
            tool,
            binary: tool.binary().to_owned(),
            path: None,
            version: None,
            problem: None,
            install_url: tool.install_url().to_owned(),
        };
        let Some(path) = self.find(tool) else {
            return status;
        };
        status.path = Some(path.display().to_string());
        // Spec §5.1: `az version` and `gcloud version` answer in JSON; the others take `--version`.
        let (probe, args, env): (&str, Vec<OsString>, _) = match tool {
            CloudTool::Aws => ("--version", vec!["--version".into()], self.aws_env()),
            CloudTool::Az => (
                "version",
                vec!["version".into(), "--output".into(), "json".into()],
                self.azure_env(),
            ),
            CloudTool::Gcloud => (
                "version",
                vec!["version".into(), "--format=json".into()],
                self.gcloud_env(),
            ),
            _ => ("--version", vec!["--version".into()], Vec::new()),
        };
        let ran = capture(&path, args, env, VERSION_TIMEOUT, CancellationToken::new()).await;
        match ran {
            Ok(output) => {
                // AWS CLI version 1 printed its version on stderr. Stdout comes first.
                let text = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                (status.version, status.problem) = check_version(tool, &text);
            }
            Err(error) => {
                status.problem = Some(format!(
                    "{} {probe} failed: {}",
                    tool.binary(),
                    error.message
                ));
            }
        }
        status
    }
}

/// The version a probe printed, and why it cannot be used.
fn check_version(tool: CloudTool, text: &str) -> (Option<String>, Option<String>) {
    match tool {
        CloudTool::Aws => aws_version(text),
        // No minimum for these (plan deviations 28 and 46): an answer the wizard cannot read
        // shows no version and blocks nothing.
        CloudTool::Az => (json_version(text, "azure-cli"), None),
        CloudTool::Gcloud => (json_version(text, "Google Cloud SDK"), None),
        CloudTool::Kubelogin => (kubelogin_version(text).or_else(|| first_line(text)), None),
        CloudTool::GkeGcloudAuthPlugin => (plugin_version(text).or_else(|| first_line(text)), None),
    }
}

fn first_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| cap(&sanitize_text(line), 80))
}

/// `key` of the first JSON value a probe printed: `azure-cli` from `az version` (phase 2 facts
/// §5), `Google Cloud SDK` from `gcloud version --format=json` (facts §1).
fn json_version(text: &str, key: &str) -> Option<String> {
    let answer = serde_json::Deserializer::from_str(text)
        .into_iter::<serde_json::Value>()
        .next()?
        .ok()?;
    let version = answer.get(key)?.as_str()?.trim();
    (!version.is_empty()).then(|| cap(&sanitize_text(version), 80))
}

/// The plugin's version token; its output format is inferred (open question 5), so the caller
/// falls back to the first line.
fn plugin_version(text: &str) -> Option<String> {
    PLUGIN_VERSION
        .find(text)
        .map(|found| cap(&sanitize_text(found.as_str()), 80))
}

/// The tag of kubelogin's `git hash: <tag>/<sha>` line. The shape is inferred from kubelogin's
/// source (facts §5), so the caller falls back to the first line.
fn kubelogin_version(text: &str) -> Option<String> {
    let value = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("git hash:"))?
        .trim();
    let tag = value.split('/').next().unwrap_or(value).trim();
    (!tag.is_empty()).then(|| cap(&sanitize_text(tag), 80))
}

fn aws_version(text: &str) -> (Option<String>, Option<String>) {
    let Some(found) = AWS_VERSION.captures(text) else {
        return (
            None,
            Some("aws --version did not print an AWS CLI version.".to_owned()),
        );
    };
    let part = |i: usize| found[i].parse::<u64>().unwrap_or(0);
    let version = (part(1), part(2), part(3));
    let shown = format!("{}.{}.{}", version.0, version.1, version.2);
    let problem = if version.0 < 2 {
        Some("The wizard needs AWS CLI version 2.".to_owned())
    } else if version < AWS_MINIMUM {
        Some("The wizard needs AWS CLI 2.9.0 or later.".to_owned())
    } else {
        None
    };
    (Some(shown), problem)
}

pub(crate) fn missing(tool: CloudTool) -> IpcError {
    IpcError::new(
        ErrorCode::ToolMissing,
        format!(
            "{} was not found on PATH. Install it, then restart SkoposIDE if it was installed \
             while the app was open.",
            tool.binary()
        ),
    )
    .with_details(tool.install_url())
}

/// Runs a CLI to the end and keeps its output. A run that exits with an error is still `Ok`;
/// `succeeded` turns it into the tool's message.
pub(crate) async fn capture(
    program: &Path,
    args: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
    timeout: Duration,
    cancel: CancellationToken,
) -> CoreResult<ProcessOutput> {
    capture_with_limit(program, args, env, timeout, cancel, CAPTURE_LIMIT).await
}

/// `capture`, keeping up to `stdout_limit` bytes of stdout (plan deviation 51). The output says
/// when it was cut (`stdout_truncated`).
pub(crate) async fn capture_with_limit(
    program: &Path,
    args: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
    timeout: Duration,
    cancel: CancellationToken,
    stdout_limit: usize,
) -> CoreResult<ProcessOutput> {
    let name = program
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let count = args.len();
    let mut spec = ProcessSpec::new(program, args, timeout);
    spec.env = env;
    let output = crate::process::run(
        spec,
        Output::Capture {
            stdout_limit,
            stderr_limit: CAPTURE_LIMIT,
        },
        cancel,
    )
    .await?;
    tracing::info!(program = %name, args = count, code = ?output.code, "cloud cli ran");
    Ok(output)
}

pub(crate) fn succeeded(tool: &str, output: ProcessOutput) -> CoreResult<ProcessOutput> {
    if output.success() {
        return Ok(output);
    }
    Err(IpcError::new(
        ErrorCode::Internal,
        failure_message(tool, &output),
    ))
}

/// What a failed run said: its stderr, else its stdout, sanitized and capped.
pub(crate) fn failure_message(tool: &str, output: &ProcessOutput) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let text = if stderr.trim().is_empty() {
        stdout.trim()
    } else {
        stderr.trim()
    };
    if text.is_empty() {
        return match output.code {
            Some(code) => format!("{tool} exited with status {code}."),
            None => format!("{tool} was stopped by a signal."),
        };
    }
    cap(&sanitize_text(text), MESSAGE_LIMIT)
}

/// `text` cut to at most `limit` bytes on a character boundary, with `…` when cut.
pub(crate) fn cap(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// A command's file name in lowercase, without `.exe`, `.cmd` or `.bat`, on any OS.
pub(crate) fn program_stem(program: &str) -> String {
    let name = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(program)
        .to_lowercase();
    for suffix in [".exe", ".cmd", ".bat"] {
        if let Some(stem) = name.strip_suffix(suffix) {
            return stem.to_owned();
        }
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aws_versions() {
        let (version, problem) =
            check_version(CloudTool::Aws, "aws-cli/2.34.13 Python/3.14.3 Linux/6.8\n");
        assert_eq!(version.as_deref(), Some("2.34.13"));
        assert_eq!(problem, None);
        let (_, problem) = check_version(CloudTool::Aws, "aws-cli/2.8.12 Python/3.9.11\n");
        assert_eq!(
            problem.as_deref(),
            Some("The wizard needs AWS CLI 2.9.0 or later.")
        );
        let (version, problem) = check_version(
            CloudTool::Aws,
            "\naws-cli/1.29.0 Python/3.11.4 botocore/1.31.0\n",
        );
        assert_eq!(version.as_deref(), Some("1.29.0"));
        assert_eq!(
            problem.as_deref(),
            Some("The wizard needs AWS CLI version 2.")
        );
        let (version, problem) = check_version(CloudTool::Aws, "something else");
        assert_eq!(version, None);
        assert_eq!(
            problem.as_deref(),
            Some("aws --version did not print an AWS CLI version.")
        );
    }

    #[test]
    fn gcloud_versions() {
        let gcloud = "{\"Google Cloud SDK\": \"589.0.0\", \"bq\": \"2.1.40\", \"core\": \"2026.10.09\"}\n\nWARNING: an update is available\n";
        assert_eq!(
            check_version(CloudTool::Gcloud, gcloud),
            (Some("589.0.0".to_owned()), None)
        );
        // No minimum (plan deviation 46): an answer the wizard cannot read blocks nothing.
        assert_eq!(
            check_version(CloudTool::Gcloud, "Google Cloud SDK 589.0.0\n"),
            (None, None)
        );
        assert_eq!(
            check_version(CloudTool::GkeGcloudAuthPlugin, "Kubernetes v0.5.10-gke.1\n"),
            (Some("v0.5.10-gke.1".to_owned()), None)
        );
        assert_eq!(
            check_version(CloudTool::GkeGcloudAuthPlugin, "plugin dev build\n"),
            (Some("plugin dev build".to_owned()), None)
        );
    }

    #[test]
    fn gcloud_env_sets_the_hooked_folder_and_prompts_off() {
        let home = tempfile::tempdir().unwrap();
        let cli = Cli::new(home.path());
        assert!(cli.gcloud_folder_env().is_empty());
        assert_eq!(
            cli.gcloud_env(),
            vec![("CLOUDSDK_CORE_DISABLE_PROMPTS".into(), "1".into())]
        );
        let dir = home.path().join("gcloud");
        cli.set_hooks(CloudTestHooks {
            gcloud_config_dir: Some(dir.clone()),
            ..CloudTestHooks::default()
        });
        assert_eq!(
            cli.gcloud_folder_env(),
            vec![("CLOUDSDK_CONFIG".into(), dir.clone().into_os_string())]
        );
        assert!(cli
            .gcloud_env()
            .contains(&("CLOUDSDK_CONFIG".into(), dir.into_os_string())));
    }

    fn output(code: i32, stdout: &str, stderr: &str) -> ProcessOutput {
        ProcessOutput {
            code: Some(code),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
            stdout_truncated: false,
            stderr_truncated: false,
        }
    }

    #[test]
    fn failure_messages() {
        assert_eq!(
            failure_message(
                "aws",
                &output(255, "out", "  An error occurred (AccessDenied)\n")
            ),
            "An error occurred (AccessDenied)"
        );
        assert_eq!(
            failure_message("aws", &output(1, " only stdout \n", "")),
            "only stdout"
        );
        assert_eq!(
            failure_message("aws", &output(3, "", "")),
            "aws exited with status 3."
        );
        let long = "é".repeat(5000);
        let capped = failure_message("aws", &output(1, "", &long));
        assert!(
            capped.len() <= MESSAGE_LIMIT + '…'.len_utf8(),
            "{}",
            capped.len()
        );
        assert!(capped.ends_with('…'));
        assert!(succeeded("aws", output(0, "ok", "")).is_ok());
        assert_eq!(
            succeeded("aws", output(2, "", "bad")).unwrap_err().message,
            "bad"
        );
    }

    #[test]
    fn config_file_order() {
        let home = tempfile::tempdir().unwrap();
        let cli = Cli::new(home.path());
        let hooked = home.path().join("hooked-config");
        cli.set_hooks(CloudTestHooks {
            aws_config_file: Some(hooked.clone()),
            ..CloudTestHooks::default()
        });
        assert_eq!(cli.aws_config_file(), hooked);
        assert_eq!(
            cli.aws_cache_dir(),
            home.path().join(".aws").join("sso").join("cache")
        );
        let env = cli.aws_env();
        assert!(env.contains(&("AWS_CONFIG_FILE".into(), hooked.into_os_string())));
        assert!(env.contains(&("AWS_PAGER".into(), OsString::new())));
    }

    #[test]
    fn program_stems() {
        assert_eq!(program_stem("aws"), "aws");
        assert_eq!(program_stem("/usr/local/bin/aws"), "aws");
        assert_eq!(
            program_stem(r"C:\Program Files\Amazon\AWSCLIV2\AWS.EXE"),
            "aws"
        );
        assert_eq!(program_stem(r"C:\az\az.cmd"), "az");
        assert_eq!(
            program_stem("gke-gcloud-auth-plugin.exe"),
            "gke-gcloud-auth-plugin"
        );
        assert_eq!(program_stem("/opt/aws-wrapper"), "aws-wrapper");
    }

    #[test]
    fn azure_versions() {
        let az = "{\n  \"azure-cli\": \"2.80.0\",\n  \"azure-cli-core\": \"2.80.0\",\n  \"extensions\": {}\n}\n\nWARNING: a newer version is available\n";
        assert_eq!(
            check_version(CloudTool::Az, az),
            (Some("2.80.0".to_owned()), None)
        );
        assert_eq!(check_version(CloudTool::Az, "not json\n"), (None, None));
        let kubelogin = "kubelogin version \ngit hash: v0.2.10/0123abc\nGo version: go1.24.0\n";
        assert_eq!(
            check_version(CloudTool::Kubelogin, kubelogin),
            (Some("v0.2.10".to_owned()), None)
        );
        assert_eq!(
            check_version(CloudTool::Kubelogin, "kubelogin dev build\n"),
            (Some("kubelogin dev build".to_owned()), None)
        );
    }
}

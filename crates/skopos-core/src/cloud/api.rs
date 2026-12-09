//! The cloud wizard's and Sign in again's calls on `AppCore`.

use tokio_util::sync::CancellationToken;

use super::aws::{self, os_args};
use super::cli::QUICK_TIMEOUT;
use super::{
    validate, AwsConfigView, AwsProfile, AwsProfileSave, AwsSsoSession, CloudProvider,
    CloudTestHooks, CloudTool, CloudToolStatus,
};
use crate::app_core::AppCore;
use crate::error::{CoreResult, ErrorCode, IpcError};

impl AppCore {
    /// Tests and e2e builds point the cloud CLIs, the portal and the AWS config elsewhere.
    pub fn set_cloud_test_hooks(&self, hooks: CloudTestHooks) {
        self.cloud().cli.set_hooks(hooks);
    }

    /// The tools `provider`'s wizard needs, whether each is on the search path, and its version.
    pub async fn cloud_tools(&self, provider: CloudProvider) -> Vec<CloudToolStatus> {
        let mut statuses = Vec::new();
        for tool in CloudTool::for_provider(provider).iter().copied() {
            statuses.push(self.cloud().cli.status(tool).await);
        }
        statuses
    }

    /// The SSO sessions and profiles in the AWS config file.
    pub async fn cloud_aws_config(&self) -> CoreResult<AwsConfigView> {
        let path = self.cloud().cli.aws_config_file();
        crate::blocking::blocking(move || aws::config::read(&path)).await
    }

    /// Appends an `[sso-session]` section (spec D15) and returns the file as it now is.
    pub async fn cloud_aws_session_save(
        &self,
        session: AwsSsoSession,
    ) -> CoreResult<AwsConfigView> {
        let path = self.cloud().cli.aws_config_file();
        crate::blocking::blocking(move || {
            aws::config::append_session(&path, &session)?;
            aws::config::read(&path)
        })
        .await
    }

    /// Writes an SSO profile with four `aws configure set` runs (spec §6.1.2).
    pub async fn cloud_aws_profile_save(&self, profile: AwsProfileSave) -> CoreResult<AwsProfile> {
        validate::profile_name(&profile.name)?;
        validate::profile_name(&profile.session)?;
        validate::aws_account_id(&profile.account_id)?;
        validate::aws_role_name(&profile.role_name)?;
        validate::aws_region(&profile.region)?;
        let before = self.cloud_aws_config().await?;
        let path = before.config_path.clone();
        if before.profile_names.contains(&profile.name) {
            return Err(IpcError::new(
                ErrorCode::Conflict,
                format!(
                    "A profile named {} already exists in {path}. Pick another name.",
                    profile.name
                ),
            ));
        }
        if !before.sessions.iter().any(|s| s.name == profile.session) {
            return Err(IpcError::new(
                ErrorCode::NotFound,
                format!(
                    "There is no SSO session named {} in {path}.",
                    profile.session
                ),
            ));
        }
        let settings: Vec<(&'static str, String)> = vec![
            ("sso_session", profile.session.clone()),
            ("sso_account_id", profile.account_id.clone()),
            ("sso_role_name", profile.role_name.clone()),
            ("region", profile.region.clone()),
        ];
        for (key, value) in settings {
            let args = os_args(&["configure", "set", key, &value, "--profile", &profile.name]);
            if let Err(error) = aws::run_aws(
                &self.cloud().cli,
                args,
                QUICK_TIMEOUT,
                CancellationToken::new(),
            )
            .await
            {
                return Err(IpcError::new(
                    error.code,
                    format!(
                        "{}\nThe profile {} in {path} may be incomplete. Finish or remove it there.",
                        error.message, profile.name
                    ),
                ));
            }
        }
        let after = self.cloud_aws_config().await?;
        after
            .profiles
            .into_iter()
            .find(|p| p.name == profile.name)
            .ok_or_else(|| {
                IpcError::new(
                    ErrorCode::Internal,
                    format!(
                        "aws configure set ran, but the profile {} in {path} is not complete.",
                        profile.name
                    ),
                )
            })
    }
}

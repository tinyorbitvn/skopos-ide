//! The cloud wizard's and Sign in again's calls on `AppCore`.

use tokio_util::sync::CancellationToken;

use k8s_openapi::jiff::Timestamp;

use super::aws::cache;
use super::aws::portal::{self, Portal};
use super::aws::{self, os_args};
use super::cli::QUICK_TIMEOUT;
use super::{
    validate, AwsAccount, AwsConfigView, AwsProfile, AwsProfileSave, AwsSsoSession, CloudProvider,
    CloudTestHooks, CloudTool, CloudToolStatus, SignInStatus, SignInTarget,
};
use crate::app_core::AppCore;
use crate::error::{CoreResult, ErrorCode, IpcError};
use crate::secrets::Secret;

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

    /// Whether the target has a token that is good for 5 more minutes (spec §6.1.3).
    pub async fn cloud_sign_in_status(&self, target: SignInTarget) -> CoreResult<SignInStatus> {
        let view = self.cloud_aws_config().await?;
        let key = cache::cache_key(&aws::session_key(&view, &target)?);
        let dir = self.cloud().cli.aws_cache_dir();
        let token = crate::blocking::blocking(move || Ok(cache::read_token(&dir, &key))).await?;
        Ok(
            match token.filter(|token| cache::is_fresh(token.expires_at, Timestamp::now())) {
                Some(token) => SignInStatus {
                    signed_in: true,
                    expires_at: Some(token.expires_at.to_string()),
                },
                None => SignInStatus {
                    signed_in: false,
                    expires_at: None,
                },
            },
        )
    }

    /// The accounts the person may use through `session`.
    pub async fn cloud_aws_accounts(&self, session: String) -> CoreResult<Vec<AwsAccount>> {
        let (portal, token) = self.aws_portal(&session).await?;
        portal.accounts(&token).await
    }

    /// The roles the person may take in `account_id` through `session`.
    pub async fn cloud_aws_roles(
        &self,
        session: String,
        account_id: String,
    ) -> CoreResult<Vec<String>> {
        validate::aws_account_id(&account_id)?;
        let (portal, token) = self.aws_portal(&session).await?;
        portal.roles(&token, &account_id).await
    }

    async fn aws_portal(&self, session: &str) -> CoreResult<(Portal, Secret)> {
        validate::profile_name(session)?;
        let view = self.cloud_aws_config().await?;
        let Some(found) = view.sessions.iter().find(|s| s.name == session).cloned() else {
            return Err(IpcError::new(
                ErrorCode::NotFound,
                format!(
                    "There is no SSO session named {session} in {}.",
                    view.config_path
                ),
            ));
        };
        // Spec 14: the portal host assumes the commercial partition, so the wizard asks for
        // the account and role by hand elsewhere.
        if found.region.starts_with("cn-") || found.region.starts_with("us-gov-") {
            return Err(IpcError::new(
                ErrorCode::Unsupported,
                "The account list is not available in this AWS partition. Type the account ID and role name.",
            ));
        }
        let dir = self.cloud().cli.aws_cache_dir();
        let key = cache::cache_key(&found.name);
        let token = crate::blocking::blocking(move || Ok(cache::read_token(&dir, &key))).await?;
        let Some(token) = token.filter(|token| cache::is_fresh(token.expires_at, Timestamp::now()))
        else {
            return Err(IpcError::new(ErrorCode::Unauthorized, portal::EXPIRED));
        };
        let hooks = self.cloud().cli.hooks();
        let base = portal::portal_base(&found.region, hooks.aws_portal_base.as_deref());
        let proxy = self.prefs_get().http_proxy;
        let portal = Portal::new(base, proxy.as_deref(), hooks.aws_portal_base.is_none())?;
        Ok((portal, token.token))
    }
}

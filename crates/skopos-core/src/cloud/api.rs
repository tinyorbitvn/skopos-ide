//! The cloud wizard's and Sign in again's calls on `AppCore`.

use std::collections::HashSet;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use k8s_openapi::jiff::Timestamp;

use super::aws::cache;
use super::aws::portal::{self, Portal};
use super::aws::{self, os_args};
use super::cli::QUICK_TIMEOUT;
use super::runs::{self, SignInCommand};
use super::CloudRunEvent;
use super::{
    validate, AwsAccount, AwsConfigView, AwsProfile, AwsProfileSave, AwsSsoSession, CloudProvider,
    CloudTestHooks, CloudTool, CloudToolStatus, DiscoverRequest, Discovery, SignInStatus,
    SignInTarget,
};
use crate::app_core::AppCore;
use crate::error::{CoreResult, ErrorCode, IpcError};
use crate::secrets::Secret;

/// What a run that ended well still needs before it counts as signed in.
pub(crate) enum AfterRun {
    /// The wizard: the CLI's token cache must now hold a fresh token for the target.
    CheckAws(SignInTarget),
}

impl AppCore {
    /// The regions enabled for `profile`'s account.
    pub async fn cloud_aws_regions(&self, profile: String) -> CoreResult<Vec<String>> {
        let found = self.aws_profile(&profile).await?;
        aws::eks::regions(&self.cloud().cli, &found).await
    }

    /// The clusters the request's profile can see in its locations (spec §6.1.6).
    pub async fn cloud_discover(&self, request: DiscoverRequest) -> CoreResult<Discovery> {
        match request {
            DiscoverRequest::Aws { profile, regions } => {
                if regions.is_empty() || regions.len() > 40 {
                    return Err(IpcError::new(
                        ErrorCode::InvalidInput,
                        "Pick between 1 and 40 regions.",
                    ));
                }
                for region in &regions {
                    validate::aws_region(region)?;
                }
                let found = self.aws_profile(&profile).await?;
                let catalog: HashSet<String> = self
                    .catalog_list()
                    .into_iter()
                    .map(|entry| entry.id)
                    .collect();
                let added = self
                    .cloud()
                    .imports
                    .added(&catalog, CloudProvider::Aws, &profile);
                aws::eks::discover(&self.cloud().cli, &found, regions, &added).await
            }
        }
    }

    pub(crate) async fn aws_profile(&self, name: &str) -> CoreResult<AwsProfile> {
        validate::profile_name(name)?;
        let view = self.cloud_aws_config().await?;
        let missing = format!(
            "There is no SSO profile named {name} in {}.",
            view.config_path
        );
        view.profiles
            .into_iter()
            .find(|profile| profile.name == name)
            .ok_or_else(|| IpcError::new(ErrorCode::NotFound, missing))
    }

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

    /// Starts `aws sso login` for the wizard's session or profile in window `owner`.
    pub async fn cloud_sign_in(
        &self,
        target: SignInTarget,
        owner: String,
        events: mpsc::Sender<CloudRunEvent>,
    ) -> CoreResult<String> {
        let view = self.cloud_aws_config().await?;
        aws::session_key(&view, &target)?;
        let (flag, name) = match &target {
            SignInTarget::AwsSession { name } => ("--sso-session", name.clone()),
            SignInTarget::AwsProfile { name } => ("--profile", name.clone()),
        };
        let cli = &self.cloud().cli;
        let command = SignInCommand {
            program: cli.require(CloudTool::Aws)?,
            args: os_args(&["sso", "login", flag, &name]),
            env: cli.aws_env(),
            tool: "aws sso login".to_owned(),
        };
        self.cloud_run_spawn(&owner, command, events, AfterRun::CheckAws(target))
    }

    /// Stops a sign-in. Its window gets its `Finished`.
    pub fn cloud_run_cancel(&self, run_id: &str) {
        self.cloud().runs.cancel(run_id);
    }

    pub(crate) fn cloud_run_spawn(
        &self,
        owner: &str,
        command: SignInCommand,
        events: mpsc::Sender<CloudRunEvent>,
        after: AfterRun,
    ) -> CoreResult<String> {
        let (id, stop) = self.cloud().runs.start(owner)?;
        let core = self.clone();
        let run_id = id.clone();
        tokio::spawn(async move {
            let mut finished = runs::drive(command, stop, &events).await;
            if matches!(finished, CloudRunEvent::Finished { ok: true, .. }) {
                finished = core.cloud_after_run(after).await;
            }
            // Before `Finished`, so the window may start another run as soon as it reads it.
            core.cloud().runs.finish(&run_id);
            let _ = events.send(finished).await;
        });
        Ok(id)
    }

    async fn cloud_after_run(&self, after: AfterRun) -> CloudRunEvent {
        match after {
            AfterRun::CheckAws(target) => match self.cloud_sign_in_status(target).await {
                Ok(status) if status.signed_in => CloudRunEvent::Finished {
                    ok: true,
                    message: None,
                },
                Ok(_) => CloudRunEvent::Finished {
                    ok: false,
                    message: Some(format!(
                        "aws sso login finished, but no sign-in was found in {}.",
                        self.cloud().cli.aws_cache_dir().display()
                    )),
                },
                Err(error) => CloudRunEvent::Finished {
                    ok: false,
                    message: Some(error.message),
                },
            },
        }
    }
}

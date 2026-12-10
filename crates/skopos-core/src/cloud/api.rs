//! The cloud wizard's and Sign in again's calls on `AppCore`.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use k8s_openapi::jiff::Timestamp;

use super::aws::cache;
use super::aws::eks;
use super::aws::portal::{self, Portal};
use super::aws::{self, os_args};
use super::azure;
use super::cli::{capture, succeeded, Cli, QUICK_TIMEOUT};
use super::gcp;
use super::import::{self, Staged};
use super::runs::{self, RunCommand, RunKind};
use super::CloudRunEvent;
use super::{
    validate, AwsAccount, AwsConfigView, AwsProfile, AwsProfileSave, AwsSsoSession,
    AzureSubscription, AzureSubscriptionRef, CloudProvider, CloudTestHooks, CloudTool,
    CloudToolStatus, DiscoverRequest, Discovery, GcpConfiguration, GcpProject, SignInStatus,
    SignInTarget,
};
use super::{
    CloudCluster, CloudImport, ImportItem, ImportOutcome, PreparedCluster, PreparedCredential,
};
use kube::config::Kubeconfig;

use super::recognize::{recognize, Recognized};
use super::ClusterSignIn;
use crate::app_core::{AppCore, CoreEvent};
use crate::cluster::{exec_command, prepare_kubeconfig, ConnectionState, ExecConsent, FailureKind};
use crate::error::{CoreResult, ErrorCode, IpcError};
use crate::kubeconfig::ClusterId;
use crate::secrets::Secret;

/// What a run that ended well still needs before it counts as signed in.
pub(crate) enum AfterRun {
    /// The wizard: the CLI's token cache must now hold a fresh token for the target.
    Check(SignInTarget),
    /// Sign in again: reconnect the cluster and every cluster waiting on the same sign-in.
    Reconnect { cluster: ClusterId, key: String },
    /// An install: the plugin must now be on the search path (plan deviation 44).
    Install,
}

/// The CLIs one prepare batch runs (plan deviation 30).
enum Programs {
    Aws(PathBuf),
    Azure {
        az: PathBuf,
        kubelogin: PathBuf,
    },
    /// gcloud, and each configuration's pinned account or the message its rows show.
    Gcp {
        gcloud: PathBuf,
        accounts: HashMap<String, Result<String, String>>,
    },
}

impl AppCore {
    /// The regions enabled for `profile`'s account.
    pub async fn cloud_aws_regions(&self, profile: String) -> CoreResult<Vec<String>> {
        let found = self.aws_profile(&profile).await?;
        aws::eks::regions(&self.cloud().cli, &found).await
    }

    /// The enabled subscriptions the Azure CLI is signed in to (spec §6.2).
    pub async fn cloud_azure_subscriptions(&self) -> CoreResult<Vec<AzureSubscription>> {
        azure::subscriptions(&self.cloud().cli).await
    }

    /// gcloud's configurations (spec §6.3).
    pub async fn cloud_gcp_configurations(&self) -> CoreResult<Vec<GcpConfiguration>> {
        gcp::configurations(&self.cloud().cli).await
    }

    /// Creates a gcloud configuration without activating it (plan deviation 40) and returns
    /// the configurations as they now are.
    pub async fn cloud_gcp_configuration_create(
        &self,
        name: String,
    ) -> CoreResult<Vec<GcpConfiguration>> {
        let cli = &self.cloud().cli;
        gcp::create_configuration(cli, &name).await?;
        gcp::configurations(cli).await
    }

    /// The projects a gcloud configuration's account can see (spec §6.3).
    pub async fn cloud_gcp_projects(&self, configuration: String) -> CoreResult<Vec<GcpProject>> {
        gcp::projects(&self.cloud().cli, &configuration).await
    }

    /// The clusters the request can see in its locations (spec §6.1.6, §6.2, §6.3).
    pub async fn cloud_discover(&self, request: DiscoverRequest) -> CoreResult<Discovery> {
        let catalog: HashSet<String> = self
            .catalog_list()
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        match request {
            DiscoverRequest::Aws { profile, regions } => {
                if regions.is_empty() || regions.len() > 40 {
                    return Err(IpcError::new(
                        ErrorCode::InvalidInput,
                        "Pick between 1 and 40 regions.",
                    ));
                }
                let mut unique: Vec<String> = Vec::new();
                for region in regions {
                    validate::aws_region(&region)?;
                    if !unique.contains(&region) {
                        unique.push(region);
                    }
                }
                let found = self.aws_profile(&profile).await?;
                let added = self
                    .cloud()
                    .imports
                    .added(&catalog, CloudProvider::Aws, &profile);
                aws::eks::discover(&self.cloud().cli, &found, unique, &added).await
            }
            DiscoverRequest::Azure { subscriptions } => {
                if subscriptions.is_empty() || subscriptions.len() > 40 {
                    return Err(IpcError::new(
                        ErrorCode::InvalidInput,
                        "Pick between 1 and 40 subscriptions.",
                    ));
                }
                let mut picked: Vec<AzureSubscriptionRef> = Vec::new();
                for subscription in subscriptions {
                    validate::azure_subscription_id(&subscription.id)?;
                    let id = subscription.id.to_ascii_lowercase();
                    if picked.iter().all(|seen| seen.id != id) {
                        picked.push(AzureSubscriptionRef {
                            id,
                            name: subscription.name,
                        });
                    }
                }
                let mut added = HashSet::new();
                for subscription in &picked {
                    added.extend(self.cloud().imports.added(
                        &catalog,
                        CloudProvider::Azure,
                        &subscription.id,
                    ));
                }
                azure::discover(&self.cloud().cli, picked, &added).await
            }
            DiscoverRequest::Gcp {
                configuration,
                projects,
            } => {
                if projects.is_empty() || projects.len() > 40 {
                    return Err(IpcError::new(
                        ErrorCode::InvalidInput,
                        "Pick between 1 and 40 projects.",
                    ));
                }
                validate::gcloud_configuration(&configuration)?;
                let mut unique: Vec<String> = Vec::new();
                for project in projects {
                    validate::gcp_project_id(&project)?;
                    if !unique.contains(&project) {
                        unique.push(project);
                    }
                }
                let cli = &self.cloud().cli;
                gcp::require_configuration(cli, cli.gcloud_env(), &configuration).await?;
                let added =
                    self.cloud()
                        .imports
                        .added(&catalog, CloudProvider::Gcp, &configuration);
                gcp::discover(cli, &configuration, unique, &added).await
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

    /// Whether the target is signed in. AWS: the cache holds a token good for 5 more minutes
    /// (spec §6.1.3). Azure: `az account show` succeeds (spec §6.2). Google Cloud: `gcloud auth list` marks an account active (plan deviation 42).
    pub async fn cloud_sign_in_status(&self, target: SignInTarget) -> CoreResult<SignInStatus> {
        let target = match target {
            SignInTarget::Azure {} => return azure::status(&self.cloud().cli).await,
            SignInTarget::Gcp { configuration } => {
                return gcp::status(&self.cloud().cli, &configuration).await
            }
            aws => aws,
        };
        let view = self.cloud_aws_config().await?;
        let key = cache::cache_key(&aws::session_key(&view, &target)?);
        let dir = self.cloud().cli.aws_cache_dir();
        let token = crate::blocking::blocking(move || Ok(cache::read_token(&dir, &key))).await?;
        Ok(
            match token.filter(|token| cache::is_fresh(token.expires_at, Timestamp::now())) {
                Some(token) => SignInStatus {
                    signed_in: true,
                    expires_at: Some(token.expires_at.to_string()),
                    account: None,
                },
                None => SignInStatus {
                    signed_in: false,
                    expires_at: None,
                    account: None,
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
        // The region becomes part of the host the token is sent to, and the config file is
        // read as the person left it: anything but a region name never reaches a URL.
        if validate::aws_region(&found.region).is_err() {
            return Err(IpcError::new(
                ErrorCode::InvalidInput,
                format!(
                    "The SSO session {session} in {} has no valid sso_region.",
                    view.config_path
                ),
            ));
        }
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

    /// Starts the wizard's sign-in in window `owner`: `aws sso login` for an AWS session or
    /// profile, `az login` for Azure, `gcloud auth login` for a gcloud configuration.
    pub async fn cloud_sign_in(
        &self,
        target: SignInTarget,
        owner: String,
        events: mpsc::Sender<CloudRunEvent>,
    ) -> CoreResult<String> {
        let cli = &self.cloud().cli;
        let command = match &target {
            SignInTarget::AwsSession { name } => {
                self.aws_sign_in_command(&target, "--sso-session", name)
                    .await?
            }
            SignInTarget::AwsProfile { name } => {
                self.aws_sign_in_command(&target, "--profile", name).await?
            }
            SignInTarget::Azure {} => azure::sign_in_command(cli)?,
            SignInTarget::Gcp { configuration } => gcp::sign_in_command(cli, configuration).await?,
        };
        self.cloud_run_spawn(&owner, command, events, AfterRun::Check(target))
    }

    /// Installs a missing tool in window `owner` (spec §5.1): only the GKE plugin, with
    /// gcloud's component manager (plan deviation 44). One run per window, sign-ins included.
    pub async fn cloud_install_plugin(
        &self,
        tool: CloudTool,
        owner: String,
        events: mpsc::Sender<CloudRunEvent>,
    ) -> CoreResult<String> {
        if tool != CloudTool::GkeGcloudAuthPlugin {
            return Err(IpcError::new(
                ErrorCode::InvalidInput,
                "Only gke-gcloud-auth-plugin can be installed from the app.",
            ));
        }
        let command = gcp::install_command(&self.cloud().cli)?;
        self.cloud_run_spawn(&owner, command, events, AfterRun::Install)
    }

    /// `aws sso login` for a session or profile the AWS config file has.
    async fn aws_sign_in_command(
        &self,
        target: &SignInTarget,
        flag: &str,
        name: &str,
    ) -> CoreResult<RunCommand> {
        let view = self.cloud_aws_config().await?;
        aws::session_key(&view, target)?;
        let cli = &self.cloud().cli;
        Ok(RunCommand {
            program: cli.require(CloudTool::Aws)?,
            args: os_args(&["sso", "login", flag, name]),
            env: cli.aws_env(),
            tool: "aws sso login".to_owned(),
            kind: RunKind::SignIn,
        })
    }

    /// What Sign in again would run for cluster `id`, or `None` when its kubeconfig uses no
    /// sign-in the app knows (spec §9.2).
    pub async fn cluster_cloud_sign_in_target(
        &self,
        id: ClusterId,
    ) -> CoreResult<Option<ClusterSignIn>> {
        let Some(found) = self.cluster_recognized(&id).await? else {
            return Ok(None);
        };
        Ok(Some(ClusterSignIn {
            tool: found.tool,
            tool_found: self.cloud().cli.find(found.tool).is_some(),
            install_url: found.tool.install_url().to_owned(),
            display: found.display,
            account: found.account,
        }))
    }

    /// Runs the cluster's sign-in in window `owner`; when it ends well, reconnects the cluster
    /// and every cluster waiting on the same sign-in (spec §9.3).
    pub async fn cluster_cloud_sign_in(
        &self,
        id: ClusterId,
        owner: String,
        events: mpsc::Sender<CloudRunEvent>,
    ) -> CoreResult<String> {
        let Some(found) = self.cluster_recognized(&id).await? else {
            return Err(IpcError::new(
                ErrorCode::Unsupported,
                "This cluster's kubeconfig does not use a sign-in the app knows.",
            ));
        };
        let cli = &self.cloud().cli;
        let mut env = match found.tool {
            CloudTool::Aws => cli.aws_env(),
            // Prompts stay on: the sign-in may ask (plan deviation 41).
            CloudTool::Gcloud => cli.gcloud_folder_env(),
            _ => Vec::new(),
        };
        // Later entries win, so the plugin's own config file or folder replaces the default.
        env.extend(
            found
                .env
                .iter()
                .map(|(name, value)| (name.into(), value.into())),
        );
        // gcloud auth login writes the account into the entry's configuration, which must
        // still exist (plan deviation 39). An entry without one signs in to the active
        // configuration, as its plugin runs in it.
        let configuration = found
            .env
            .iter()
            .rev()
            .find(|(name, _)| name == gcp::CONFIG_VAR)
            .map(|(_, value)| value.clone());
        if let (CloudTool::Gcloud, Some(configuration)) = (found.tool, configuration) {
            let mut listing = cli.gcloud_env();
            listing.extend(
                found
                    .env
                    .iter()
                    .filter(|(name, _)| name == "CLOUDSDK_CONFIG")
                    .map(|(name, value)| (name.into(), value.into())),
            );
            gcp::require_configuration(cli, listing, &configuration).await?;
        }
        let command = RunCommand {
            program: cli.require(found.tool)?,
            args: found.args.iter().map(OsString::from).collect(),
            env,
            tool: found.display.clone(),
            kind: RunKind::SignIn,
        };
        self.cloud_run_spawn(
            &owner,
            command,
            events,
            AfterRun::Reconnect {
                cluster: id,
                key: found.key,
            },
        )
    }

    /// The CLI sign-in for a cluster's exec plugin. Only a plugin the person allowed exactly,
    /// as a connect requires, is recognised: the sign-in runs with the plugin's own config
    /// paths, so a kubeconfig changed since the last consent gets no sign-in until a reconnect
    /// asks again.
    async fn cluster_recognized(&self, id: &ClusterId) -> CoreResult<Option<Recognized>> {
        let entry = self.context_entry(id)?;
        let data = self.data_dir().to_path_buf();
        let core = self.clone();
        let id = id.clone();
        crate::blocking::blocking(move || {
            let scratch = tempfile::tempdir_in(&data)?;
            let dest = scratch.path().join("kubeconfig");
            crate::kubeconfig::extract_context(
                Path::new(&entry.source_path),
                &entry.context_name,
                &dest,
            )?;
            let Ok(kubeconfig) = Kubeconfig::read_from(&dest) else {
                return Ok(None);
            };
            Ok(core
                .consent_exec_command(&id, &kubeconfig)
                .filter(|command| core.exec_allowed(&id, command))
                .and_then(|command| recognize(&command.command, &command.args, &command.env)))
        })
        .await
    }

    /// Stops a sign-in. Its window gets its `Finished`.
    pub fn cloud_run_cancel(&self, run_id: &str) {
        self.cloud().runs.cancel(run_id);
    }

    pub(crate) fn cloud_run_spawn(
        &self,
        owner: &str,
        command: RunCommand,
        events: mpsc::Sender<CloudRunEvent>,
        after: AfterRun,
    ) -> CoreResult<String> {
        let (id, stop) = self.cloud().runs.start(owner, command.kind)?;
        let core = self.clone();
        let run_id = id.clone();
        tokio::spawn(async move {
            let (mut finished, cli_failed) = runs::drive(command, stop, &events).await;
            if cli_failed && matches!(after, AfterRun::Install) {
                let packaged = matches!(
                    &finished,
                    CloudRunEvent::Finished { message: Some(message), .. }
                        if gcp::package_managed(message)
                );
                let _ = events.send(CloudRunEvent::InstallFailed { packaged }).await;
            }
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
            AfterRun::Check(target) => {
                let signed_out = still_signed_out(&self.cloud().cli, &target);
                match self.cloud_sign_in_status(target).await {
                    Ok(status) if status.signed_in => CloudRunEvent::Finished {
                        ok: true,
                        message: None,
                    },
                    Ok(_) => CloudRunEvent::Finished {
                        ok: false,
                        message: Some(signed_out),
                    },
                    Err(error) => CloudRunEvent::Finished {
                        ok: false,
                        message: Some(error.message),
                    },
                }
            }
            AfterRun::Install => match gcp::after_install(&self.cloud().cli) {
                Ok(()) => CloudRunEvent::Finished {
                    ok: true,
                    message: None,
                },
                Err(message) => CloudRunEvent::Finished {
                    ok: false,
                    message: Some(message),
                },
            },
            AfterRun::Reconnect { cluster, key } => {
                let mut targets = vec![cluster.clone()];
                for entry in self.catalog_list() {
                    let waiting = matches!(
                        entry.state,
                        ConnectionState::Failed {
                            kind: FailureKind::SignInRequired,
                            ..
                        }
                    );
                    if entry.id == cluster || !waiting {
                        continue;
                    }
                    if let Ok(Some(found)) = self.cluster_recognized(&entry.id).await {
                        if found.key == key {
                            targets.push(entry.id);
                        }
                    }
                }
                for id in targets {
                    if let Err(error) = self.cluster_connect(&id).await {
                        tracing::warn!("cannot reconnect {id} after a sign-in: {}", error.message);
                    }
                }
                CloudRunEvent::Finished {
                    ok: true,
                    message: None,
                }
            }
        }
    }

    /// Writes each cluster's kubeconfig into window `owner`'s staging folder and reports the
    /// exact credential command (spec §7.1, D16). Replaces the window's earlier batch.
    pub async fn cloud_import_prepare(
        &self,
        owner: String,
        mut clusters: Vec<CloudCluster>,
    ) -> CoreResult<Vec<PreparedCluster>> {
        if clusters.is_empty() || clusters.len() > 100 {
            return Err(IpcError::new(
                ErrorCode::InvalidInput,
                "Pick between 1 and 100 clusters.",
            ));
        }
        let provider = clusters[0].provider;
        if clusters.iter().any(|cluster| cluster.provider != provider) {
            return Err(IpcError::new(
                ErrorCode::InvalidInput,
                "Pick clusters from one cloud at a time.",
            ));
        }
        // Every value is checked before anything runs.
        for cluster in &mut clusters {
            self.check_cluster(cluster).await?;
            if cluster.provider == CloudProvider::Azure {
                cluster.profile = cluster.profile.to_ascii_lowercase();
            }
        }
        let cli = &self.cloud().cli;
        let programs = match provider {
            CloudProvider::Aws => Programs::Aws(cli.require(CloudTool::Aws)?),
            CloudProvider::Azure => Programs::Azure {
                az: cli.require(CloudTool::Az)?,
                kubelogin: cli.require(CloudTool::Kubelogin)?,
            },
            CloudProvider::Gcp => {
                let gcloud = cli.require(CloudTool::Gcloud)?;
                // Every entry runs the plugin, so none is added without it (plan deviation 54).
                cli.require(CloudTool::GkeGcloudAuthPlugin)?;
                let mut accounts = HashMap::new();
                for cluster in &clusters {
                    if accounts.contains_key(&cluster.profile) {
                        continue;
                    }
                    gcp::require_configuration(cli, cli.gcloud_env(), &cluster.profile).await?;
                    let account = gcp::pinned_account(cli, &cluster.profile).await;
                    accounts.insert(cluster.profile.clone(), account);
                }
                Programs::Gcp { gcloud, accounts }
            }
        };
        let mut taken: HashSet<String> = self
            .catalog_list()
            .into_iter()
            .map(|entry| entry.context_name)
            .collect();
        let staging = self.cloud().staging.begin(&owner)?;
        let mut prepared = Vec::new();
        let mut items = HashMap::new();
        for (index, cluster) in clusters.into_iter().enumerate() {
            let prepare_id = format!("p{}", index + 1);
            let context_name = import::unique_name(
                &cluster.context_name,
                &import::clash_suffix(&cluster),
                &taken,
            );
            taken.insert(context_name.clone());
            let file = staging.join(&prepare_id).join("kubeconfig");
            let outcome = match &programs {
                Programs::Aws(program) => {
                    self.prepare_eks(program, &cluster, &context_name, &file)
                        .await
                }
                Programs::Azure { az, kubelogin } => {
                    azure::prepare(cli, az, kubelogin, &cluster, &context_name, &file).await
                }
                Programs::Gcp { gcloud, accounts } => match accounts.get(&cluster.profile) {
                    Some(Ok(account)) => {
                        gcp::prepare(cli, gcloud, account, &cluster, &context_name, &file).await
                    }
                    Some(Err(message)) => Err(message.clone()),
                    None => Err(import::UNEXPECTED.to_owned()),
                },
            };
            let (credential, failure) = match outcome {
                Ok(credential) => (Some(credential), None),
                Err(message) => (None, Some(message)),
            };
            prepared.push(PreparedCluster {
                prepare_id: prepare_id.clone(),
                identity: cluster.identity.clone(),
                name: cluster.name.clone(),
                location: cluster.location.clone(),
                context_name: context_name.clone(),
                credential,
                failure: failure.clone(),
            });
            items.insert(
                prepare_id,
                Staged {
                    cluster,
                    file,
                    context_name,
                    failure,
                },
            );
        }
        self.cloud().staging.finish(&owner, &staging, items);
        Ok(prepared)
    }

    async fn check_cluster(&self, cluster: &CloudCluster) -> CoreResult<()> {
        match cluster.provider {
            CloudProvider::Aws => {
                validate::eks_cluster_name(&cluster.name)?;
                validate::aws_region(&cluster.location)?;
                validate::context_name(&cluster.context_name)?;
                let profile = self.aws_profile(&cluster.profile).await?;
                if cluster.identity
                    != eks::identity(&cluster.location, &profile.account_id, &cluster.name)
                {
                    return Err(IpcError::new(
                        ErrorCode::InvalidInput,
                        "The cluster does not belong to its profile's account.",
                    ));
                }
                Ok(())
            }
            CloudProvider::Azure => {
                validate::aks_cluster_name(&cluster.name)?;
                validate::azure_location(&cluster.location)?;
                validate::context_name(&cluster.context_name)?;
                validate::azure_subscription_id(&cluster.profile)?;
                let group = cluster.resource_group.as_deref().ok_or_else(|| {
                    IpcError::new(
                        ErrorCode::InvalidInput,
                        "The cluster has no resource group.",
                    )
                })?;
                validate::azure_resource_group(group)?;
                if cluster.identity != azure::identity(&cluster.profile, group, &cluster.name) {
                    return Err(IpcError::new(
                        ErrorCode::InvalidInput,
                        "The cluster does not match its subscription and resource group.",
                    ));
                }
                Ok(())
            }
            CloudProvider::Gcp => {
                validate::gke_cluster_name(&cluster.name)?;
                validate::gcp_location(&cluster.location)?;
                validate::context_name(&cluster.context_name)?;
                validate::gcloud_configuration(&cluster.profile)?;
                let project = cluster.project.as_deref().ok_or_else(|| {
                    IpcError::new(ErrorCode::InvalidInput, "The cluster has no project.")
                })?;
                validate::gcp_project_id(project)?;
                if cluster.identity != gcp::identity(project, &cluster.location, &cluster.name) {
                    return Err(IpcError::new(
                        ErrorCode::InvalidInput,
                        "The cluster does not match its project and location.",
                    ));
                }
                Ok(())
            }
        }
    }

    async fn prepare_eks(
        &self,
        program: &Path,
        cluster: &CloudCluster,
        context_name: &str,
        file: &Path,
    ) -> Result<PreparedCredential, String> {
        let mut args = os_args(&[
            "eks",
            "update-kubeconfig",
            "--name",
            &cluster.name,
            "--region",
            &cluster.location,
            "--profile",
            &cluster.profile,
            "--kubeconfig",
        ]);
        args.push(file.as_os_str().to_owned());
        args.push(OsString::from("--alias"));
        args.push(OsString::from(context_name));
        let ran = capture(
            program,
            args,
            self.cloud().cli.aws_env(),
            eks::UPDATE_TIMEOUT,
            CancellationToken::new(),
        )
        .await
        .and_then(|output| succeeded("aws", output));
        if let Err(error) = ran {
            return Err(error.message);
        }
        let (file, name) = (file.to_path_buf(), context_name.to_owned());
        crate::blocking::blocking(move || {
            Ok(import::post_process(&file, &name, CloudProvider::Aws))
        })
        .await
        .map_err(|error| error.message)?
    }

    /// Adds the prepared clusters the window kept, under the names it gave (spec §7.3), and
    /// allows their exec commands (spec §7.4). The batch is gone afterwards either way.
    pub async fn cloud_import_add(
        &self,
        owner: String,
        items: Vec<ImportItem>,
    ) -> CoreResult<Vec<ImportOutcome>> {
        let batch = self
            .cloud()
            .staging
            .take(&owner)
            .ok_or_else(import::not_prepared)?;
        let mut taken: HashSet<String> = self
            .catalog_list()
            .into_iter()
            .map(|entry| entry.context_name)
            .collect();
        let mut used = HashSet::new();
        let mut outcomes = Vec::new();
        for item in items {
            let Some(staged) = batch.items.get(&item.prepare_id) else {
                outcomes.push(refused(&item, "This cluster was not prepared.".to_owned()));
                continue;
            };
            if !used.insert(item.prepare_id.clone()) {
                outcomes.push(refused(&item, "This cluster is listed twice.".to_owned()));
                continue;
            }
            if let Some(failure) = &staged.failure {
                outcomes.push(refused(&item, failure.clone()));
                continue;
            }
            if let Err(error) = validate::context_name(&item.context_name) {
                outcomes.push(refused(&item, error.message));
                continue;
            }
            if taken.contains(&item.context_name) {
                outcomes.push(refused(
                    &item,
                    format!(
                        "The catalog already has a context named {}. Pick another name.",
                        item.context_name
                    ),
                ));
                continue;
            }
            match self
                .add_staged(staged, &item.context_name, batch.dir.path())
                .await
            {
                Ok(cluster_id) => {
                    taken.insert(item.context_name.clone());
                    outcomes.push(ImportOutcome {
                        prepare_id: item.prepare_id.clone(),
                        cluster_id: Some(cluster_id),
                        context_name: item.context_name.clone(),
                        message: None,
                    });
                }
                Err(error) => outcomes.push(refused(&item, error.message)),
            }
        }
        crate::blocking::blocking(move || {
            drop(batch);
            Ok(())
        })
        .await?;
        // Entries say whether their exec command is allowed.
        self.emit(CoreEvent::CatalogChanged);
        Ok(outcomes)
    }

    async fn add_staged(
        &self,
        staged: &Staged,
        context_name: &str,
        batch_dir: &Path,
    ) -> CoreResult<String> {
        let core = self.clone();
        let file = staged.file.clone();
        let name = context_name.to_owned();
        let staged_name = staged.context_name.clone();
        let check: PathBuf = batch_dir.join(format!(
            "check-{}.yaml",
            crate::kubeconfig::cluster_id(&file, &name)
        ));
        let (cluster_id, fingerprint) = crate::blocking::blocking(move || {
            let text = std::fs::read_to_string(&file)?;
            let text = if name == staged_name {
                text
            } else {
                import::rename_context(&text, &name)
                    .map_err(|message| IpcError::new(ErrorCode::Internal, message))?
            };
            let entries = core.pasted().add_with_entries(&text)?;
            let entry = entries.into_iter().next().ok_or_else(|| {
                IpcError::new(ErrorCode::Internal, "the stored kubeconfig has no context")
            })?;
            // The same derivation a connect makes, so the consent passes its gate.
            let prepared = prepare_kubeconfig(&entry, &check, None);
            let _ = std::fs::remove_file(&check);
            let prepared =
                prepared.map_err(|failure| IpcError::new(ErrorCode::Internal, failure.message))?;
            let fingerprint = exec_command(&prepared.source).map(|command| command.fingerprint);
            Ok((entry.id, fingerprint))
        })
        .await?;
        if let Some(fingerprint) = fingerprint {
            let id = cluster_id.clone();
            self.exec_consents().update(move |all| {
                all.insert(id, ExecConsent { fingerprint });
            })?;
        }
        let record = CloudImport {
            provider: staged.cluster.provider,
            identity: staged.cluster.identity.clone(),
            profile: staged.cluster.profile.clone(),
            cluster_id: cluster_id.clone(),
            imported_at: Timestamp::now().to_string(),
        };
        if let Err(error) = self.cloud().imports.record(record) {
            tracing::warn!("cannot record a cloud import: {}", error.message);
        }
        Ok(cluster_id)
    }

    /// Drops window `owner`'s prepared clusters (spec §7.1).
    pub fn cloud_import_discard(&self, owner: &str) {
        self.cloud().staging.discard(owner);
    }
}

fn refused(item: &ImportItem, message: String) -> ImportOutcome {
    ImportOutcome {
        prepare_id: item.prepare_id.clone(),
        cluster_id: None,
        context_name: item.context_name.clone(),
        message: Some(message),
    }
}

/// What a sign-in that ended well but left no sign-in says, per target (phase 2 ledger T3).
fn still_signed_out(cli: &Cli, target: &SignInTarget) -> String {
    match target {
        SignInTarget::AwsSession { .. } | SignInTarget::AwsProfile { .. } => format!(
            "aws sso login finished, but no sign-in was found in {}.",
            cli.aws_cache_dir().display()
        ),
        SignInTarget::Azure {} => {
            "az login finished, but az account show still finds no sign-in.".to_owned()
        }
        SignInTarget::Gcp { configuration } => format!(
            "gcloud auth login finished, but gcloud auth list shows no active account for the \
             configuration {configuration}."
        ),
    }
}

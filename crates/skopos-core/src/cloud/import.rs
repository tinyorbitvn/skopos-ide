//! Adding cloud clusters in two calls (spec §7, D16). `prepare` runs the CLI's own
//! kubeconfig writer into a private staging folder, one cluster at a time, renames the one
//! context it wrote, and checks the credential command, so Review shows exactly what will run.
//! `add` stores each file as a pasted kubeconfig and allows its exact exec command. Prepared
//! files belong to their window and go when it adds, cancels, reloads or closes, and at
//! startup.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use kube::config::Kubeconfig;
use serde_yaml_ng::Value;
use tempfile::TempDir;

use super::cli::program_stem;
use super::gcp::CONFIG_VAR;
use super::recognize::{is_azurecli_token, uses_adc};
use super::{validate, CloudCluster, CloudEnvVar, CloudProvider, PreparedCredential};
use crate::cluster::{exec_command, ExecCommandKind};
use crate::error::{CoreResult, ErrorCode, IpcError};

pub(crate) const STAGING_DIR: &str = "cloud-staging";
pub(crate) const UNEXPECTED: &str = "The CLI wrote an unexpected credential command.";
const UNREADABLE: &str = "The CLI wrote a kubeconfig that could not be read.";
/// The longest context name `validate::context_name` accepts.
const CONTEXT_LIMIT: usize = 253;
/// The plugin GKE entries run.
pub(crate) const GKE_PLUGIN: &str = "gke-gcloud-auth-plugin";
/// With `true`, a plugin built after 2026-07-25 also keys its token cache on the gcloud
/// configuration (plan deviation 35).
const STRICT_CACHE_VAR: &str = "GKE_AUTH_PLUGIN_STRICT_CACHE_INVALIDATION";
const ADC_REFUSED: &str = "gcloud wrote a credential that uses application default credentials \
    (container/use_application_default_credentials), which the wizard cannot pin to an account.";

/// One prepared cluster.
pub(crate) struct Staged {
    pub(crate) cluster: CloudCluster,
    pub(crate) file: PathBuf,
    pub(crate) context_name: String,
    pub(crate) failure: Option<String>,
}

/// A window's prepared clusters. Dropping it removes its folder.
pub(crate) struct Batch {
    pub(crate) dir: TempDir,
    pub(crate) items: HashMap<String, Staged>,
}

pub(crate) struct Staging {
    root: PathBuf,
    batches: Mutex<HashMap<String, Batch>>,
}

impl Staging {
    /// Removes what an earlier run of the app left behind.
    pub(crate) fn open(data_dir: &Path) -> Staging {
        let root = data_dir.join(STAGING_DIR);
        if let Err(e) = std::fs::remove_dir_all(&root) {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("cannot remove old cloud staging: {e}");
            }
        }
        Staging {
            root,
            batches: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Batch>> {
        self.batches.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new, empty batch for `owner`, replacing its old one. Returns the batch's folder.
    pub(crate) fn begin(&self, owner: &str) -> CoreResult<PathBuf> {
        std::fs::create_dir_all(&self.root)?;
        let dir = tempfile::Builder::new()
            .prefix("batch-")
            .tempdir_in(&self.root)?;
        let path = dir.path().to_path_buf();
        // The old batch's folder goes when it drops, after the lock is released.
        let old = self.lock().insert(
            owner.to_owned(),
            Batch {
                dir,
                items: HashMap::new(),
            },
        );
        drop(old);
        Ok(path)
    }

    /// Stores the prepared items, unless the window let go of the batch meanwhile.
    pub(crate) fn finish(&self, owner: &str, dir: &Path, items: HashMap<String, Staged>) {
        let mut batches = self.lock();
        if let Some(batch) = batches
            .get_mut(owner)
            .filter(|batch| batch.dir.path() == dir)
        {
            batch.items = items;
        }
    }

    pub(crate) fn take(&self, owner: &str) -> Option<Batch> {
        self.lock().remove(owner)
    }

    pub(crate) fn discard(&self, owner: &str) {
        let old = self.lock().remove(owner);
        drop(old);
    }
}

/// `base` when free, else with `/<suffix>` added, else with `-2`, `-3` … (spec §7.5). An empty
/// suffix goes straight to the counter. `base` is cut so the result stays a valid context name
/// (plan deviation 23).
pub(crate) fn unique_name(base: &str, suffix: &str, taken: &HashSet<String>) -> String {
    if !taken.contains(base) {
        return base.to_owned();
    }
    let located = if suffix.is_empty() {
        String::new()
    } else {
        format!("/{suffix}")
    };
    let with = |tail: &str| format!("{}{tail}", fit(base, tail.len()));
    if !located.is_empty() {
        let candidate = with(&located);
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    let mut n = 2;
    loop {
        let candidate = with(&format!("{located}-{n}"));
        if !taken.contains(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// The start of `base` that leaves `room` bytes within a context name. Context names are ASCII,
/// so the boundary loop only guards a caller that skipped the check.
fn fit(base: &str, room: usize) -> &str {
    let mut end = base.len().min(CONTEXT_LIMIT.saturating_sub(room));
    while !base.is_char_boundary(end) {
        end -= 1;
    }
    &base[..end]
}

/// What tells two clusters with the same default name apart: the region (EKS), the resource
/// group's segment (AKS, plan deviation 23), or the project and location (GKE, plan deviation
/// 47).
pub(crate) fn clash_suffix(cluster: &CloudCluster) -> String {
    match cluster.provider {
        CloudProvider::Azure => cluster
            .resource_group
            .as_deref()
            .map(validate::context_segment)
            .unwrap_or_else(|| cluster.location.clone()),
        CloudProvider::Gcp => match &cluster.project {
            Some(project) => format!("{project}/{}", cluster.location),
            None => cluster.location.clone(),
        },
        CloudProvider::Aws => cluster.location.clone(),
    }
}

/// The kubeconfig with its only context named `name` and made current.
pub(crate) fn rename_context(text: &str, name: &str) -> Result<String, String> {
    let unreadable = || UNREADABLE.to_owned();
    let mut doc: Value = serde_yaml_ng::from_str(text).map_err(|_| unreadable())?;
    let root = doc.as_mapping_mut().ok_or_else(unreadable)?;
    let contexts = root
        .get_mut("contexts")
        .and_then(Value::as_sequence_mut)
        .ok_or_else(|| "The CLI wrote a kubeconfig with no contexts.".to_owned())?;
    if contexts.len() != 1 {
        return Err(format!(
            "The CLI wrote {} contexts; one was expected.",
            contexts.len()
        ));
    }
    let context = contexts[0].as_mapping_mut().ok_or_else(unreadable)?;
    context.insert(Value::from("name"), Value::from(name));
    root.insert(Value::from("current-context"), Value::from(name));
    serde_yaml_ng::to_string(&doc).map_err(|_| unreadable())
}

/// The exec command an EKS kubeconfig must run: `aws … eks get-token …` (spec §7.2).
pub(crate) fn aws_credential(kubeconfig: &Kubeconfig) -> Result<PreparedCredential, String> {
    exec_credential(kubeconfig, |program, args| {
        program_stem(program) == "aws"
            && args.iter().any(|arg| arg == "eks")
            && args.iter().any(|arg| arg == "get-token")
    })
}

/// The first user's exec command, if `accept` takes it.
fn exec_credential(
    kubeconfig: &Kubeconfig,
    accept: impl Fn(&str, &[String]) -> bool,
) -> Result<PreparedCredential, String> {
    let command = exec_command(kubeconfig).ok_or_else(|| UNEXPECTED.to_owned())?;
    if command.kind != ExecCommandKind::Exec || !accept(&command.command, &command.args) {
        return Err(UNEXPECTED.to_owned());
    }
    Ok(PreparedCredential::Exec {
        program: command.command,
        args: command.args,
        env: command
            .env
            .into_iter()
            .map(|(name, value)| CloudEnvVar { name, value })
            .collect(),
    })
}

/// The user `az aks get-credentials` wrote (plan deviation 27).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AksUser {
    /// `kubelogin get-token` in `azurecli` mode: ready.
    Azurecli,
    /// A client certificate and key (a local account): ready, and nothing runs.
    Certificate,
    /// Another kubelogin mode, or the legacy `azure` auth provider:
    /// `kubelogin convert-kubeconfig -l azurecli` rewrites it.
    Convert,
}

/// What the first user is, or why the wizard cannot add it.
pub(crate) fn aks_user(kubeconfig: &Kubeconfig) -> Result<AksUser, String> {
    let user = kubeconfig
        .auth_infos
        .iter()
        .find_map(|named| named.auth_info.as_ref())
        .ok_or_else(|| UNEXPECTED.to_owned())?;
    if let Some(provider) = &user.auth_provider {
        if provider.name == "azure" && user.exec.is_none() {
            return Ok(AksUser::Convert);
        }
        return Err(UNEXPECTED.to_owned());
    }
    if let Some(exec) = &user.exec {
        let command = exec.command.as_deref().unwrap_or_default();
        if program_stem(command) != "kubelogin" {
            return Err(UNEXPECTED.to_owned());
        }
        let args = exec.args.as_deref().unwrap_or_default();
        return Ok(if is_azurecli_token(command, args) {
            AksUser::Azurecli
        } else {
            AksUser::Convert
        });
    }
    if user.client_certificate_data.is_some() && user.client_key_data.is_some() {
        return Ok(AksUser::Certificate);
    }
    Err(UNEXPECTED.to_owned())
}

/// The credential an AKS kubeconfig may carry once converted (spec §7.2).
pub(crate) fn azure_credential(kubeconfig: &Kubeconfig) -> Result<PreparedCredential, String> {
    match aks_user(kubeconfig)? {
        AksUser::Certificate => Ok(PreparedCredential::Certificate),
        AksUser::Azurecli => exec_credential(kubeconfig, is_azurecli_token),
        AksUser::Convert => Err(UNEXPECTED.to_owned()),
    }
}

/// The staged GKE kubeconfig with its one user pinned to `account` in `configuration` (plan
/// deviations 35 and 37): `--account=<account>` appended to the exec args, and
/// `CLOUDSDK_ACTIVE_CONFIG_NAME` and the strict cache variable appended to its env. Everything
/// gcloud wrote stays. A user that is not the plugin's exec, that already has an `--account`
/// arg or either variable, or that uses application default credentials, is refused.
pub(crate) fn pin_gke_user(
    text: &str,
    account: &str,
    configuration: &str,
) -> Result<String, String> {
    let unexpected = || UNEXPECTED.to_owned();
    let mut doc: Value = serde_yaml_ng::from_str(text).map_err(|_| UNREADABLE.to_owned())?;
    let users = doc
        .get_mut("users")
        .and_then(Value::as_sequence_mut)
        .ok_or_else(unexpected)?;
    if users.len() != 1 {
        return Err(unexpected());
    }
    let exec = users[0]
        .get_mut("user")
        .and_then(|user| user.get_mut("exec"))
        .and_then(Value::as_mapping_mut)
        .ok_or_else(unexpected)?;
    let stem = program_stem(
        exec.get("command")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    if stem != GKE_PLUGIN {
        return Err(unexpected());
    }
    let mut args: Vec<String> = match exec.get("args") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Sequence(items)) => items
            .iter()
            .map(|item| item.as_str().map(str::to_owned).ok_or_else(unexpected))
            .collect::<Result<_, _>>()?,
        Some(_) => return Err(unexpected()),
    };
    if uses_adc(&args) {
        return Err(ADC_REFUSED.to_owned());
    }
    if args
        .iter()
        .any(|arg| arg == "--account" || arg.starts_with("--account="))
    {
        return Err(unexpected());
    }
    let mut env: Vec<Value> = match exec.get("env") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Sequence(items)) => items.clone(),
        Some(_) => return Err(unexpected()),
    };
    let named = |item: &Value, name: &str| item.get("name").and_then(Value::as_str) == Some(name);
    if env
        .iter()
        .any(|item| named(item, CONFIG_VAR) || named(item, STRICT_CACHE_VAR))
    {
        return Err(unexpected());
    }
    args.push(format!("--account={account}"));
    env.push(env_entry(CONFIG_VAR, configuration));
    env.push(env_entry(STRICT_CACHE_VAR, "true"));
    exec.insert(
        Value::from("args"),
        Value::Sequence(args.into_iter().map(Value::from).collect()),
    );
    exec.insert(Value::from("env"), Value::Sequence(env));
    serde_yaml_ng::to_string(&doc).map_err(|_| UNREADABLE.to_owned())
}

fn env_entry(name: &str, value: &str) -> Value {
    let mut entry = serde_yaml_ng::Mapping::new();
    entry.insert(Value::from("name"), Value::from(name));
    entry.insert(Value::from("value"), Value::from(value));
    Value::Mapping(entry)
}

/// The credential a pinned GKE kubeconfig carries (spec §7.2, plan deviation 35): the plugin
/// with exactly one `--account=` arg, no application default credentials, and the
/// configuration in its env.
pub(crate) fn gcp_credential(kubeconfig: &Kubeconfig) -> Result<PreparedCredential, String> {
    let credential = exec_credential(kubeconfig, |program, args| {
        program_stem(program) == GKE_PLUGIN
            && args
                .iter()
                .filter(|arg| arg.starts_with("--account="))
                .count()
                == 1
            && !args.iter().any(|arg| arg == "--account")
            && !uses_adc(args)
    })?;
    let pinned = matches!(
        &credential,
        PreparedCredential::Exec { env, .. } if env.iter().any(|var| var.name == CONFIG_VAR)
    );
    if pinned {
        Ok(credential)
    } else {
        Err(UNEXPECTED.to_owned())
    }
}

/// A kubeconfig the CLI wrote into staging, as text.
fn read_staged(file: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(file).map_err(|_| "The CLI wrote no kubeconfig.".to_owned())?;
    if meta.len() > crate::kubeconfig::MAX_FILE_BYTES {
        return Err("The CLI wrote a kubeconfig over 10 MiB.".to_owned());
    }
    std::fs::read_to_string(file).map_err(|_| UNREADABLE.to_owned())
}

/// The user in a staged AKS kubeconfig.
pub(crate) fn aks_user_in(file: &Path) -> Result<AksUser, String> {
    let text = read_staged(file)?;
    let kubeconfig = Kubeconfig::from_yaml(&text).map_err(|_| UNREADABLE.to_owned())?;
    aks_user(&kubeconfig)
}

/// Pins the user of a staged GKE kubeconfig in place (plan deviation 35).
pub(crate) fn pin_gke_user_in(
    file: &Path,
    account: &str,
    configuration: &str,
) -> Result<(), String> {
    let text = read_staged(file)?;
    let pinned = pin_gke_user(&text, account, configuration)?;
    crate::kubeconfig::write_private(file, pinned.as_bytes()).map_err(|e| e.message)
}

/// Renames and checks a file the CLI wrote.
pub(crate) fn post_process(
    file: &Path,
    context_name: &str,
    provider: CloudProvider,
) -> Result<PreparedCredential, String> {
    let text = read_staged(file)?;
    let renamed = rename_context(&text, context_name)?;
    crate::kubeconfig::write_private(file, renamed.as_bytes()).map_err(|e| e.message)?;
    let kubeconfig = Kubeconfig::from_yaml(&renamed).map_err(|_| UNREADABLE.to_owned())?;
    match provider {
        CloudProvider::Aws => aws_credential(&kubeconfig),
        CloudProvider::Azure => azure_credential(&kubeconfig),
        CloudProvider::Gcp => gcp_credential(&kubeconfig),
    }
}

pub(crate) fn not_prepared() -> IpcError {
    IpcError::new(
        ErrorCode::NotFound,
        "Nothing is ready to add. List the clusters again.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_names() {
        let taken: HashSet<String> = [
            "p/web".into(),
            "p/web/us-east-1".into(),
            "p/web/us-east-1-2".into(),
        ]
        .into();
        assert_eq!(unique_name("p/api", "us-east-1", &taken), "p/api");
        assert_eq!(unique_name("p/web", "eu-west-1", &taken), "p/web/eu-west-1");
        assert_eq!(
            unique_name("p/web", "us-east-1", &taken),
            "p/web/us-east-1-3"
        );
        // A resource group in another script leaves no suffix: straight to the counter.
        assert_eq!(unique_name("p/web", "", &taken), "p/web-2");
    }

    const STAGED: &str = "apiVersion: v1\nkind: Config\nclusters:\n- name: c\n  cluster:\n    server: https://x.example\n\
        contexts:\n- name: old\n  context:\n    cluster: c\n    user: u\ncurrent-context: old\nusers:\n- name: u\n  user:\n    exec:\n\
        \x20     apiVersion: client.authentication.k8s.io/v1beta1\n      command: COMMAND\n\
        \x20     args: [--region, us-east-1, eks, get-token, --cluster-name, web, --output, json]\n\
        \x20     env:\n      - name: AWS_PROFILE\n        value: prod-admin\n";

    #[test]
    fn renames_the_one_context() {
        let renamed = rename_context(STAGED, "prod-admin/web").unwrap();
        let doc: serde_yaml_ng::Value = serde_yaml_ng::from_str(&renamed).unwrap();
        assert_eq!(doc["contexts"][0]["name"].as_str(), Some("prod-admin/web"));
        assert_eq!(doc["current-context"].as_str(), Some("prod-admin/web"));
        assert_eq!(doc["contexts"][0]["context"]["cluster"].as_str(), Some("c"));
        let two = STAGED.replace(
            "contexts:\n",
            "contexts:\n- name: extra\n  context: {cluster: c, user: u}\n",
        );
        assert_eq!(
            rename_context(&two, "x").unwrap_err(),
            "The CLI wrote 2 contexts; one was expected."
        );
        assert!(rename_context("not: [yaml", "x").is_err());
    }

    #[test]
    fn only_an_aws_token_command_passes() {
        let good = Kubeconfig::from_yaml(&STAGED.replace("COMMAND", "/usr/local/bin/aws")).unwrap();
        let Ok(PreparedCredential::Exec { program, args, env }) = aws_credential(&good) else {
            panic!("an exec credential");
        };
        assert_eq!(program, "/usr/local/bin/aws");
        assert!(args.contains(&"get-token".to_owned()));
        assert_eq!(
            env,
            vec![CloudEnvVar {
                name: "AWS_PROFILE".into(),
                value: "prod-admin".into()
            }]
        );
        for bad in ["/bin/sh", "aws-iam-authenticator"] {
            let config = Kubeconfig::from_yaml(&STAGED.replace("COMMAND", bad)).unwrap();
            assert_eq!(aws_credential(&config).unwrap_err(), UNEXPECTED, "{bad}");
        }
        let no_get_token = STAGED
            .replace("COMMAND", "aws")
            .replace("get-token", "describe-cluster");
        assert_eq!(
            aws_credential(&Kubeconfig::from_yaml(&no_get_token).unwrap()).unwrap_err(),
            UNEXPECTED
        );
    }

    #[test]
    fn unique_names_stay_within_the_limit() {
        let base = format!("p/{}", "a".repeat(251));
        assert_eq!(base.len(), 253);
        let taken: HashSet<String> = [base.clone()].into();
        let located = unique_name(&base, "rg-web", &taken);
        assert_eq!(located.len(), 253);
        assert!(located.ends_with("/rg-web"), "{located}");
        assert!(crate::cloud::validate::context_name(&located).is_ok());
        let taken: HashSet<String> = [base.clone(), located].into();
        let counted = unique_name(&base, "rg-web", &taken);
        assert_eq!(counted.len(), 253);
        assert!(counted.ends_with("/rg-web-2"), "{counted}");
        assert!(crate::cloud::validate::context_name(&counted).is_ok());
    }

    const AKS: &str = "apiVersion: v1\nkind: Config\nclusters:\n- name: aks\n  cluster:\n    server: https://aks.example\n\
        contexts:\n- name: aks\n  context:\n    cluster: aks\n    user: u\ncurrent-context: aks\nusers:\n- name: u\n  user:\n";

    fn with_user(user: &str) -> Kubeconfig {
        Kubeconfig::from_yaml(&format!("{AKS}{user}")).unwrap()
    }

    fn kubelogin(command: &str, args: &str) -> String {
        format!(
            "    exec:\n      apiVersion: client.authentication.k8s.io/v1beta1\n      command: {command}\n      args: [{args}]\n"
        )
    }

    const CERTIFICATE: &str = "    client-certificate-data: Y2VydA==\n    client-key-data: a2V5\n";

    #[test]
    fn aks_users_are_told_apart() {
        for args in [
            "get-token, --login, azurecli, --server-id, s",
            "get-token, -l, azurecli, --server-id, s",
            "get-token, --login=azurecli, --server-id, s",
        ] {
            let config = with_user(&kubelogin("/usr/local/bin/kubelogin", args));
            assert_eq!(aks_user(&config), Ok(AksUser::Azurecli), "{args}");
        }
        let device = kubelogin(
            "kubelogin",
            "get-token, --login, devicecode, --server-id, s, --client-id, c, --tenant-id, t",
        );
        assert_eq!(aks_user(&with_user(&device)), Ok(AksUser::Convert));
        let legacy = "    auth-provider:\n      name: azure\n      config:\n        apiserver-id: s\n        config-mode: '1'\n";
        assert_eq!(aks_user(&with_user(legacy)), Ok(AksUser::Convert));
        assert_eq!(aks_user(&with_user(CERTIFICATE)), Ok(AksUser::Certificate));
        let with_token = format!("{CERTIFICATE}    token: t\n");
        assert_eq!(aks_user(&with_user(&with_token)), Ok(AksUser::Certificate));
        for bad in [
            kubelogin("/bin/sh", "get-token, --login, azurecli"),
            kubelogin("kubectl", "get-token"),
            "    token: t\n".to_owned(),
            "    client-certificate-data: Y2VydA==\n".to_owned(),
            "    auth-provider:\n      name: gcp\n".to_owned(),
        ] {
            assert_eq!(aks_user(&with_user(&bad)).unwrap_err(), UNEXPECTED, "{bad}");
        }
    }

    #[test]
    fn only_an_azurecli_command_or_a_certificate_passes() {
        let ready = with_user(&format!(
            "{}      env:\n      - name: AZURE_CONFIG_DIR\n        value: /az\n",
            kubelogin("kubelogin", "get-token, --login, azurecli, --server-id, s")
        ));
        let Ok(PreparedCredential::Exec { program, args, env }) = azure_credential(&ready) else {
            panic!("an exec credential");
        };
        assert_eq!(program, "kubelogin");
        assert_eq!(args[..3], ["get-token", "--login", "azurecli"]);
        assert_eq!(
            env,
            vec![CloudEnvVar {
                name: "AZURE_CONFIG_DIR".into(),
                value: "/az".into()
            }]
        );
        assert_eq!(
            azure_credential(&with_user(CERTIFICATE)),
            Ok(PreparedCredential::Certificate)
        );
        // A user the converter should have rewritten is not accepted as it is.
        let device = with_user(&kubelogin("kubelogin", "get-token, --login, devicecode"));
        assert_eq!(azure_credential(&device).unwrap_err(), UNEXPECTED);
        // An AWS command is not an Azure credential, nor the other way round.
        let aws = Kubeconfig::from_yaml(&STAGED.replace("COMMAND", "aws")).unwrap();
        assert_eq!(azure_credential(&aws).unwrap_err(), UNEXPECTED);
        let ready_azure = with_user(&kubelogin("kubelogin", "get-token, -l, azurecli"));
        assert_eq!(aws_credential(&ready_azure).unwrap_err(), UNEXPECTED);
    }

    /// What `gcloud container clusters get-credentials` writes (facts §8), with the SDK path as
    /// the command.
    const GKE_STAGED: &str = "apiVersion: v1\nkind: Config\nclusters:\n- name: gke_p_l_c\n  cluster:\n    server: https://x.example\n\
        contexts:\n- name: gke_p_l_c\n  context:\n    cluster: gke_p_l_c\n    user: gke_p_l_c\ncurrent-context: gke_p_l_c\n\
        users:\n- name: gke_p_l_c\n  user:\n    exec:\n      apiVersion: client.authentication.k8s.io/v1beta1\n\
        \x20     command: /opt/google-cloud-sdk/bin/gke-gcloud-auth-plugin\n      installHint: Install it\n      provideClusterInfo: true\n";

    fn exec_parts(text: &str) -> (String, Vec<String>, Vec<(String, String)>) {
        let kubeconfig = Kubeconfig::from_yaml(text).unwrap();
        match gcp_credential(&kubeconfig) {
            Ok(PreparedCredential::Exec { program, args, env }) => (
                program,
                args,
                env.into_iter().map(|var| (var.name, var.value)).collect(),
            ),
            other => panic!("{other:?}\n{text}"),
        }
    }

    fn named(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn gke_users_are_pinned_by_appending() {
        let pinned = pin_gke_user(GKE_STAGED, "dev@example.com", "work").unwrap();
        let (program, args, env) = exec_parts(&pinned);
        assert_eq!(program, "/opt/google-cloud-sdk/bin/gke-gcloud-auth-plugin");
        assert_eq!(args, ["--account=dev@example.com"]);
        assert_eq!(
            env,
            named(&[
                ("CLOUDSDK_ACTIVE_CONFIG_NAME", "work"),
                ("GKE_AUTH_PLUGIN_STRICT_CACHE_INVALIDATION", "true")
            ])
        );
        // What gcloud wrote stays.
        let doc: Value = serde_yaml_ng::from_str(&pinned).unwrap();
        let exec = &doc["users"][0]["user"]["exec"];
        assert_eq!(exec["provideClusterInfo"].as_bool(), Some(true));
        assert_eq!(exec["installHint"].as_str(), Some("Install it"));
        assert!(rename_context(&pinned, "work/gke-web").is_ok());

        // Impersonation and env gcloud wrote stay, before the pin (plan deviation 37).
        let impersonating = format!(
            "{GKE_STAGED}      args: ['--impersonate_service_account=sa@p.iam.gserviceaccount.com']\n\
             \x20     env:\n      - name: OTHER\n        value: x\n"
        );
        let pinned = pin_gke_user(&impersonating, "dev@example.com", "work").unwrap();
        let (_, args, env) = exec_parts(&pinned);
        assert_eq!(
            args,
            [
                "--impersonate_service_account=sa@p.iam.gserviceaccount.com",
                "--account=dev@example.com"
            ]
        );
        assert_eq!(
            env,
            named(&[
                ("OTHER", "x"),
                ("CLOUDSDK_ACTIVE_CONFIG_NAME", "work"),
                ("GKE_AUTH_PLUGIN_STRICT_CACHE_INVALIDATION", "true")
            ])
        );
        // An ADC flag Go reads as false is not ADC.
        let off =
            format!("{GKE_STAGED}      args: ['--use_application_default_credentials=false']\n");
        assert!(pin_gke_user(&off, "dev@example.com", "work").is_ok());
    }

    #[test]
    fn pins_refuse_what_they_cannot_pin() {
        let with = |extra: &str| format!("{GKE_STAGED}{extra}");
        for refused in [
            with("      args: ['--account=other@example.com']\n"),
            with("      args: ['--account', 'other@example.com']\n"),
            with("      env:\n      - name: CLOUDSDK_ACTIVE_CONFIG_NAME\n        value: other\n"),
            with("      env:\n      - name: GKE_AUTH_PLUGIN_STRICT_CACHE_INVALIDATION\n        value: 'false'\n"),
            with("- name: second\n  user:\n    token: x\n"),
            GKE_STAGED.replace("/opt/google-cloud-sdk/bin/gke-gcloud-auth-plugin", "/bin/sh"),
        ] {
            assert_eq!(
                pin_gke_user(&refused, "dev@example.com", "work").unwrap_err(),
                UNEXPECTED,
                "{refused}"
            );
        }
        for adc in [
            "--use_application_default_credentials",
            "--use_application_default_credentials=true",
            "--use_application_default_credentials=1",
        ] {
            let text = with(&format!("      args: ['{adc}']\n"));
            assert_eq!(
                pin_gke_user(&text, "dev@example.com", "work").unwrap_err(),
                ADC_REFUSED
            );
        }
        assert_eq!(
            pin_gke_user("not: [yaml", "dev@example.com", "work").unwrap_err(),
            UNREADABLE
        );
        // An entry the wizard did not pin never passes the credential check.
        let kubeconfig = Kubeconfig::from_yaml(GKE_STAGED).unwrap();
        assert_eq!(gcp_credential(&kubeconfig).unwrap_err(), UNEXPECTED);
    }

    #[test]
    fn gke_clashes_name_the_project_and_location() {
        let cluster = CloudCluster {
            provider: CloudProvider::Gcp,
            identity: "projects/my-proj/locations/us-central1/clusters/web".into(),
            name: "web".into(),
            location: "us-central1".into(),
            profile: "work".into(),
            resource_group: None,
            project: Some("example.com:my-proj".into()),
            context_name: "work/web".into(),
            already_added: false,
        };
        assert_eq!(clash_suffix(&cluster), "example.com:my-proj/us-central1");
        let taken: HashSet<String> = ["work/web".to_owned()].into();
        let name = unique_name("work/web", &clash_suffix(&cluster), &taken);
        assert_eq!(name, "work/web/example.com:my-proj/us-central1");
        assert!(validate::context_name(&name).is_ok());
    }
}

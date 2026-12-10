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
use super::recognize::is_azurecli_token;
use super::{validate, CloudCluster, CloudEnvVar, CloudProvider, PreparedCredential};
use crate::cluster::{exec_command, ExecCommandKind};
use crate::error::{CoreResult, ErrorCode, IpcError};

pub(crate) const STAGING_DIR: &str = "cloud-staging";
pub(crate) const UNEXPECTED: &str = "The CLI wrote an unexpected credential command.";
const UNREADABLE: &str = "The CLI wrote a kubeconfig that could not be read.";
/// The longest context name `validate::context_name` accepts.
const CONTEXT_LIMIT: usize = 253;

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

/// What tells two clusters with the same default name apart: the region (EKS), or the resource
/// group's segment (AKS, plan deviation 23).
pub(crate) fn clash_suffix(cluster: &CloudCluster) -> String {
    match (cluster.provider, &cluster.resource_group) {
        (CloudProvider::Azure, Some(group)) => validate::context_segment(group),
        _ => cluster.location.clone(),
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
        CloudProvider::Gcp => Err(UNEXPECTED.to_owned()),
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
}

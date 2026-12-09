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
use super::{CloudCluster, CloudEnvVar, PreparedCredential};
use crate::cluster::{exec_command, ExecCommandKind};
use crate::error::{CoreResult, ErrorCode, IpcError};

pub(crate) const STAGING_DIR: &str = "cloud-staging";
pub(crate) const UNEXPECTED: &str = "The CLI wrote an unexpected credential command.";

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

/// `base` when free, else with the location added, else with `-2`, `-3` … (spec §7.5).
pub(crate) fn unique_name(base: &str, location: &str, taken: &HashSet<String>) -> String {
    if !taken.contains(base) {
        return base.to_owned();
    }
    let located = format!("{base}/{location}");
    if !taken.contains(&located) {
        return located;
    }
    let mut n = 2;
    loop {
        let candidate = format!("{located}-{n}");
        if !taken.contains(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// The kubeconfig with its only context named `name` and made current.
pub(crate) fn rename_context(text: &str, name: &str) -> Result<String, String> {
    let unreadable = || "The CLI wrote a kubeconfig that could not be read.".to_owned();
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
    let command = exec_command(kubeconfig).ok_or_else(|| UNEXPECTED.to_owned())?;
    let is_token = command.kind == ExecCommandKind::Exec
        && program_stem(&command.command) == "aws"
        && command.args.iter().any(|arg| arg == "eks")
        && command.args.iter().any(|arg| arg == "get-token");
    if !is_token {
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

/// Renames and checks a file the CLI wrote.
pub(crate) fn post_process(file: &Path, context_name: &str) -> Result<PreparedCredential, String> {
    let meta = std::fs::metadata(file).map_err(|_| "The CLI wrote no kubeconfig.".to_owned())?;
    if meta.len() > crate::kubeconfig::MAX_FILE_BYTES {
        return Err("The CLI wrote a kubeconfig over 10 MiB.".to_owned());
    }
    let text = std::fs::read_to_string(file)
        .map_err(|_| "The CLI wrote a kubeconfig that could not be read.".to_owned())?;
    let renamed = rename_context(&text, context_name)?;
    crate::kubeconfig::write_private(file, renamed.as_bytes()).map_err(|e| e.message)?;
    let kubeconfig = Kubeconfig::from_yaml(&renamed)
        .map_err(|_| "The CLI wrote a kubeconfig that could not be read.".to_owned())?;
    aws_credential(&kubeconfig)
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
}

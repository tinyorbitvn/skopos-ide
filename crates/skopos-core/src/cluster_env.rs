//! What each process the app starts for a cluster gets (cluster tools spec §7): the cluster's
//! chosen tools first on `PATH`, the app's managed tools last, and the cluster's terminal
//! variables (secret ones only for the person's own terminal).

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use crate::app_core::AppCore;
use crate::blocking::blocking;
use crate::kubeconfig::ClusterId;
use crate::prefs::TerminalEnvVar;
use crate::tools::ToolName;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Audience {
    /// The person's local terminal: every variable.
    Person,
    /// An agent terminal or process: never a secret variable.
    #[allow(dead_code)] // Used by the agent terminal in a later task.
    Agent,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct ClusterEnv {
    /// The folders of the cluster's chosen tools, kubectl's first: the front of `PATH`.
    pub(crate) front: Vec<PathBuf>,
    /// The cluster's variables, in their order.
    pub(crate) vars: Vec<(String, String)>,
    /// Sentences for the person or the agent, such as a chosen tool that cannot be used.
    pub(crate) notes: Vec<String>,
}

/// `front`, the folders of `base`, then `tail`: each folder once (the first kept), empty
/// entries dropped. `None` when the result is not a valid `PATH`.
pub(crate) fn compose_path(
    front: &[PathBuf],
    base: Option<&OsStr>,
    tail: &[PathBuf],
) -> Option<OsString> {
    let base: Vec<PathBuf> = base
        .map(|base| std::env::split_paths(base).collect())
        .unwrap_or_default();
    let mut folders: Vec<PathBuf> = Vec::new();
    for folder in front
        .iter()
        .cloned()
        .chain(base)
        .chain(tail.iter().cloned())
    {
        if !folder.as_os_str().is_empty() && !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    std::env::join_paths(folders).ok()
}

impl AppCore {
    pub(crate) async fn cluster_env(&self, id: &ClusterId, audience: Audience) -> ClusterEnv {
        let mut env = ClusterEnv::default();
        // Both at once: a chosen binary that hangs costs one version timeout, not two.
        let (kubectl, helm) = tokio::join!(
            self.cluster_tool_dir(id, ToolName::Kubectl),
            self.cluster_tool_dir(id, ToolName::Helm),
        );
        for dir in [kubectl, helm] {
            match dir {
                Ok(Some(dir)) => env.front.push(dir),
                Ok(None) => {}
                Err(note) => env.notes.push(note),
            }
        }
        let vars = self.cluster_settings_get(id).terminal_env;
        let secrets: Vec<TerminalEnvVar> = match audience {
            Audience::Person => vars.iter().filter(|var| var.secret).cloned().collect(),
            Audience::Agent => Vec::new(),
        };
        let mut secret_values = Vec::new();
        if !secrets.is_empty() {
            let (core, id) = (self.clone(), id.clone());
            match blocking(move || Ok(core.terminal_env_secret_values(&id, &secrets))).await {
                Ok((values, notes)) => {
                    secret_values = values;
                    env.notes.extend(notes);
                }
                Err(error) => env.notes.push(error.message),
            }
        }
        for var in vars {
            if !var.secret {
                env.vars.push((var.name, var.value));
            } else if let Some(at) = secret_values.iter().position(|(name, _)| *name == var.name) {
                env.vars.push(secret_values.swap_remove(at));
            }
        }
        env
    }

    /// A process's `PATH`: `front`, the app's own `PATH`, `tail`, then the managed tools.
    pub(crate) fn process_path(&self, front: &[PathBuf], tail: &[PathBuf]) -> Option<OsString> {
        let mut tail = tail.to_vec();
        tail.extend(self.tools().managed_dirs());
        compose_path(front, std::env::var_os("PATH").as_deref(), &tail)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn folders(path: Option<OsString>) -> Vec<PathBuf> {
        std::env::split_paths(&path.unwrap()).collect()
    }

    #[test]
    fn the_front_comes_first_and_every_folder_once() {
        let root = std::env::temp_dir();
        let (a, b, c, m) = (
            root.join("a"),
            root.join("b"),
            root.join("c"),
            root.join("m"),
        );
        let base = std::env::join_paths([b.clone(), a.clone(), PathBuf::new(), c.clone()]).unwrap();
        let path = compose_path(
            std::slice::from_ref(&a),
            Some(base.as_os_str()),
            &[m.clone(), c.clone()],
        );
        assert_eq!(folders(path), [a, b, c, m]);
    }

    #[test]
    fn no_base_still_gives_the_front_and_the_tail() {
        let root = std::env::temp_dir();
        let path = compose_path(&[root.join("x")], None, &[root.join("y")]);
        assert_eq!(folders(path), [root.join("x"), root.join("y")]);
    }
}

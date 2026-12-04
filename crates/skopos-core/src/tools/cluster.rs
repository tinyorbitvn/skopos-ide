//! The kubectl and helm a cluster runs (cluster tools spec §5.5): the choice in its settings,
//! checked the way Preferences paths are.

use std::path::{Path, PathBuf};

use serde::Serialize;
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

use super::links::{link_folder, link_key, remove_link_folders, LINKS};
use super::{is_executable, locate, ResolvedTool, ToolName, ToolSource};
use crate::app_core::AppCore;
use crate::blocking::blocking;
use crate::error::{CoreResult, ErrorCode, IpcError};
use crate::helm::helm_major;
use crate::kubeconfig::ClusterId;
use crate::prefs::ToolChoice;

/// What a tool choice runs now. `problem` says why it cannot run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ToolCheck {
    pub source: ToolSource,
    pub path: Option<String>,
    pub version: Option<String>,
    pub problem: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Checked {
    pub(crate) source: ToolSource,
    pub(crate) path: Option<PathBuf>,
    pub(crate) version: Option<String>,
    pub(crate) problem: Option<String>,
}

impl Checked {
    fn ready(source: ToolSource, path: PathBuf, version: String) -> Checked {
        Checked {
            source,
            path: Some(path),
            version: Some(version),
            problem: None,
        }
    }

    fn problem(source: ToolSource, path: Option<PathBuf>, problem: String) -> Checked {
        Checked {
            source,
            path,
            version: None,
            problem: Some(problem),
        }
    }

    fn view(self) -> ToolCheck {
        ToolCheck {
            source: self.source,
            path: self.path.map(|path| path.to_string_lossy().into_owned()),
            version: self.version,
            problem: self.problem,
        }
    }
}

/// `text` trimmed and ending in a period.
pub(crate) fn sentence(text: &str) -> String {
    let text = text.trim();
    if text.ends_with('.') {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}

impl AppCore {
    /// The cluster's `tool`: its choice, or the app's lookup for `Default`. `ToolMissing`, whose
    /// `details` names the tool, when the choice cannot be used.
    pub async fn cluster_tool_resolve(
        &self,
        id: &ClusterId,
        tool: ToolName,
    ) -> CoreResult<ResolvedTool> {
        let choice = self.cluster_settings_get(id).tools.choice(tool).clone();
        if choice == ToolChoice::Default {
            return self.tool_resolve(tool).await;
        }
        let name = tool.as_str();
        match self.check_choice(tool, &choice).await {
            Checked {
                source,
                path: Some(path),
                version: Some(version),
                problem: None,
            } => Ok(ResolvedTool {
                path,
                version,
                source,
            }),
            Checked { problem, .. } => Err(IpcError::new(
                ErrorCode::ToolMissing,
                format!(
                    "The {name} chosen for this cluster cannot be used: {}",
                    problem.unwrap_or_else(|| format!("{name} was not found."))
                ),
            )
            .with_details(name)),
        }
    }

    /// What `choice` would run now, for the settings page. Never touches the network.
    pub async fn tools_check_choice(&self, tool: ToolName, choice: &ToolChoice) -> ToolCheck {
        if *choice == ToolChoice::Default {
            let status = self.tool_status(tool).await;
            return ToolCheck {
                source: status.source,
                path: status.path,
                version: status.version,
                problem: status.problem,
            };
        }
        self.check_choice(tool, choice).await.view()
    }

    pub(crate) async fn check_choice(&self, tool: ToolName, choice: &ToolChoice) -> Checked {
        let tools = self.tools();
        let name = tool.as_str();
        let cancel = CancellationToken::new();
        let (source, binary) = match choice {
            ToolChoice::Default => {
                return Checked::problem(
                    ToolSource::Missing,
                    None,
                    format!("No {name} was chosen."),
                )
            }
            ToolChoice::Managed { version } => {
                let Some(entry) = tools.pinned_version(tool, version) else {
                    return Checked::problem(
                        ToolSource::Managed,
                        None,
                        format!("{name} {version} has no download for this OS and architecture."),
                    );
                };
                let path = tools.managed_path(&entry);
                if !is_executable(&path) {
                    return Checked::problem(
                        ToolSource::Managed,
                        Some(path),
                        format!(
                            "{name} {version} is not downloaded. Download it in this cluster's settings."
                        ),
                    );
                }
                (ToolSource::Managed, path)
            }
            ToolChoice::Path { path } => {
                let located = locate(tool, Some(path), None, None);
                let binary = located.path.unwrap_or_else(|| PathBuf::from(path));
                if let Some(problem) = located.problem {
                    return Checked::problem(ToolSource::Cluster, Some(binary), sentence(&problem));
                }
                (ToolSource::Cluster, binary)
            }
        };
        let version = match tools.version(tool, &binary, &cancel).await {
            Ok(version) => version,
            Err(problem) => return Checked::problem(source, Some(binary), sentence(&problem)),
        };
        if let ToolChoice::Managed { version: wanted } = choice {
            if *wanted != version {
                return Checked::problem(
                    source,
                    Some(binary),
                    format!("The managed {name} {wanted} reports {version}. Download it again."),
                );
            }
        }
        if tool == ToolName::Helm {
            if let Err(error) = helm_major(&version) {
                return Checked::problem(source, Some(binary), sentence(&error.message));
            }
        }
        Checked::ready(source, binary, version)
    }
}

impl AppCore {
    /// The folder that puts the cluster's chosen `tool` first on `PATH` (spec §5.6): `Ok(None)`
    /// for `Default`, `Err(note)` when the choice cannot be used.
    pub(crate) async fn cluster_tool_dir(
        &self,
        id: &ClusterId,
        tool: ToolName,
    ) -> Result<Option<PathBuf>, String> {
        let choice = self.cluster_settings_get(id).tools.choice(tool).clone();
        if choice == ToolChoice::Default {
            return Ok(None);
        }
        let name = tool.as_str();
        let unusable =
            |problem: &str| format!("{} The default {name} runs instead.", sentence(problem));
        let checked = self.check_choice(tool, &choice).await;
        let (Some(binary), None) = (checked.path, checked.problem.as_deref()) else {
            return Err(unusable(
                checked.problem.as_deref().unwrap_or("It was not found"),
            ));
        };
        if matches!(choice, ToolChoice::Managed { .. }) {
            return Ok(binary.parent().map(Path::to_path_buf));
        }
        let root = self.tools().root.join(LINKS);
        let linked = blocking(move || Ok(link_folder(&root, tool, &binary)))
            .await
            .map_err(|error| unusable(&error.message))?;
        linked.map(Some).map_err(|problem| unusable(&problem))
    }

    pub async fn cluster_tool_dir_for_test(
        &self,
        id: &ClusterId,
        tool: ToolName,
    ) -> Result<Option<PathBuf>, String> {
        self.cluster_tool_dir(id, tool).await
    }

    /// Removes the extra managed versions and the link folders that no cluster chooses
    /// (cluster tools spec D11). Runs at start, off the Tokio workers.
    pub async fn tools_cleanup(&self) {
        let root = self.tools().root.clone();
        let mut versions: Vec<(ToolName, String)> = Vec::new();
        let mut paths: Vec<(ToolName, PathBuf)> = Vec::new();
        for settings in self.cluster_settings_all() {
            for tool in ToolName::ALL {
                match settings.tools.choice(tool) {
                    ToolChoice::Managed { version } => versions.push((tool, version.clone())),
                    ToolChoice::Path { path } => paths.push((tool, PathBuf::from(path))),
                    ToolChoice::Default => {}
                }
            }
        }
        let extras: Vec<(ToolName, String)> = ToolName::ALL
            .into_iter()
            .flat_map(|tool| {
                self.tools()
                    .pinned_versions(tool)
                    .into_iter()
                    .filter(|(_, main)| !main)
                    .map(move |(entry, _)| (tool, entry.version))
            })
            .collect();
        let swept = blocking(move || {
            for (tool, version) in extras {
                let dir = root.join(tool.as_str()).join(&version);
                if versions.contains(&(tool, version)) || !dir.exists() {
                    continue;
                }
                if let Err(error) = std::fs::remove_dir_all(&dir) {
                    tracing::warn!("cannot remove {}: {error}", dir.display());
                }
            }
            let keep: Vec<String> = paths
                .iter()
                .filter_map(|(tool, path)| link_key(*tool, path))
                .collect();
            remove_link_folders(&root.join(LINKS), &keep);
            Ok(())
        })
        .await;
        if let Err(error) = swept {
            tracing::warn!("the tools cleanup stopped: {}", error.message);
        }
    }
}

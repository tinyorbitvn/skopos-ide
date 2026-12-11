//! The tools a cluster can choose a binary for. `ClusterSettings.tools` names them in every
//! build; managing the binaries is desktop only (`tools`).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ToolName {
    Helm,
    Kubectl,
}

impl ToolName {
    pub const ALL: [ToolName; 2] = [ToolName::Helm, ToolName::Kubectl];

    pub fn as_str(self) -> &'static str {
        match self {
            ToolName::Helm => "helm",
            ToolName::Kubectl => "kubectl",
        }
    }

    /// The file name on this OS.
    pub fn binary(self) -> String {
        if cfg!(windows) {
            format!("{}.exe", self.as_str())
        } else {
            self.as_str().to_owned()
        }
    }
}

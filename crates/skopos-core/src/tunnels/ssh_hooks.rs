//! What tests change about how `ssh` runs and where the SSH host list reads from. Kept apart
//! from `ssh.rs`, which only a build with the `desktop` feature compiles: the host list
//! (`hosts`) reads the hooks in every build.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::PoisonError;

use crate::app_core::AppCore;

/// What tests change about how `ssh` runs.
#[derive(Debug, Clone, Default)]
pub struct SshTestHooks {
    /// Runs as `SSH_ASKPASS` instead of the app binary.
    pub askpass: Option<PathBuf>,
    /// Passed as `-F`, so tests never read `~/.ssh/config`.
    pub config_file: Option<PathBuf>,
    /// Added to the environment of `ssh` and of `ssh -V`.
    pub env: Vec<(OsString, OsString)>,
    /// One home for the SSH host list's sources (`~/.ssh/config`, VS Code's files), so tests
    /// never read the real ones (host suggestions spec §9.4).
    pub home: Option<PathBuf>,
}

impl AppCore {
    pub fn set_ssh_test_hooks(&self, hooks: SshTestHooks) {
        *self
            .tunnel_runtime()
            .ssh_hooks
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = hooks;
    }

    pub(crate) fn ssh_hooks(&self) -> SshTestHooks {
        self.tunnel_runtime()
            .ssh_hooks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

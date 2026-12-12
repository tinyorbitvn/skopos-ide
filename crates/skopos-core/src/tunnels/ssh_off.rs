//! The SSH tunnel calls of a build without the `desktop` feature, which runs no `ssh` (web spec
//! §5.2 item 1): every SSH tunnel fails to start with one message. Signatures follow `ssh.rs`.

use super::model::TunnelDef;
use super::route::Origin;
use super::upstream::{DialError, Stream};
use crate::app_core::AppCore;

const NEEDS_DESKTOP: &str = "SSH tunnels need the desktop app";

impl AppCore {
    pub(crate) async fn ssh_dial(
        &self,
        _def: &TunnelDef,
        _host: &str,
        _port: u16,
        _origin: Origin,
    ) -> Result<Box<dyn Stream>, DialError> {
        Err(DialError::Failed(NEEDS_DESKTOP.to_owned()))
    }

    pub(crate) async fn ssh_ensure_up(
        &self,
        _def: &TunnelDef,
        _origin: Origin,
    ) -> Result<u16, DialError> {
        Err(DialError::Failed(NEEDS_DESKTOP.to_owned()))
    }

    pub(crate) async fn ssh_stop(&self, _id: &str) {}

    pub(crate) async fn ssh_stop_all(&self) {}
}

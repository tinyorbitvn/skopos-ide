//! `session_info` and `session_touch` (contracts 2.3).

use serde_json::Value;
use skopos_core::error::{ErrorCode, IpcError};

use super::{CallContext, CommandFailure, CommandResult, CommandSpec, CommandTable};
use crate::session_api;

/// Commands of this file that the desktop does not have: both are wave one's own (contracts
/// 2.3), and the file has no desktop counterpart.
pub const WEB_ONLY: &[&str] = &["session_info", "session_touch"];
/// Desktop commands of this file that the web never registers: none, as it has no desktop
/// counterpart.
pub const LEFT_OUT: &[&str] = &[];

pub fn register(table: &mut CommandTable) {
    table.register("session_info", CommandSpec::new(info).without_activity());
    table.register("session_touch", CommandSpec::new(touch));
}

fn info_value(context: &CallContext) -> CommandResult {
    serde_json::to_value(session_api::session_info(&context.state, &context.session)).map_err(
        |_| {
            CommandFailure::Error(IpcError::new(
                ErrorCode::Internal,
                "Cannot encode the session",
            ))
        },
    )
}

/// The session, without counting activity.
async fn info(context: CallContext, _args: Value) -> CommandResult {
    info_value(&context)
}

/// The endpoint counted this call as activity; answers the moved `idleEndsAt`.
async fn touch(context: CallContext, _args: Value) -> CommandResult {
    info_value(&context)
}

//! Channels (decision 11 of the F0 brief): the only way a handler gets one. A stream is
//! counted under `limits.subscriptionsPerUser` while it lives and is confirmed against the
//! tab's socket once core registered it. A session stream (`CommandSpec::audited_stream`)
//! writes `stream_start` when confirmed and `stream_end` when it ends.

use std::sync::OnceLock;

use serde_json::Value;
use skopos_core::error::{ErrorCode, IpcError};

use super::{CallContext, ChannelSender, CommandFailure};
use crate::audit::StreamAudit;
use crate::users::person::{PersonHandle, StreamPermit};
use crate::wire;

pub const NOT_A_STREAM_MESSAGE: &str = "This command does not take a channel";
/// After the argument's name: `onEvent is not a channel`.
pub const NOT_A_CHANNEL_MESSAGE: &str = "is not a channel";

/// The channel id of the argument `key` (`{"__channel": n}`).
pub fn channel_arg(args: &Value, key: &str) -> Result<u32, CommandFailure> {
    args.get(key).and_then(wire::channel_id).ok_or_else(|| {
        CommandFailure::Error(IpcError::new(
            ErrorCode::InvalidInput,
            format!("{key} {NOT_A_CHANNEL_MESSAGE}"),
        ))
    })
}

/// A channel to the calling tab, holding one stream's room under `subscriptionsPerUser`. Keep
/// it for as long as the stream sends; dropping it frees the room and, for a confirmed session
/// stream, writes its `stream_end` line.
pub struct OpenStream {
    channel: ChannelSender,
    _permit: StreamPermit,
    /// Set by `confirm` for a session stream.
    session: OnceLock<StreamAudit>,
}

impl OpenStream {
    pub fn channel(&self) -> &ChannelSender {
        &self.channel
    }

    /// Another channel argument of the same call, to the same tab (a terminal's data and exit).
    pub fn also(&self, args: &Value, key: &str) -> Result<ChannelSender, CommandFailure> {
        let id = channel_arg(args, key)?;
        Ok(ChannelSender {
            id,
            tab: self.channel.tab.clone(),
        })
    }

    /// Call once core registered the stream: when the tab's socket closed or was replaced
    /// meanwhile, runs `stop` and answers 409 `Tab not connected`. A confirmed session stream
    /// writes its `stream_start` line here.
    pub fn confirm(
        &self,
        context: &CallContext,
        stop: impl FnOnce(),
    ) -> Result<(), CommandFailure> {
        if context
            .state
            .tabs
            .is_open(&context.window_label, &self.channel.tab)
        {
            if let Some(target) = &context.session_stream {
                let _ = self
                    .session
                    .get_or_init(|| context.audit.stream_start(target.clone()));
            }
            return Ok(());
        }
        stop();
        Err(CommandFailure::TabNotConnected)
    }
}

impl CallContext {
    /// The channel the argument `key` names, to this tab, counted under
    /// `limits.subscriptionsPerUser`. Refused in a command not marked `.streaming()`.
    pub fn open_stream(
        &self,
        person: &PersonHandle,
        args: &Value,
        key: &str,
    ) -> Result<OpenStream, CommandFailure> {
        if !self.streaming {
            return Err(CommandFailure::Error(IpcError::new(
                ErrorCode::Internal,
                NOT_A_STREAM_MESSAGE,
            )));
        }
        let id = channel_arg(args, key)?;
        let permit = person.stream_permit()?;
        let tab = self
            .state
            .tabs
            .sender(&self.window_label)
            .ok_or(CommandFailure::TabNotConnected)?;
        Ok(OpenStream {
            channel: ChannelSender { id, tab },
            _permit: permit,
            session: OnceLock::new(),
        })
    }
}

//! Channels (decision 11 of the F0 brief, decision 1 of the F0b brief): the only way a handler
//! gets one. A stream is counted under `limits.subscriptionsPerUser` while it lives. A handler
//! opens it (`CallContext::open_stream`), registers it in core, then confirms it against the
//! tab's socket (`OpenStream::confirm`). Only the `ConfirmedStream` that gives holds a channel,
//! so nothing is sent to a tab that went away meanwhile, and only this file can build a
//! `ChannelSender`. A session stream (`CommandSpec::audited_stream`) writes `stream_start`
//! when confirmed and `stream_end` when its `ConfirmedStream` is dropped.

use serde::Serialize;
use serde_json::Value;
use skopos_core::error::{ErrorCode, IpcError};

use super::{CallContext, CommandFailure};
use crate::audit::StreamAudit;
use crate::transport::frames::{self, Outbound};
use crate::transport::tabs::TabSender;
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

/// Sends the messages of one channel to its tab. Only a [`ConfirmedStream`] gives one.
#[derive(Clone)]
pub struct ChannelSender {
    id: u32,
    tab: TabSender,
}

impl ChannelSender {
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Queues `{"c": id, "d": message}`. `false` when the tab is gone or its queue is full.
    pub fn send<T: Serialize + ?Sized>(&self, message: &T) -> bool {
        let Ok(payload) = serde_json::value::to_raw_value(message) else {
            return false;
        };
        let Ok(frame) = frames::channel_frame(self.id, &payload) else {
            return false;
        };
        self.tab.send(Outbound::Text(frame))
    }

    /// Queues a binary frame: the channel id, then `bytes`.
    pub fn send_bytes(&self, bytes: &[u8]) -> bool {
        self.tab
            .send(Outbound::Binary(frames::binary_frame(self.id, bytes)))
    }
}

/// A stream the handler opened and has not confirmed yet. It holds one stream's room under
/// `subscriptionsPerUser` and gives no channel; dropping it frees the room.
pub struct OpenStream {
    id: u32,
    tab: TabSender,
    permit: StreamPermit,
}

impl OpenStream {
    /// Call once core registered the stream. When the tab's socket closed or was replaced
    /// meanwhile, runs `stop`, frees the room and answers 409 `Tab not connected`. Otherwise
    /// returns the confirmed stream; a session stream writes its `stream_start` line here.
    pub fn confirm(
        self,
        context: &CallContext,
        stop: impl FnOnce(),
    ) -> Result<ConfirmedStream, CommandFailure> {
        if !context.state.tabs.is_open(&context.window_label, &self.tab) {
            stop();
            return Err(CommandFailure::TabNotConnected);
        }
        let session = context
            .session_stream
            .as_ref()
            .map(|target| context.audit.stream_start(target.clone()));
        Ok(ConfirmedStream {
            channel: ChannelSender {
                id: self.id,
                tab: self.tab,
            },
            _permit: self.permit,
            _session: session,
        })
    }
}

/// A stream confirmed against its tab's socket. Keep it for as long as the stream sends:
/// dropping it frees the stream's room and, for a session stream, writes its `stream_end`
/// line.
pub struct ConfirmedStream {
    channel: ChannelSender,
    // Fields drop in this order: the room is free before the end line is written.
    _permit: StreamPermit,
    _session: Option<StreamAudit>,
}

impl ConfirmedStream {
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
}

impl CallContext {
    /// The channel the argument `key` names, to this tab, counted under
    /// `limits.subscriptionsPerUser`. Refused in a command not marked `.streaming()`. Confirm
    /// it (`OpenStream::confirm`) once core registered the stream; only then can it send.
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
        Ok(OpenStream { id, tab, permit })
    }
}

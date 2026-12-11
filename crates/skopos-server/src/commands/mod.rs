//! The command table of `POST /api/call/{command}` (contracts 2.2). Wave 1 has `session_info`
//! and `session_touch`; wave 2 registers its commands in `ServerOptions::commands`.

pub mod call;
pub mod session;

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use futures::future::BoxFuture;
use futures::FutureExt;
use serde::Serialize;
use serde_json::Value;
use skopos_core::error::IpcError;

use crate::sessions::SessionRecord;
use crate::state::AppState;
use crate::transport::frames::{self, Outbound};
use crate::transport::tabs::TabSender;
use crate::wire;

/// How a command failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandFailure {
    /// The command ran and failed: 200 `{"error": ...}`.
    Error(IpcError),
    /// An app rule refused: 403 with this message.
    Forbidden(String),
    /// A limit was reached: 429 `Limit reached: <limit>`.
    Limit(String),
}

pub type CommandResult = Result<Value, CommandFailure>;

pub type CommandHandler =
    Arc<dyn Fn(CallContext, Value) -> BoxFuture<'static, CommandResult> + Send + Sync>;

/// One command: its handler and how the endpoint treats it.
#[derive(Clone)]
pub struct CommandSpec {
    pub handler: CommandHandler,
    /// Takes a channel argument: refused with 409 until the tab's socket is connected.
    pub stream: bool,
    /// Counts as activity (moves `idleEndsAt`).
    pub activity: bool,
}

impl CommandSpec {
    pub fn new<F, Fut>(handler: F) -> Self
    where
        F: Fn(CallContext, Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = CommandResult> + Send + 'static,
    {
        Self {
            handler: Arc::new(move |context, args| handler(context, args).boxed()),
            stream: false,
            activity: true,
        }
    }

    pub fn streaming(mut self) -> Self {
        self.stream = true;
        self
    }

    pub fn without_activity(mut self) -> Self {
        self.activity = false;
        self
    }
}

/// The commands the server knows, by name.
#[derive(Clone, Default)]
pub struct CommandTable {
    commands: HashMap<String, CommandSpec>,
}

impl CommandTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// `session_info` and `session_touch`.
    pub fn wave_one() -> Self {
        let mut table = Self::new();
        session::register(&mut table);
        table
    }

    /// Adds `name`, replacing a command of that name.
    pub fn register(&mut self, name: &str, spec: CommandSpec) {
        self.commands.insert(name.to_string(), spec);
    }

    pub fn get(&self, name: &str) -> Option<&CommandSpec> {
        self.commands.get(name)
    }
}

/// What a command knows about its call.
#[derive(Clone)]
pub struct CallContext {
    pub state: AppState,
    pub session: SessionRecord,
    /// The `X-Skopos-Tab` id.
    pub tab: String,
    /// `w-<session hash>-<tab id>`, the window label core uses for this tab.
    pub window_label: String,
}

impl CallContext {
    /// The channel the argument `key` names (`{"__channel": n}`), as a sender to this tab's
    /// socket. `None` when the argument is not a channel or the tab is not connected.
    pub fn channel(&self, args: &Value, key: &str) -> Option<ChannelSender> {
        let id = wire::channel_id(args.get(key)?)?;
        let tab = self.state.tabs.sender(&self.window_label)?;
        Some(ChannelSender { id, tab })
    }
}

/// Sends the messages of one channel to its tab.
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

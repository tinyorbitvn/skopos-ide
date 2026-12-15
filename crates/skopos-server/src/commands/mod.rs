//! The command table of `POST /api/call/{command}` (contracts 2.2): wave one's `session_info`
//! and `session_touch`, and one file per desktop command file
//! (`crates/skopos-app/src/commands/<file>.rs`), each registering its own commands.

pub mod access;
pub mod actions;
pub mod argocd;
pub mod args;
pub mod call;
pub mod catalog;
pub mod cluster;
pub mod graph;
pub mod logs;
pub mod metrics;
pub mod network;
pub mod resources;
pub mod session;
pub mod sessions;
pub mod settings;
pub mod streams;
pub mod topology;

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use futures::future::BoxFuture;
use futures::FutureExt;
use serde_json::Value;
use skopos_core::error::IpcError;

use crate::audit::{AuditFields, AuditMark, AuditTarget, CallAudit};
use crate::sessions::SessionRecord;
use crate::state::AppState;
use crate::users::person::PersonHandle;

/// Built only by `streams.rs`, from a confirmed stream.
pub use streams::ChannelSender;

/// How a command failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandFailure {
    /// The command ran and failed: 200 `{"error": ...}`.
    Error(IpcError),
    /// An app rule refused: 403 with this message.
    Forbidden(String),
    /// A limit was reached: 429 `Limit reached: <limit>`.
    Limit(String),
    /// The tab's socket went away while a stream registered: 409 `Tab not connected`.
    TabNotConnected,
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
    /// The command's audit lines (spec 5.16); `None` for a command that changes nothing.
    pub audit: Option<AuditMark>,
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
            audit: None,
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

    /// The command changes something: the call path writes one `command` line after the
    /// handler returns, with `fields(args)` and the result (`ok` or a code).
    pub fn audited(mut self, fields: AuditFields) -> Self {
        self.audit = Some(AuditMark::Command(fields));
        self
    }

    /// The command starts a session stream (exec, attach, node shell): `OpenStream::confirm`
    /// writes `stream_start` with `fields(args)`, and `stream_end` follows when the stream
    /// ends for any reason. Marks the command `.streaming()` too.
    pub fn audited_stream(mut self, fields: AuditFields) -> Self {
        self.stream = true;
        self.audit = Some(AuditMark::SessionStream(fields));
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

    /// Every web command: wave one's and each command file's.
    pub fn web() -> Self {
        let mut table = Self::wave_one();
        access::register(&mut table);
        actions::register(&mut table);
        argocd::register(&mut table);
        catalog::register(&mut table);
        cluster::register(&mut table);
        graph::register(&mut table);
        logs::register(&mut table);
        metrics::register(&mut table);
        network::register(&mut table);
        resources::register(&mut table);
        sessions::register(&mut table);
        settings::register(&mut table);
        topology::register(&mut table);
        table
    }

    /// Every command name, sorted.
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.commands.keys().cloned().collect();
        names.sort();
        names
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
    /// The command takes a channel (`CommandSpec::stream`); only then may it open a stream.
    pub streaming: bool,
    /// Writes this call's audit lines (`crate::audit`).
    pub(crate) audit: CallAudit,
    /// The declared fields of a session stream (`CommandSpec::audited_stream`).
    pub(crate) session_stream: Option<AuditTarget>,
}

impl CallContext {
    /// The caller's person with their core, which starts on the person's first request. A
    /// handler reaches a cluster only through it (decision 4 of the F0 brief).
    pub async fn person(&self) -> Result<PersonHandle, CommandFailure> {
        self.state
            .users
            .ensure_core(&self.session, &self.window_label)
            .await
    }

    /// Writes one more `command` line now, for one object this call changed (one document of
    /// `resource_apply`): the call's person, session, client and command, `target`, and
    /// `result` (`ok`, `Failed` or another code; a text that is not a code is written as
    /// `InvalidResult`, so a message never reaches the line). The call's own line still follows
    /// when the handler returns.
    pub fn audit_change(&self, target: AuditTarget, result: &str) {
        self.audit.command(target, result);
    }

    /// The result the call's own `command` line carries when the handler returns `Ok`, in
    /// place of `ok`: `cluster_connect` sets `Failed` when the state it returns is `Failed`.
    pub fn audit_result(&self, result: &str) {
        self.audit.set_ok_result(result);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    struct CommandFile {
        name: &'static str,
        register: fn(&mut CommandTable),
        web_only: &'static [&'static str],
        left_out: &'static [&'static str],
        desktop: &'static str,
    }

    const FILES: [CommandFile; 13] = [
        CommandFile {
            name: "access",
            register: access::register,
            web_only: access::WEB_ONLY,
            left_out: access::LEFT_OUT,
            desktop: include_str!("../../../skopos-app/src/commands/access.rs"),
        },
        CommandFile {
            name: "actions",
            register: actions::register,
            web_only: actions::WEB_ONLY,
            left_out: actions::LEFT_OUT,
            desktop: include_str!("../../../skopos-app/src/commands/actions.rs"),
        },
        CommandFile {
            name: "argocd",
            register: argocd::register,
            web_only: argocd::WEB_ONLY,
            left_out: argocd::LEFT_OUT,
            desktop: include_str!("../../../skopos-app/src/commands/argocd.rs"),
        },
        CommandFile {
            name: "catalog",
            register: catalog::register,
            web_only: catalog::WEB_ONLY,
            left_out: catalog::LEFT_OUT,
            desktop: include_str!("../../../skopos-app/src/commands/catalog.rs"),
        },
        CommandFile {
            name: "cluster",
            register: cluster::register,
            web_only: cluster::WEB_ONLY,
            left_out: cluster::LEFT_OUT,
            desktop: include_str!("../../../skopos-app/src/commands/cluster.rs"),
        },
        CommandFile {
            name: "graph",
            register: graph::register,
            web_only: graph::WEB_ONLY,
            left_out: graph::LEFT_OUT,
            desktop: include_str!("../../../skopos-app/src/commands/graph.rs"),
        },
        CommandFile {
            name: "logs",
            register: logs::register,
            web_only: logs::WEB_ONLY,
            left_out: logs::LEFT_OUT,
            desktop: include_str!("../../../skopos-app/src/commands/logs.rs"),
        },
        CommandFile {
            name: "metrics",
            register: metrics::register,
            web_only: metrics::WEB_ONLY,
            left_out: metrics::LEFT_OUT,
            desktop: include_str!("../../../skopos-app/src/commands/metrics.rs"),
        },
        CommandFile {
            name: "network",
            register: network::register,
            web_only: network::WEB_ONLY,
            left_out: network::LEFT_OUT,
            desktop: include_str!("../../../skopos-app/src/commands/network.rs"),
        },
        CommandFile {
            name: "resources",
            register: resources::register,
            web_only: resources::WEB_ONLY,
            left_out: resources::LEFT_OUT,
            desktop: include_str!("../../../skopos-app/src/commands/resources.rs"),
        },
        CommandFile {
            name: "sessions",
            register: sessions::register,
            web_only: sessions::WEB_ONLY,
            left_out: sessions::LEFT_OUT,
            desktop: include_str!("../../../skopos-app/src/commands/sessions.rs"),
        },
        CommandFile {
            name: "settings",
            register: settings::register,
            web_only: settings::WEB_ONLY,
            left_out: settings::LEFT_OUT,
            desktop: include_str!("../../../skopos-app/src/commands/settings.rs"),
        },
        CommandFile {
            name: "topology",
            register: topology::register,
            web_only: topology::WEB_ONLY,
            left_out: topology::LEFT_OUT,
            desktop: include_str!("../../../skopos-app/src/commands/topology.rs"),
        },
    ];

    /// The desktop files with no web file: their commands stay on the desktop.
    const DESKTOP_ONLY_FILES: [&str; 10] = [
        include_str!("../../../skopos-app/src/commands/agents.rs"),
        include_str!("../../../skopos-app/src/commands/app.rs"),
        include_str!("../../../skopos-app/src/commands/cloud.rs"),
        include_str!("../../../skopos-app/src/commands/helm.rs"),
        include_str!("../../../skopos-app/src/commands/map.rs"),
        include_str!("../../../skopos-app/src/commands/portforward.rs"),
        include_str!("../../../skopos-app/src/commands/tools.rs"),
        include_str!("../../../skopos-app/src/commands/tunnels.rs"),
        include_str!("../../../skopos-app/src/commands/updates.rs"),
        include_str!("../../../skopos-app/src/commands/windows.rs"),
    ];

    /// Each `#[tauri::command]` of a desktop file: its name, and whether its signature takes a
    /// `Channel`.
    fn desktop_commands(source: &str) -> Vec<(String, bool)> {
        source
            .split("#[tauri::command]")
            .skip(1)
            .filter_map(|chunk| {
                let after = &chunk[chunk.find("fn ")? + 3..];
                let name = &after[..after.find('(')?];
                let signature = &after[..after.find('{')?];
                Some((name.trim().to_string(), signature.contains("Channel<")))
            })
            .collect()
    }

    #[test]
    fn web_commands_mirror_the_desktop_commands() {
        let web = CommandTable::web();
        let mut seen = BTreeSet::new();
        for file in &FILES {
            let desktop = desktop_commands(file.desktop);
            assert!(!desktop.is_empty(), "{}.rs has desktop commands", file.name);
            let mut table = CommandTable::new();
            (file.register)(&mut table);
            for name in table.names() {
                assert!(
                    seen.insert(name.clone()),
                    "{name} is registered by one file only"
                );
                assert!(web.get(&name).is_some(), "{name} is in the web table");
                let Some(spec) = table.get(&name) else {
                    continue;
                };
                let on_desktop = desktop
                    .iter()
                    .find(|(desktop_name, _)| *desktop_name == name);
                if file.web_only.contains(&name.as_str()) {
                    assert!(
                        on_desktop.is_none(),
                        "{name} is web-only, yet the desktop has it"
                    );
                    continue;
                }
                let Some((_, stream)) = on_desktop else {
                    panic!("{name} is not a command of the desktop's {}.rs", file.name);
                };
                assert_eq!(
                    spec.stream, *stream,
                    "{name} takes a channel exactly when the desktop's does"
                );
            }
            for name in file.left_out {
                assert!(
                    desktop.iter().any(|(desktop_name, _)| desktop_name == name),
                    "{name} is a desktop command of {}.rs",
                    file.name
                );
                assert!(table.get(name).is_none(), "{name} is left out");
            }
        }
    }

    #[test]
    fn desktop_only_commands_are_never_registered() {
        let web = CommandTable::web();
        for source in DESKTOP_ONLY_FILES {
            for (name, _) in desktop_commands(source) {
                assert!(web.get(&name).is_none(), "{name} stays on the desktop");
            }
        }
        for file in &FILES {
            for name in file.left_out {
                assert!(web.get(name).is_none(), "{name} is left out");
            }
        }
        assert!(
            web.get("session_info").is_some(),
            "wave one's commands stay"
        );
        assert!(web.get("session_touch").is_some());
    }

    #[test]
    fn the_web_table_is_exactly_what_the_fourteen_files_register() {
        let mut session_table = CommandTable::new();
        session::register(&mut session_table);
        let mut expected: Vec<String> = session::WEB_ONLY
            .iter()
            .map(|name| name.to_string())
            .collect();
        expected.sort();
        assert_eq!(
            session_table.names(),
            expected,
            "session.rs registers exactly its WEB_ONLY"
        );
        let none: &[&str] = &[];
        assert_eq!(
            session::LEFT_OUT,
            none,
            "session.rs has no desktop counterpart to leave out"
        );

        let mut seen: BTreeSet<String> = session_table.names().into_iter().collect();
        for file in &FILES {
            let mut table = CommandTable::new();
            (file.register)(&mut table);
            for name in table.names() {
                assert!(
                    seen.insert(name.clone()),
                    "{name} is registered by one file only"
                );
            }
        }
        let web: BTreeSet<String> = CommandTable::web().names().into_iter().collect();
        assert_eq!(web, seen, "the web table holds exactly the files' commands");

        let desktop_files = FILES
            .iter()
            .map(|file| file.desktop)
            .chain(DESKTOP_ONLY_FILES);
        for source in desktop_files {
            for (name, _) in desktop_commands(source) {
                assert!(
                    !session::WEB_ONLY.contains(&name.as_str()),
                    "{name} is a web-only command, yet a desktop file has it"
                );
            }
        }
    }
}

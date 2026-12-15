//! Core events to a person's tabs (decision 12 of the F0 brief): `{"e": name, "d": payload}`
//! under the desktop's names and payloads (`crates/skopos-app/src/events.rs`), to every
//! connected tab of the person; a window layout only to its own tab. `tools://progress` stays
//! on the desktop. A receiver that lags resyncs with the events the desktop sends then.

use std::sync::Arc;

use serde_json::Value;
use skopos_core::app_core::{AppCore, CoreEvent};
use skopos_core::cluster::{ConnectionState, FailureKind};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::frames::{self, Outbound};
use super::tabs::TabRegistry;
use crate::sessions::SessionHash;

/// What `d` holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Payload {
    /// `null`.
    Null,
    /// The event's fields without its `type` tag (`{id, state}`, `{id, prompt}`).
    WithoutTag,
    /// One field of the event.
    Field(&'static str),
}

/// One kind of core event and how the desktop names and sends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventRoute {
    /// The `type` tag of the serialized `CoreEvent`.
    pub tag: &'static str,
    /// The desktop's event name.
    pub name: &'static str,
    pub payload: Payload,
}

pub const EVENT_ROUTES: [EventRoute; 10] = [
    EventRoute {
        tag: "catalogChanged",
        name: "catalog://changed",
        payload: Payload::Null,
    },
    EventRoute {
        tag: "clusterState",
        name: "cluster://state",
        payload: Payload::WithoutTag,
    },
    EventRoute {
        tag: "clusterSignIn",
        name: "cluster://sign-in",
        payload: Payload::WithoutTag,
    },
    EventRoute {
        tag: "kubeconfigWarnings",
        name: "kubeconfig://warnings",
        payload: Payload::Field("warnings"),
    },
    EventRoute {
        tag: "storeWarning",
        name: "store://warning",
        payload: Payload::Field("warning"),
    },
    EventRoute {
        tag: "portForwardsChanged",
        name: "portforward://changed",
        payload: Payload::Field("forwards"),
    },
    EventRoute {
        tag: "tunnelsChanged",
        name: "tunnels://changed",
        payload: Payload::Null,
    },
    EventRoute {
        tag: "catalogFoldersChanged",
        name: "catalog://folders-changed",
        payload: Payload::Null,
    },
    EventRoute {
        tag: "windowLayoutChanged",
        name: "window://layout",
        payload: Payload::Field("layout"),
    },
    EventRoute {
        tag: "updateState",
        name: "update://state",
        payload: Payload::Field("state"),
    },
];

/// The event that goes to the tab its payload's `label` names, and to no other.
pub const ONE_WINDOW_TAG: &str = "windowLayoutChanged";

/// Desktop events the server never sends.
pub const DESKTOP_ONLY_NAMES: [&str; 1] = ["tools://progress"];

/// A frame and the tabs it goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    AllTabs(String),
    OneTab { label: String, frame: String },
}

/// The frame of `event`; `None` for an event the server does not forward.
pub fn route_event(event: &CoreEvent) -> Option<Delivery> {
    let value = serde_json::to_value(event).ok()?;
    let tag = value.get("type")?.as_str()?;
    let route = EVENT_ROUTES.iter().find(|route| route.tag == tag)?;
    let payload = match route.payload {
        Payload::Null => None,
        Payload::WithoutTag => {
            let mut fields = value.as_object()?.clone();
            fields.remove("type");
            Some(Value::Object(fields))
        }
        Payload::Field(field) => Some(value.get(field)?.clone()),
    };
    let raw = match &payload {
        Some(payload) => Some(serde_json::value::to_raw_value(payload).ok()?),
        None => None,
    };
    let frame = frames::event_frame(route.name, raw.as_deref()).ok()?;
    if route.tag == ONE_WINDOW_TAG {
        let label = payload.as_ref()?.get("label")?.as_str()?.to_string();
        return Some(Delivery::OneTab { label, frame });
    }
    Some(Delivery::AllTabs(frame))
}

/// Queues `event` for the connected tabs of `sessions`; returns how many got it.
pub fn deliver(event: &CoreEvent, sessions: &[SessionHash], tabs: &TabRegistry) -> usize {
    let Some(delivery) = route_event(event) else {
        return 0;
    };
    let (only, frame) = match delivery {
        Delivery::AllTabs(frame) => (None, frame),
        Delivery::OneTab { label, frame } => (Some(label), frame),
    };
    let mut sent = 0;
    for (label, sender) in tabs.senders_of(sessions) {
        if only.as_ref().is_some_and(|only| *only != label) {
            continue;
        }
        if sender.send(Outbound::Text(frame.clone())) {
            sent += 1;
        }
    }
    sent
}

/// What the desktop sends after missing events: everything a page may have missed.
pub fn resync_events(core: &AppCore) -> Vec<CoreEvent> {
    let shared = [
        CoreEvent::CatalogChanged,
        CoreEvent::CatalogFoldersChanged,
        CoreEvent::TunnelsChanged,
        CoreEvent::KubeconfigWarnings {
            warnings: core.catalog_warnings(),
        },
        CoreEvent::PortForwardsChanged {
            forwards: core.portforward_list(),
        },
        CoreEvent::UpdateState {
            state: core.update_state(),
        },
    ];
    let layouts = core
        .windows_list()
        .into_iter()
        .map(|layout| CoreEvent::WindowLayoutChanged { layout });
    shared.into_iter().chain(layouts).collect()
}

/// Called with a cluster id each time a person's core reports that cluster as failed with
/// `FailureKind::Unreachable`. `Users` looks the cluster's registry entry up again.
pub type UnreachableHook = Arc<dyn Fn(String) + Send + Sync>;

/// The cluster `event` reports as unreachable, if it does. No other failure kind names one:
/// a refused token or a missing permission is not cured by a new address.
pub fn unreachable_cluster(event: &CoreEvent) -> Option<&str> {
    match event {
        CoreEvent::ClusterState {
            id,
            state:
                ConnectionState::Failed {
                    kind: FailureKind::Unreachable,
                    ..
                },
        } => Some(id.as_str()),
        _ => None,
    }
}

/// Sends `core`'s events to the connected tabs of the sessions `sessions` holds, until the
/// core's broadcast closes or the task is aborted. Calls `unreachable` for each cluster the
/// core reports as unreachable, before the event goes out.
pub fn spawn_forwarder(
    core: AppCore,
    sessions: watch::Receiver<Vec<SessionHash>>,
    tabs: TabRegistry,
    unreachable: UnreachableHook,
) -> JoinHandle<()> {
    let mut events = core.subscribe();
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    if let Some(cluster) = unreachable_cluster(&event) {
                        unreachable(cluster.to_string());
                    }
                    let current = sessions.borrow().clone();
                    deliver(&event, &current, &tabs);
                }
                Err(RecvError::Lagged(missed)) => {
                    tracing::warn!("missed {missed} core events");
                    let current = sessions.borrow().clone();
                    for event in resync_events(&core) {
                        deliver(&event, &current, &tabs);
                    }
                }
                Err(RecvError::Closed) => break,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;
    use std::time::Duration;

    use serde_json::json;
    use skopos_core::auth_providers::StaticToken;
    use skopos_core::catalog::source::{ClusterSource, SourceCluster, SourceList};
    use skopos_core::cluster::ConnectionState;
    use skopos_core::paths::AppPaths;
    use skopos_core::policy::{ClusterPolicy, SettingsPolicy};
    use skopos_core::secrets::MemorySecretStore;
    use skopos_core::windows::start_layout;

    use super::*;
    use crate::sessions::SessionId;
    use crate::transport::tabs::window_label;

    const DESKTOP_EVENTS: &str = include_str!("../../../skopos-app/src/events.rs");
    const CATALOG_FRAME: &str = r#"{"e":"catalog://changed","d":null}"#;

    fn desktop_event_names() -> BTreeSet<&'static str> {
        DESKTOP_EVENTS
            .lines()
            .filter_map(|line| {
                let rest = line.trim().strip_prefix("const ")?;
                let (_, value) = rest.split_once(": &str = \"")?;
                value.strip_suffix("\";")
            })
            .collect()
    }

    fn hash(letter: &str) -> SessionHash {
        SessionId::parse(&letter.repeat(43))
            .expect("id")
            .session_hash()
    }

    #[test]
    fn the_names_are_the_desktops() {
        let mut web: BTreeSet<&str> = EVENT_ROUTES.iter().map(|route| route.name).collect();
        web.extend(DESKTOP_ONLY_NAMES);
        assert_eq!(web, desktop_event_names());
        let tags: BTreeSet<&str> = EVENT_ROUTES.iter().map(|route| route.tag).collect();
        assert_eq!(tags.len(), EVENT_ROUTES.len(), "one route per tag");
        assert!(EVENT_ROUTES.iter().any(|route| route.tag == ONE_WINDOW_TAG));
    }

    /// The frame of an event for every tab, parsed: the order of a payload's keys depends on
    /// which crates are built together.
    fn to_every_tab(event: CoreEvent) -> Value {
        match route_event(&event) {
            Some(Delivery::AllTabs(frame)) => serde_json::from_str(&frame).expect("JSON"),
            other => panic!("expected a frame for every tab, got {other:?}"),
        }
    }

    #[test]
    fn events_become_the_desktops_frames() {
        assert_eq!(
            to_every_tab(CoreEvent::CatalogChanged),
            json!({"e": "catalog://changed", "d": null})
        );
        assert_eq!(
            to_every_tab(CoreEvent::ClusterState {
                id: "alpha".to_string(),
                state: ConnectionState::Disconnected,
            }),
            json!({"e": "cluster://state", "d": {"id": "alpha", "state": {"status": "disconnected"}}})
        );
        assert_eq!(
            to_every_tab(CoreEvent::ClusterSignIn {
                id: "alpha".to_string(),
                prompt: None,
            }),
            json!({"e": "cluster://sign-in", "d": {"id": "alpha", "prompt": null}})
        );
        assert_eq!(
            to_every_tab(CoreEvent::KubeconfigWarnings {
                warnings: Vec::new()
            }),
            json!({"e": "kubeconfig://warnings", "d": []})
        );
        assert_eq!(
            to_every_tab(CoreEvent::PortForwardsChanged {
                forwards: Vec::new()
            }),
            json!({"e": "portforward://changed", "d": []})
        );
        let mut layout = start_layout();
        layout.label = "w-abc-tab-0001".to_string();
        let Some(Delivery::OneTab { label, frame }) =
            route_event(&CoreEvent::WindowLayoutChanged { layout })
        else {
            panic!("a layout goes to one tab");
        };
        assert_eq!(label, "w-abc-tab-0001");
        let parsed: Value = serde_json::from_str(&frame).expect("JSON");
        assert_eq!(parsed["e"], "window://layout");
        assert_eq!(parsed["d"]["label"], "w-abc-tab-0001");
    }

    #[tokio::test]
    async fn an_event_reaches_the_live_tabs_of_the_sessions_and_a_layout_its_own() {
        let tabs = TabRegistry::new(None, Duration::from_secs(1));
        let alice = hash("a");
        let other = hash("b");
        let mut one = tabs
            .connect(window_label(&alice, "tab-1"), alice.clone())
            .await;
        let mut two = tabs
            .connect(window_label(&alice, "tab-2"), alice.clone())
            .await;
        let mut stranger = tabs
            .connect(window_label(&other, "tab-1"), other.clone())
            .await;
        let sessions = vec![alice.clone()];
        assert_eq!(deliver(&CoreEvent::CatalogChanged, &sessions, &tabs), 2);
        let catalog = Some(Outbound::Text(CATALOG_FRAME.to_string()));
        assert_eq!(one.parts().0.try_recv().ok(), catalog);
        assert_eq!(two.parts().0.try_recv().ok(), catalog);
        assert!(stranger.parts().0.try_recv().is_err());

        let mut layout = start_layout();
        layout.label = window_label(&alice, "tab-2");
        assert_eq!(
            deliver(&CoreEvent::WindowLayoutChanged { layout }, &sessions, &tabs),
            1
        );
        assert!(one.parts().0.try_recv().is_err());
        assert!(matches!(
            two.parts().0.try_recv(),
            Ok(Outbound::Text(frame)) if frame.starts_with(r#"{"e":"window://layout""#)
        ));
        let mut elsewhere = start_layout();
        elsewhere.label = window_label(&other, "tab-1");
        assert_eq!(
            deliver(
                &CoreEvent::WindowLayoutChanged { layout: elsewhere },
                &sessions,
                &tabs
            ),
            0,
            "another person's tab never gets it"
        );
        assert!(stranger.parts().0.try_recv().is_err());
    }

    #[tokio::test]
    async fn the_forwarder_sends_the_cores_events_to_the_tabs() {
        let dir = tempfile::tempdir().expect("temp dir");
        let list = SourceList::new(Vec::new()).expect("list");
        let paths = AppPaths::under(dir.path(), &dir.path().join("home"));
        let core = AppCore::start_with_source(
            paths,
            Arc::new(MemorySecretStore::default()),
            ClusterSource::List(list.clone()),
            SettingsPolicy::Web,
        )
        .await
        .expect("the core starts");
        let tabs = TabRegistry::new(None, Duration::from_secs(1));
        let alice = hash("a");
        let mut lease = tabs
            .connect(window_label(&alice, "tab-1"), alice.clone())
            .await;
        let (_sessions, receiver) = watch::channel(vec![alice.clone()]);
        let forwarder = spawn_forwarder(
            core.clone(),
            receiver,
            tabs.clone(),
            Arc::new(|_cluster: String| {}),
        );
        list.replace(vec![SourceCluster {
            id: "alpha".to_string(),
            name: "Alpha".to_string(),
            server: "http://127.0.0.1:9".to_string(),
            ca_pem: None,
            proxy_url: None,
            token: Arc::new(StaticToken::new("alpha-token")),
            impersonation: None,
            namespaces: Vec::new(),
            policy: ClusterPolicy::STRICT,
        }])
        .expect("the list changes");
        let got = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match lease.parts().0.recv().await {
                    Some(Outbound::Text(text)) if text == CATALOG_FRAME => return true,
                    Some(_) => continue,
                    None => return false,
                }
            }
        })
        .await;
        assert_eq!(got, Ok(true), "catalog://changed within 5 s");
        forwarder.abort();
        core.shutdown().await;
    }

    #[test]
    fn only_an_unreachable_failure_names_its_cluster() {
        let failed = |kind: FailureKind| CoreEvent::ClusterState {
            id: "alpha".to_string(),
            state: ConnectionState::Failed {
                kind,
                message: "no route to host".to_string(),
            },
        };
        assert_eq!(
            unreachable_cluster(&failed(FailureKind::Unreachable)),
            Some("alpha")
        );
        for kind in [
            FailureKind::Unauthorized,
            FailureKind::Forbidden,
            FailureKind::ConfigInvalid,
            FailureKind::SignInRequired,
            FailureKind::Other,
            FailureKind::ExecNotAllowed,
            FailureKind::Tunnel,
        ] {
            assert_eq!(unreachable_cluster(&failed(kind)), None, "{kind:?}");
        }
        let disconnected = CoreEvent::ClusterState {
            id: "alpha".to_string(),
            state: ConnectionState::Disconnected,
        };
        assert_eq!(unreachable_cluster(&disconnected), None);
        assert_eq!(unreachable_cluster(&CoreEvent::CatalogChanged), None);
    }
}

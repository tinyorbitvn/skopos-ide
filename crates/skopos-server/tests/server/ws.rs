use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::TimeDelta;
use futures::future::BoxFuture;
use futures::StreamExt;
use serde_json::Value;
use skopos_server::sessions::EndCause;
use skopos_server::transport::frames::{self, Outbound};
use skopos_server::transport::tabs::{window_label, TabCloseHook, TabClosed};
use tokio_tungstenite::tungstenite::{self, Message};

use crate::support::{
    close_code, connection_ends_within, next_message, wait_until, Setup, TestServer, PUBLIC_URL,
};
use crate::wire_fixtures::fixtures;

const TAB: &str = "tab-0001";

type HookLog = Arc<Mutex<Vec<(TabClosed, Instant)>>>;

fn recording_hook(log: HookLog, delay: Duration) -> TabCloseHook {
    Arc::new(move |closed: TabClosed| -> BoxFuture<'static, ()> {
        let log = Arc::clone(&log);
        Box::pin(async move {
            tokio::time::sleep(delay).await;
            log.lock().expect("lock").push((closed, Instant::now()));
        })
    })
}

#[tokio::test]
async fn socket_refusals_before_upgrade() {
    let server = TestServer::start(Setup::new()).await;
    let (cookie, _) = server.create_session("alice", &[]).await;
    assert_eq!(
        server.open_socket(None, Some(PUBLIC_URL), TAB).await.err(),
        Some(401)
    );
    assert_eq!(
        server
            .open_socket(Some(&cookie), Some("https://evil.test"), TAB)
            .await
            .err(),
        Some(403)
    );
    assert_eq!(
        server.open_socket(Some(&cookie), None, TAB).await.err(),
        Some(403)
    );
    assert_eq!(
        server
            .open_socket(Some(&cookie), Some(PUBLIC_URL), "short")
            .await
            .err(),
        Some(400)
    );
    assert!(server
        .open_socket(Some(&cookie), Some(PUBLIC_URL), TAB)
        .await
        .is_ok());
}

#[tokio::test]
async fn the_first_frame_is_a_heartbeat_with_server_time() {
    let server = TestServer::start(Setup::new()).await;
    let (cookie, _) = server.create_session("alice", &[]).await;
    let mut socket = server
        .open_socket(Some(&cookie), Some(PUBLIC_URL), TAB)
        .await
        .expect("open");
    let text = next_message(&mut socket)
        .await
        .into_text()
        .expect("text frame");
    let value: Value = serde_json::from_str(text.as_str()).expect("JSON");
    assert_eq!(value, serde_json::json!({ "h": 1_796_979_600_000i64 }));
}

#[tokio::test]
async fn frames_reach_the_tab_as_the_fixtures_show() {
    let server = TestServer::start(Setup::new()).await;
    let (cookie, record) = server.create_session("alice", &[]).await;
    let mut socket = server.connect(&cookie, TAB).await;
    let sender = server
        .server
        .state()
        .tabs
        .sender(&window_label(&record.hash, TAB))
        .expect("connected");
    let payload =
        serde_json::value::RawValue::from_string(r#"{"kind":"added","row":"{}"}"#.to_string())
            .expect("raw JSON");
    assert!(sender.send(Outbound::Text(
        frames::channel_frame(7, &payload).expect("frame")
    )));
    assert!(sender.send(Outbound::Text(
        frames::event_frame("catalog://changed", None).expect("frame")
    )));
    assert!(sender.send(Outbound::Binary(frames::binary_frame(7, b"hi\n"))));
    let all = fixtures();
    let expected_channel = all["frameChannel"].as_str().expect("fixture").to_string();
    let expected_event = all["frameEvent"].as_str().expect("fixture").to_string();
    assert_eq!(
        next_message(&mut socket).await,
        Message::text(expected_channel)
    );
    assert_eq!(
        next_message(&mut socket).await,
        Message::text(expected_event)
    );
    let binary = next_message(&mut socket).await.into_data();
    let hex: String = binary.iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(hex, all["frameBinaryHex"].as_str().expect("fixture"));
}

#[tokio::test]
async fn closing_a_socket_runs_the_close_hook() {
    let log: HookLog = Arc::new(Mutex::new(Vec::new()));
    let mut setup = Setup::new();
    setup.tab_close_hook = Some(recording_hook(Arc::clone(&log), Duration::ZERO));
    let server = TestServer::start(setup).await;
    let (cookie, record) = server.create_session("alice", &[]).await;
    let mut socket = server.connect(&cookie, TAB).await;
    let label = window_label(&record.hash, TAB);
    assert!(server.server.state().tabs.is_connected(&label));
    socket.close(None).await.expect("close");
    wait_until(|| {
        log.lock()
            .expect("lock")
            .iter()
            .any(|(closed, _)| closed.label == label)
    })
    .await;
    wait_until(|| !server.server.state().tabs.is_connected(&label)).await;
}

#[tokio::test]
async fn second_socket_replaces_first_after_its_hook() {
    let log: HookLog = Arc::new(Mutex::new(Vec::new()));
    let mut setup = Setup::new();
    setup.tab_close_hook = Some(recording_hook(Arc::clone(&log), Duration::from_millis(300)));
    let server = TestServer::start(setup).await;
    let (cookie, record) = server.create_session("alice", &[]).await;
    let mut first = server.connect(&cookie, TAB).await;
    let second = server.connect(&cookie, TAB).await;
    let connected_at = Instant::now();
    assert_eq!(close_code(&mut first).await, 4409);
    let entries = log.lock().expect("lock").clone();
    assert_eq!(entries.len(), 1);
    let (closed, hook_done_at) = &entries[0];
    assert_eq!(closed.code, Some(4409));
    assert_eq!(closed.label, window_label(&record.hash, TAB));
    assert!(
        *hook_done_at <= connected_at,
        "the old tab's hook finished before the new socket connected"
    );
    assert!(server
        .server
        .state()
        .tabs
        .is_connected(&window_label(&record.hash, TAB)));
    drop(second);
}

#[tokio::test]
async fn ending_a_session_closes_its_sockets_with_4401() {
    let server = TestServer::start(Setup::new()).await;
    let (cookie, record) = server.create_session("alice", &[]).await;
    let (other_cookie, other_record) = server.create_session("bob", &[]).await;
    let mut socket = server.connect(&cookie, TAB).await;
    let _other = server.connect(&other_cookie, "tab-0002").await;
    let started = Instant::now();
    let ended = server
        .server
        .state()
        .sessions
        .end(&record.hash, EndCause::SignOut, None)
        .await
        .expect("end");
    assert!(ended);
    assert_eq!(close_code(&mut socket).await, 4401);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(server
        .server
        .state()
        .tabs
        .is_connected(&window_label(&other_record.hash, "tab-0002")));
}

#[tokio::test]
async fn a_record_removed_elsewhere_closes_its_sockets() {
    let server = TestServer::start(Setup::new()).await;
    let (cookie, record) = server.create_session("alice", &[]).await;
    let mut socket = server.connect(&cookie, TAB).await;
    assert!(server.store.remove_externally(&record.hash));
    assert_eq!(close_code(&mut socket).await, 4401);
}

#[tokio::test]
async fn the_server_holds_the_connection_until_the_page_answers_its_close() {
    let server = TestServer::start(Setup::new()).await;
    let (cookie, record) = server.create_session("alice", &[]).await;
    let mut socket = server.connect(&cookie, TAB).await;
    assert!(server.store.remove_externally(&record.hash));
    assert_eq!(close_code(&mut socket).await, 4401);
    // A socket let go with unread data is reset, and Windows then drops the close frame the page
    // has not read yet. So the server reads on until the page answers its close.
    assert!(
        !connection_ends_within(&socket, Duration::from_millis(300)).await,
        "the server let go before the page answered its close"
    );
    let rest = tokio::time::timeout(Duration::from_secs(5), socket.next())
        .await
        .expect("the socket ends within 5 s once the page answers");
    assert!(
        matches!(rest, None | Some(Err(tungstenite::Error::ConnectionClosed))),
        "the socket ends cleanly, not with {rest:?}"
    );
}

#[tokio::test]
async fn a_page_that_never_answers_the_close_is_let_go() {
    let server = TestServer::start(Setup::new()).await;
    let (cookie, record) = server.create_session("alice", &[]).await;
    let mut socket = server.connect(&cookie, TAB).await;
    assert!(server.store.remove_externally(&record.hash));
    assert_eq!(close_code(&mut socket).await, 4401);
    assert!(
        connection_ends_within(&socket, Duration::from_secs(5)).await,
        "the server lets go of a page that never answers its close"
    );
}

#[tokio::test]
async fn an_idle_limit_closes_the_socket_with_4401() {
    let server = TestServer::start(Setup::new()).await;
    let (cookie, _) = server.create_session("alice", &[]).await;
    let mut socket = server.connect(&cookie, TAB).await;
    server.clock.advance(TimeDelta::minutes(31));
    assert_eq!(close_code(&mut socket).await, 4401);
}

#[tokio::test]
async fn a_socket_that_leaves_two_pings_unanswered_is_closed() {
    let mut setup = Setup::new();
    setup.timings.heartbeat = Duration::from_millis(100);
    let server = TestServer::start(setup).await;
    let (cookie, record) = server.create_session("alice", &[]).await;
    let _silent = server
        .open_socket(Some(&cookie), Some(PUBLIC_URL), TAB)
        .await
        .expect("open");
    let label = window_label(&record.hash, TAB);
    wait_until(|| server.server.state().tabs.is_connected(&label)).await;
    wait_until(|| !server.server.state().tabs.is_connected(&label)).await;
}

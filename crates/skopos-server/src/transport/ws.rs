//! `GET /ws?tab=<tab id>` (contracts 2.5).

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{RawQuery, State};
use axum::http::{header, HeaderMap};
use axum::response::{IntoResponse, Response};
use futures::{Sink, SinkExt, Stream, StreamExt};
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

use super::frames::{self, Outbound};
use super::origin_log::shown_origin;
use super::tabs::{window_label, TabLease, CLOSE_GOING_AWAY, CLOSE_REPLACED};
use crate::clock::Clock;
use crate::guards::{self, Refusal};
use crate::state::AppState;
use crate::wire;

pub const TAB_QUERY_MESSAGE: &str = "Invalid tab id";

fn tab_from_query(query: Option<&str>) -> Option<String> {
    url::form_urlencoded::parse(query?.as_bytes())
        .find(|(key, _)| key == "tab")
        .map(|(_, value)| value.into_owned())
        .filter(|value| guards::is_valid_tab_id(value))
}

/// Checks the session (401), `Origin` (403, also when missing) and the tab id (400) before the
/// upgrade, registers the tab, then upgrades.
pub async fn ws_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let record = match guards::require_session(&state, &headers).await {
        Ok(record) => record,
        Err(refusal) => return refusal.into_response(),
    };
    let origin = headers.get(header::ORIGIN);
    let origin_allowed =
        origin.is_some_and(|origin| origin.as_bytes() == state.public_origin.as_bytes());
    if !origin_allowed {
        if state.origin_log.should_log(state.clock.now()) {
            tracing::warn!(
                "a socket was refused for its origin: expected {}, received {}",
                state.public_origin,
                shown_origin(origin)
            );
        }
        return Refusal::Origin.into_response();
    }
    let Some(tab) = tab_from_query(query.as_deref()) else {
        return wire::invalid_input(TAB_QUERY_MESSAGE);
    };
    let upgrade = match upgrade {
        Ok(upgrade) => upgrade,
        Err(rejection) => return rejection.into_response(),
    };
    let lease = state
        .tabs
        .connect(window_label(&record.hash, &tab), record.hash.clone())
        .await;
    state.users.note_session(&record, Some(lease.label()));
    let heartbeat = state.timings.heartbeat;
    let clock = Arc::clone(&state.clock);
    upgrade.on_upgrade(move |socket| run_socket(socket, lease, heartbeat, clock))
}

enum Ending {
    /// The server closes with this code.
    Close(u16),
    /// The page closed or the connection broke.
    Quiet,
}

async fn wait_for_close(close: &mut watch::Receiver<Option<u16>>) -> u16 {
    loop {
        let requested = *close.borrow_and_update();
        if let Some(code) = requested {
            return code;
        }
        if close.changed().await.is_err() {
            return CLOSE_REPLACED;
        }
    }
}

/// How long one write to the socket may take: as long as the two unanswered pings that close a
/// socket. A peer that stops reading would otherwise stall the loop, its pings and its close.
fn write_limit(heartbeat: Duration) -> Duration {
    heartbeat.saturating_mul(2)
}

/// Sends one message; false when it failed or did not finish within `limit`.
async fn send_within<S>(sink: &mut S, message: Message, limit: Duration) -> bool
where
    S: Sink<Message> + Unpin,
{
    matches!(
        tokio::time::timeout(limit, sink.send(message)).await,
        Ok(Ok(()))
    )
}

async fn run_socket(
    socket: WebSocket,
    mut lease: TabLease,
    heartbeat: Duration,
    clock: Arc<dyn Clock>,
) {
    let (mut sink, mut stream) = socket.split();
    let mut ticker = tokio::time::interval(heartbeat);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut unanswered_pings: u32 = 0;
    let limit = write_limit(heartbeat);
    let ending = {
        let (outbound, close) = lease.parts();
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    if unanswered_pings >= 2 {
                        break Ending::Close(CLOSE_GOING_AWAY);
                    }
                    let Ok(beat) = frames::heartbeat_frame(clock.now().timestamp_millis()) else {
                        continue;
                    };
                    if !send_within(&mut sink, Message::text(beat), limit).await
                        || !send_within(&mut sink, Message::Ping(Bytes::new()), limit).await
                    {
                        break Ending::Quiet;
                    }
                    unanswered_pings += 1;
                }
                frame = outbound.recv() => {
                    let message = match frame {
                        Some(Outbound::Text(text)) => Message::text(text),
                        Some(Outbound::Binary(bytes)) => Message::binary(bytes),
                        None => break Ending::Close(CLOSE_REPLACED),
                    };
                    if !send_within(&mut sink, message, limit).await {
                        break Ending::Quiet;
                    }
                }
                code = wait_for_close(close) => break Ending::Close(code),
                incoming = stream.next() => match incoming {
                    Some(Ok(Message::Pong(_))) => unanswered_pings = 0,
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break Ending::Quiet,
                    Some(Ok(_)) => {}
                },
            }
        }
    };
    // Before the close frame and the hook: a stream command from now on gets 409 (contracts 2.5).
    lease.mark_closing();
    let closed_by_server = matches!(ending, Ending::Close(_));
    if let Ending::Close(code) = ending {
        let frame = CloseFrame {
            code,
            reason: Utf8Bytes::from_static(""),
        };
        let _ = send_within(&mut sink, Message::Close(Some(frame)), limit).await;
    }
    let _ = tokio::time::timeout(limit, sink.close()).await;
    lease.finish().await;
    // After the hook, so the tab's next socket does not wait for this one's peer.
    if closed_by_server {
        read_until_peer_close(
            &mut stream,
            |message| matches!(message, Message::Close(_)),
            CLOSE_REPLY_WAIT,
        )
        .await;
    }
}

/// How long a socket the server closed reads on, waiting for the peer to answer the close frame.
pub(crate) const CLOSE_REPLY_WAIT: Duration = Duration::from_secs(1);

/// Reads and drops what the peer still sends after the server's close frame, until the peer's own
/// close, the end of the stream, an error or `bound`. A socket dropped with unread data is reset,
/// and Windows then discards the close frame the peer has not read yet, so the page sees a broken
/// connection instead of the close code. Not for a socket whose peer closed or failed first.
pub(crate) async fn read_until_peer_close<S, M, E>(
    stream: &mut S,
    is_close: impl Fn(&M) -> bool,
    bound: Duration,
) where
    S: Stream<Item = Result<M, E>> + Unpin,
{
    let _ = tokio::time::timeout(bound, async {
        while let Some(Ok(message)) = stream.next().await {
            if is_close(&message) {
                break;
            }
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use futures::stream;

    use super::*;

    #[tokio::test]
    async fn reading_on_stops_at_the_peers_close() {
        let mut peer = stream::iter([Ok::<u8, ()>(1), Ok(0), Ok(2)]);
        read_until_peer_close(&mut peer, |message| *message == 0, Duration::from_secs(5)).await;
        assert_eq!(peer.next().await, Some(Ok(2)));
    }

    #[tokio::test]
    async fn reading_on_stops_at_an_error() {
        let mut peer = stream::iter([Ok::<u8, ()>(1), Err(()), Ok(2)]);
        read_until_peer_close(&mut peer, |_| false, Duration::from_secs(5)).await;
        assert_eq!(peer.next().await, Some(Ok(2)));
    }

    #[tokio::test]
    async fn reading_on_ends_at_its_bound() {
        let mut peer = stream::pending::<Result<u8, ()>>();
        let started = Instant::now();
        read_until_peer_close(&mut peer, |_| false, Duration::from_millis(50)).await;
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}

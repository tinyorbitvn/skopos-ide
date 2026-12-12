//! The frames of contracts 2.5. Field order is fixed by the structs: `c` or `e` first, then `d`.

use serde::Serialize;
use serde_json::value::RawValue;

/// A frame queued for a tab's socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outbound {
    Text(String),
    Binary(Vec<u8>),
}

#[derive(Serialize)]
struct ChannelFrame<'a> {
    c: u32,
    d: &'a RawValue,
}

#[derive(Serialize)]
struct EventFrame<'a> {
    e: &'a str,
    d: Option<&'a RawValue>,
}

#[derive(Serialize)]
struct HeartbeatFrame {
    h: i64,
}

/// `{"c": channel, "d": payload}`.
pub fn channel_frame(channel: u32, payload: &RawValue) -> Result<String, serde_json::Error> {
    serde_json::to_string(&ChannelFrame {
        c: channel,
        d: payload,
    })
}

/// `{"e": name, "d": payload}`; `d` is `null` without a payload.
pub fn event_frame(name: &str, payload: Option<&RawValue>) -> Result<String, serde_json::Error> {
    serde_json::to_string(&EventFrame {
        e: name,
        d: payload,
    })
}

/// `{"h": server time in milliseconds}`.
pub fn heartbeat_frame(millis: i64) -> Result<String, serde_json::Error> {
    serde_json::to_string(&HeartbeatFrame { h: millis })
}

/// A 4-byte big-endian channel, then the bytes.
pub fn binary_frame(channel: u32, bytes: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(4 + bytes.len());
    frame.extend_from_slice(&channel.to_be_bytes());
    frame.extend_from_slice(bytes);
    frame
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    fn fixtures() -> Value {
        serde_json::from_str(include_str!("../../tests/fixtures/wire.json")).expect("fixtures")
    }

    #[test]
    fn frames_equal_the_fixtures_byte_for_byte() {
        let all = fixtures();
        let payload =
            RawValue::from_string(r#"{"kind":"added","row":"{}"}"#.to_string()).expect("raw");
        assert_eq!(
            channel_frame(7, &payload).expect("frame"),
            all["frameChannel"].as_str().expect("fixture")
        );
        assert_eq!(
            event_frame("catalog://changed", None).expect("frame"),
            all["frameEvent"].as_str().expect("fixture")
        );
        assert_eq!(
            heartbeat_frame(1_765_447_200_000).expect("frame"),
            all["frameHeartbeat"].as_str().expect("fixture")
        );
        let hex: String = binary_frame(7, b"hi\n")
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(hex, all["frameBinaryHex"].as_str().expect("fixture"));
    }
}

//! A socket refused for its `Origin` is logged at warn level, at most once a minute
//! (decision 15 of the F0 brief), with the received origin shown safely.

use std::sync::{Mutex, PoisonError};

use axum::http::HeaderValue;
use chrono::{DateTime, TimeDelta, Utc};

pub const ORIGIN_LOG_SECONDS: i64 = 60;
pub const SHOWN_ORIGIN_CHARS: usize = 200;

/// When a refused origin was logged last.
#[derive(Default)]
pub struct OriginLog {
    last: Mutex<Option<DateTime<Utc>>>,
}

impl OriginLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// `true` when nothing was logged in the last minute; then `now` counts as logged.
    pub fn should_log(&self, now: DateTime<Utc>) -> bool {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let due = last.is_none_or(|last| {
            now.signed_duration_since(last) >= TimeDelta::seconds(ORIGIN_LOG_SECONDS)
        });
        if due {
            *last = Some(now);
        }
        due
    }
}

/// The origin as printable ASCII, every other byte as `?`, at most 200 characters.
pub fn shown_origin(origin: Option<&HeaderValue>) -> String {
    let Some(origin) = origin else {
        return "<none>".to_string();
    };
    origin
        .as_bytes()
        .iter()
        .take(SHOWN_ORIGIN_CHARS)
        .map(|&byte| {
            if byte.is_ascii_graphic() {
                char::from(byte)
            } else {
                '?'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, TimeDelta};

    use super::*;

    #[test]
    fn a_refused_origin_is_logged_at_most_once_a_minute() {
        let log = OriginLog::new();
        let start = DateTime::from_timestamp(1_796_979_600, 0).expect("time");
        assert!(log.should_log(start));
        assert!(!log.should_log(start + TimeDelta::seconds(59)));
        assert!(log.should_log(start + TimeDelta::seconds(60)));
        assert!(!log.should_log(start + TimeDelta::seconds(61)));
    }

    #[test]
    fn the_shown_origin_is_printable_and_short() {
        assert_eq!(shown_origin(None), "<none>");
        let plain = HeaderValue::from_static("https://evil.example");
        assert_eq!(shown_origin(Some(&plain)), "https://evil.example");
        let odd = HeaderValue::from_bytes(b"https://a\tb\xff").expect("a header value");
        assert_eq!(shown_origin(Some(&odd)), "https://a?b?");
        let long = HeaderValue::from_str(&"a".repeat(500)).expect("a header value");
        assert_eq!(shown_origin(Some(&long)).len(), SHOWN_ORIGIN_CHARS);
    }
}

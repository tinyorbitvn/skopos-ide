//! The log lines of this thread, for tests that grep them for secrets.

use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

#[derive(Clone, Default)]
pub struct Logs(Arc<Mutex<Vec<u8>>>);

impl Logs {
    pub fn text(&self) -> String {
        let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

struct Writer(Arc<Mutex<Vec<u8>>>);

impl Write for Writer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A dispatcher that lives for the whole process and is never enabled.
///
/// tracing caches, per log line, whether any dispatcher wants it. While at most one dispatcher
/// is registered, it takes that answer from the default dispatcher of the first thread that
/// reaches the line (tracing-core's `has_just_one` path). A test with no subscriber would then
/// turn the line off for every capturing test until the next registration. With this one
/// registered before any capture, there are always two, so the answer comes from every
/// registered dispatcher and each capture still sees its own thread's lines.
fn keep_two_dispatchers() {
    static KEEPER: OnceLock<tracing::Dispatch> = OnceLock::new();
    KEEPER.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
}

/// Captures the lines at `info` and above (the server's default filter) written on this
/// thread until the guard is dropped. A `#[tokio::test]` runs every task it spawns on this
/// thread, the stores' and the fake's included. Lines a thread with no capture reaches first
/// are captured too (see `keep_two_dispatchers`).
pub fn capture() -> (Logs, tracing::subscriber::DefaultGuard) {
    keep_two_dispatchers();
    let logs = Logs::default();
    let sink = Arc::clone(&logs.0);
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || Writer(Arc::clone(&sink)))
        .with_max_level(tracing::Level::INFO)
        .with_ansi(false)
        .finish();
    (logs, tracing::subscriber::set_default(subscriber))
}

/// Fails when `text` holds any of `secrets`, without printing `text`.
pub fn assert_holds_none(text: &str, secrets: &[&str]) {
    for (index, secret) in secrets.iter().enumerate() {
        assert!(!secret.is_empty(), "secret {index} is empty");
        assert!(!text.contains(secret), "the text holds secret {index}");
    }
}

fn line_for_the_capture_test() {
    tracing::info!("a line reached first by a thread with no capture");
}

#[test]
fn a_line_another_thread_reaches_first_is_still_captured() {
    let (logs, _guard) = capture();
    std::thread::spawn(line_for_the_capture_test)
        .join()
        .expect("the thread with no capture panicked");
    line_for_the_capture_test();
    assert!(
        logs.text()
            .contains("a line reached first by a thread with no capture"),
        "the line was not captured"
    );
}

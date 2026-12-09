//! Sign-in runs (spec §5.2): `aws sso login` for the wizard, and a cluster's Sign in again.
//! One run per window at a time. Output streams to the window line by line, and a web page
//! the CLI names becomes a `Prompt`. Nothing here is logged or written to disk.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::cli::{cap, MESSAGE_LIMIT};
use super::CloudRunEvent;
use crate::cluster::SignInPrompt;
use crate::error::{sanitize_text, CoreResult, ErrorCode, IpcError};
use crate::process::{Output, OutputLine, ProcessSpec, RunError, Stream};

/// A browser sign-in may wait this long for the person.
pub(crate) const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(600);
const LINE_LIMIT: usize = 400;
const LINE_BACKLOG: usize = 64;
/// The output kept for finding a prompt.
const TAIL_BYTES: usize = 16 * 1024;
/// The stderr lines a failure message quotes.
const ERROR_LINES: usize = 5;

struct Entry {
    owner: String,
    stop: CancellationToken,
}

#[derive(Default)]
pub(crate) struct CloudRuns {
    runs: Mutex<HashMap<String, Entry>>,
    next: AtomicU64,
}

impl CloudRuns {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn start(&self, owner: &str) -> CoreResult<(String, CancellationToken)> {
        let mut runs = self.lock();
        if runs.values().any(|entry| entry.owner == owner) {
            return Err(IpcError::new(
                ErrorCode::Conflict,
                "A sign-in is already running in this window.",
            ));
        }
        let id = format!(
            "cloud-run-{}",
            self.next.fetch_add(1, Ordering::Relaxed) + 1
        );
        let stop = CancellationToken::new();
        runs.insert(
            id.clone(),
            Entry {
                owner: owner.to_owned(),
                stop: stop.clone(),
            },
        );
        Ok((id, stop))
    }

    pub(crate) fn finish(&self, id: &str) {
        self.lock().remove(id);
    }

    pub(crate) fn cancel(&self, id: &str) {
        if let Some(entry) = self.lock().remove(id) {
            entry.stop.cancel();
        }
    }

    pub(crate) fn stop_owned(&self, owner: &str) {
        let mut runs = self.lock();
        runs.retain(|_, entry| {
            let keep = entry.owner != owner;
            if !keep {
                entry.stop.cancel();
            }
            keep
        });
    }
}

/// What a sign-in runs.
pub(crate) struct SignInCommand {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<OsString>,
    pub(crate) env: Vec<(OsString, OsString)>,
    /// How messages name it, such as `aws sso login`.
    pub(crate) tool: String,
}

#[derive(Default)]
struct Seen {
    tail: String,
    errors: VecDeque<String>,
    prompt: Option<SignInPrompt>,
}

impl Seen {
    fn push(&mut self, stream: Stream, text: &str) {
        self.tail.push_str(text);
        self.tail.push('\n');
        if self.tail.len() > TAIL_BYTES {
            let mut cut = self.tail.len() - TAIL_BYTES;
            while !self.tail.is_char_boundary(cut) {
                cut += 1;
            }
            self.tail.drain(..cut);
        }
        if stream == Stream::Stderr && !text.trim().is_empty() {
            self.errors.push_back(text.trim().to_owned());
            if self.errors.len() > ERROR_LINES {
                self.errors.pop_front();
            }
        }
    }

    fn failure(&self, tool: &str, code: Option<i32>) -> String {
        if self.errors.is_empty() {
            return match code {
                Some(code) => format!("{tool} exited with status {code}."),
                None => format!("{tool} was stopped."),
            };
        }
        let lines: Vec<&str> = self.errors.iter().map(String::as_str).collect();
        cap(&sanitize_text(&lines.join("\n")), MESSAGE_LIMIT)
    }
}

/// Runs `command` to its end, sending its lines and prompts, and returns its `Finished`.
pub(crate) async fn drive(
    command: SignInCommand,
    stop: CancellationToken,
    events: &mpsc::Sender<CloudRunEvent>,
) -> CloudRunEvent {
    let SignInCommand {
        program,
        args,
        env,
        tool,
    } = command;
    let mut spec = ProcessSpec::new(program, args, SIGN_IN_TIMEOUT);
    spec.env = env;
    let (line_tx, mut line_rx) = mpsc::channel::<OutputLine>(LINE_BACKLOG);
    let run = crate::process::run(spec, Output::Stream(line_tx), stop);
    let forward = async {
        let mut seen = Seen::default();
        while let Some(line) = line_rx.recv().await {
            let text = String::from_utf8_lossy(&line.bytes).into_owned();
            seen.push(line.stream, &text);
            let shown = cap(&sanitize_text(text.trim()), LINE_LIMIT);
            if !shown.is_empty() {
                let _ = events.send(CloudRunEvent::Line { text: shown }).await;
            }
            if let Some(prompt) = SignInPrompt::find(seen.tail.as_bytes()) {
                if prompt.url.is_some() && seen.prompt.as_ref() != Some(&prompt) {
                    seen.prompt = Some(prompt.clone());
                    let _ = events.send(CloudRunEvent::Prompt { prompt }).await;
                }
            }
        }
        seen
    };
    let (result, seen) = tokio::join!(run, forward);
    let failed = |message: String| CloudRunEvent::Finished {
        ok: false,
        message: Some(message),
    };
    match result {
        Ok(output) if output.success() => CloudRunEvent::Finished {
            ok: true,
            message: None,
        },
        Ok(output) => failed(seen.failure(&tool, output.code)),
        Err(RunError::Cancelled) => failed("The sign-in was cancelled.".to_owned()),
        Err(RunError::TimedOut { .. }) => {
            failed(format!("{tool} did not finish within 10 minutes."))
        }
        Err(error) => failed(IpcError::from(error).message),
    }
}

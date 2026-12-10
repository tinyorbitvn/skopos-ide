//! Sign-in and install runs (spec §5.2, plan deviation 44): `aws sso login`, `az login` and
//! `gcloud auth login` for the wizard, a cluster's Sign in again, and the GKE plugin's install.
//! One run per window at a time, whatever its kind. Output streams to the window line by line,
//! and a web page the CLI names becomes a `Prompt`. Nothing here is logged or written to disk.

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

/// What a run is for, which its messages name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunKind {
    SignIn,
    Install,
}

impl RunKind {
    fn running(self) -> &'static str {
        match self {
            RunKind::SignIn => "A sign-in is already running in this window.",
            RunKind::Install => "An install is already running in this window.",
        }
    }

    fn cancelled(self) -> &'static str {
        match self {
            RunKind::SignIn => "The sign-in was cancelled.",
            RunKind::Install => "The install was cancelled.",
        }
    }
}

struct Entry {
    owner: String,
    kind: RunKind,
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

    pub(crate) fn start(
        &self,
        owner: &str,
        kind: RunKind,
    ) -> CoreResult<(String, CancellationToken)> {
        let mut runs = self.lock();
        if let Some(running) = runs.values().find(|entry| entry.owner == owner) {
            return Err(IpcError::new(ErrorCode::Conflict, running.kind.running()));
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
                kind,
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

/// What a run runs.
pub(crate) struct RunCommand {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<OsString>,
    pub(crate) env: Vec<(OsString, OsString)>,
    /// How messages name it, such as `aws sso login`.
    pub(crate) tool: String,
    pub(crate) kind: RunKind,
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

/// Runs `command` to its end, sending its lines and prompts, and returns its `Finished` and
/// whether the CLI itself exited with a failure (not a cancel, a timeout or a failed start).
pub(crate) async fn drive(
    command: RunCommand,
    stop: CancellationToken,
    events: &mpsc::Sender<CloudRunEvent>,
) -> (CloudRunEvent, bool) {
    let RunCommand {
        program,
        args,
        env,
        tool,
        kind,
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
        Ok(output) if output.success() => (
            CloudRunEvent::Finished {
                ok: true,
                message: None,
            },
            false,
        ),
        Ok(output) => (failed(seen.failure(&tool, output.code)), true),
        Err(RunError::Cancelled) => (failed(kind.cancelled().to_owned()), false),
        Err(RunError::TimedOut { .. }) => (
            failed(format!("{tool} did not finish within 10 minutes.")),
            false,
        ),
        Err(error) => (failed(IpcError::from(error).message), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_run_per_window_names_the_running_kind() {
        let runs = CloudRuns::default();
        let (install, _stop) = runs.start("main", RunKind::Install).unwrap();
        let busy = runs.start("main", RunKind::SignIn).unwrap_err();
        assert_eq!(busy.code, ErrorCode::Conflict);
        assert_eq!(
            busy.message,
            "An install is already running in this window."
        );
        // Another window runs its own.
        let (sign_in, _stop) = runs.start("second", RunKind::SignIn).unwrap();
        assert_eq!(
            runs.start("second", RunKind::Install).unwrap_err().message,
            "A sign-in is already running in this window."
        );
        runs.finish(&install);
        assert!(runs.start("main", RunKind::SignIn).is_ok());
        runs.cancel(&sign_in);
        assert!(runs.start("second", RunKind::Install).is_ok());
        assert_eq!(RunKind::Install.cancelled(), "The install was cancelled.");
        assert_eq!(RunKind::SignIn.cancelled(), "The sign-in was cancelled.");
    }
}

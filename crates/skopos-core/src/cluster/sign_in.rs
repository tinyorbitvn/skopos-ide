//! The sign-in instructions that an exec plugin prints on stderr while it waits, such as the
//! page and code of a device code flow (`kubelogin`). A plugin started from a terminal shows
//! them there. The app reads the plugin's stderr instead (`exec_auth`), so it shows them in
//! the window until the plugin ends.
//!
//! The lines are sanitized like an error's text. They live only in memory while the plugin
//! runs and never reach the connection log.

use std::fmt;
use std::sync::Arc;
#[cfg(feature = "desktop")]
use std::sync::LazyLock;

#[cfg(feature = "desktop")]
use regex::Regex;
use serde::Serialize;
#[cfg(feature = "desktop")]
use tokio::io::{AsyncRead, AsyncReadExt};
use ts_rs::TS;
#[cfg(feature = "desktop")]
use url::Url;

#[cfg(feature = "desktop")]
use crate::error::sanitize_text;
#[cfg(feature = "desktop")]
use crate::external_url::check_external_url;

/// Where a connect shows the sign-in prompts of its exec plugin, and clears them with `None`.
pub(crate) type PromptSink = Arc<dyn Fn(Option<SignInPrompt>) + Send + Sync>;

/// The plugin's latest lines that a prompt shows; older ones are done with.
#[cfg(feature = "desktop")]
const SHOWN_LINES: usize = 8;
#[cfg(feature = "desktop")]
const LINE_CHARS: usize = 400;
/// The start of stderr kept for a failure's message, which quotes less than this.
#[cfg(feature = "desktop")]
const KEPT_BYTES: usize = 64 * 1024;
/// The end of stderr searched for a prompt: enough for the shown lines.
#[cfg(feature = "desktop")]
const RECENT_BYTES: usize = 16 * 1024;

#[cfg(feature = "desktop")]
fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("the prompt patterns are valid")
}

/// Terminal colour and control sequences, which some plugins print even without a terminal.
#[cfg(feature = "desktop")]
static ESCAPE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)?|[@-_])"));
#[cfg(feature = "desktop")]
static WEB_ADDRESS: LazyLock<Regex> = LazyLock::new(|| pattern(r#"https?://[^\s<>"'`]+"#));
/// A device code after the word "code": capitals and digits in groups, such as `ABCD1234` or
/// `WDJB-MJHT`, so that "the code when prompted" is not one.
#[cfg(feature = "desktop")]
static CODE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\b(?i:code)\b:?\s+([A-Z0-9]{4,}(?:-[A-Z0-9]{4,})*)\b"));
#[cfg(feature = "desktop")]
static QUERY_CODE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[A-Za-z0-9-]{4,64}$"));

/// What a running exec plugin asks the person to do, from its latest stderr lines.
#[derive(Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SignInPrompt {
    /// The plugin's latest stderr lines, sanitized.
    pub lines: Vec<String>,
    /// The page to open, when the lines name one that the app may open.
    pub url: Option<String>,
    /// The code to enter on that page, when the lines give one.
    pub code: Option<String>,
}

/// Leaves out the page and code, which are for the person alone.
impl fmt::Debug for SignInPrompt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignInPrompt")
            .field("lines", &self.lines.len())
            .field("url", &self.url.is_some())
            .field("code", &self.code.is_some())
            .finish()
    }
}

impl SignInPrompt {
    /// The prompt in the complete lines of a plugin's stderr, or `None` when its latest lines
    /// name no web page.
    #[cfg(feature = "desktop")]
    pub(crate) fn find(stderr: &[u8]) -> Option<Self> {
        let text = String::from_utf8_lossy(stderr);
        let lines: Vec<String> = text
            .lines()
            .map(clean)
            .filter(|line| !line.is_empty())
            .collect();
        let latest = &lines[lines.len().saturating_sub(SHOWN_LINES)..];
        let address = latest
            .iter()
            .rev()
            .find_map(|line| WEB_ADDRESS.find(line))
            .map(|found| {
                found
                    .as_str()
                    .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}'])
            })?;
        // A link only when sanitizing leaves the address whole: a mangled one opens the
        // wrong page, and the person still has the lines.
        let url = check_external_url(address)
            .ok()
            .filter(|_| sanitize_text(address) == address);
        let code = query_code(address)
            .or_else(|| {
                CODE.captures(&latest.join("\n"))
                    .map(|found| found[1].to_owned())
            })
            .filter(|code| sanitize_text(code) == *code);
        Some(Self {
            lines: latest
                .iter()
                .map(|line| cut(&sanitize_text(line)))
                .collect(),
            url,
            code,
        })
    }
}

/// The line without terminal sequences, control characters or surrounding space.
#[cfg(feature = "desktop")]
fn clean(line: &str) -> String {
    ESCAPE
        .replace_all(line, "")
        .chars()
        .map(|c| if c == '\t' { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_owned()
}

#[cfg(feature = "desktop")]
fn cut(line: &str) -> String {
    match line.char_indices().nth(LINE_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    }
}

/// The `user_code` that a device flow's page address can carry.
#[cfg(feature = "desktop")]
fn query_code(address: &str) -> Option<String> {
    let url = Url::parse(address).ok()?;
    let code = url
        .query_pairs()
        .find(|(name, _)| name == "user_code")
        .map(|(_, value)| value.into_owned())?;
    QUERY_CODE.is_match(&code).then_some(code)
}

/// Reads a plugin's stderr to its end and returns the start of it, for a failure's message.
/// Calls `report` whenever the prompt in the complete lines read so far changes.
#[cfg(feature = "desktop")]
pub(crate) async fn read_stderr<R>(
    mut reader: R,
    mut report: impl FnMut(Option<SignInPrompt>),
) -> Vec<u8>
where
    R: AsyncRead + Unpin,
{
    let mut kept = Vec::new();
    let mut recent = Vec::new();
    let mut shown = None;
    let mut chunk = vec![0; 8192];
    loop {
        // A read error ends the stream as its end does: the plugin's exit decides the rest.
        let read = match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        let bytes = &chunk[..read];
        let room = KEPT_BYTES.saturating_sub(kept.len());
        kept.extend_from_slice(&bytes[..read.min(room)]);
        recent.extend_from_slice(bytes);
        if recent.len() > RECENT_BYTES {
            let over = recent.len() - RECENT_BYTES;
            let start = recent[over..]
                .iter()
                .position(|&byte| byte == b'\n')
                .map_or(over, |at| over + at + 1);
            recent.drain(..start);
        }
        // Only complete lines, so that a half-written address is never shown.
        if !bytes.contains(&b'\n') {
            continue;
        }
        let Some(end) = recent.iter().rposition(|&byte| byte == b'\n') else {
            continue;
        };
        let prompt = SignInPrompt::find(&recent[..end]);
        if prompt != shown {
            report(prompt.clone());
            shown = prompt;
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "desktop")]
    use std::collections::VecDeque;
    #[cfg(feature = "desktop")]
    use std::pin::Pin;
    #[cfg(feature = "desktop")]
    use std::task::{Context, Poll};

    #[cfg(feature = "desktop")]
    use tokio::io::{AsyncWriteExt, ReadBuf};

    #[cfg(feature = "desktop")]
    use super::*;

    #[cfg(feature = "desktop")]
    fn find(text: &str) -> SignInPrompt {
        SignInPrompt::find(text.as_bytes()).expect("a prompt")
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn a_device_code_line_gives_the_page_and_the_code() {
        let prompt = find(
            "To sign in, use a web browser to open the page https://microsoft.com/devicelogin \
             and enter the code ABCD1234 to authenticate.\n",
        );
        assert_eq!(
            prompt.url.as_deref(),
            Some("https://microsoft.com/devicelogin")
        );
        assert_eq!(prompt.code.as_deref(), Some("ABCD1234"));
        assert_eq!(
            prompt.lines,
            [
                "To sign in, use a web browser to open the page https://microsoft.com/devicelogin \
              and enter the code ABCD1234 to authenticate."
            ]
        );
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn a_code_in_the_page_address_is_used() {
        let prompt = find(
            "Please visit the following URL to complete the authentication: \
             https://idp.example.com/device?user_code=WDJB-MJHT\n",
        );
        assert_eq!(
            prompt.url.as_deref(),
            Some("https://idp.example.com/device?user_code=WDJB-MJHT")
        );
        assert_eq!(prompt.code.as_deref(), Some("WDJB-MJHT"));
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn a_code_on_a_line_of_its_own_is_found() {
        let prompt = find(
            "Attempting to automatically open the SSO authorization page in your browser.\n\
             If the browser does not open, open the following URL:\n\n\
             https://device.sso.us-east-1.amazonaws.com/\n\n\
             Then enter the code:\n\n\
             SRVX-WQMB\n",
        );
        assert_eq!(
            prompt.url.as_deref(),
            Some("https://device.sso.us-east-1.amazonaws.com/")
        );
        assert_eq!(prompt.code.as_deref(), Some("SRVX-WQMB"));
        assert!(
            !prompt.lines.iter().any(String::is_empty),
            "{:?}",
            prompt.lines
        );
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn a_local_page_without_a_code_is_a_prompt() {
        let prompt =
            find("Please visit the following URL in your browser: http://localhost:8000\n");
        assert_eq!(prompt.url.as_deref(), Some("http://localhost:8000/"));
        assert_eq!(prompt.code, None);
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn words_after_code_are_not_a_code() {
        for text in [
            "Open https://login.example.com and enter the code when prompted.\n",
            "Open https://login.example.com and enter the code below\n",
            "Open https://login.example.com, code: abcd1234\n",
            "Open https://login.example.com (exit code 1)\n",
        ] {
            assert_eq!(find(text).code, None, "{text}");
        }
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn lines_without_a_page_are_not_a_prompt() {
        assert_eq!(
            SignInPrompt::find(b"Error: Token has expired and refresh failed\n"),
            None
        );
        assert_eq!(SignInPrompt::find(b""), None);
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn trailing_punctuation_is_not_part_of_the_page() {
        let prompt = find("Open https://aka.ms/devicelogin. Then enter the code ABCD-1234.\n");
        assert_eq!(prompt.url.as_deref(), Some("https://aka.ms/devicelogin"));
        assert_eq!(prompt.code.as_deref(), Some("ABCD-1234"));
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn a_page_the_app_may_not_open_is_shown_without_a_link() {
        let prompt = find("Open http://login.example.com/device and enter the code ABCD1234\n");
        assert_eq!(prompt.url, None);
        assert_eq!(prompt.code.as_deref(), Some("ABCD1234"));
        assert_eq!(
            prompt.lines,
            ["Open http://login.example.com/device and enter the code ABCD1234"]
        );
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn secrets_in_the_lines_are_redacted_and_their_page_is_not_linked() {
        let jwt = "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiJ4In0.c2lnbmF0dXJl";
        let prompt = find(&format!(
            "Open https://idp.example.com/authorize?request={jwt}\nid_token={jwt}\n"
        ));
        assert_eq!(prompt.url, None);
        let shown = prompt.lines.join("\n");
        assert!(!shown.contains("eyJ"), "{shown}");
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn carriage_returns_and_terminal_colours_are_dropped() {
        let prompt = find(
            "\x1b[1mTo sign in\x1b[0m, open https://microsoft.com/devicelogin \
             and enter the code ABCD1234\r\n",
        );
        assert_eq!(
            prompt.lines,
            ["To sign in, open https://microsoft.com/devicelogin and enter the code ABCD1234"]
        );
        assert_eq!(prompt.code.as_deref(), Some("ABCD1234"));
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn text_that_is_not_utf8_still_gives_the_prompt() {
        let prompt = SignInPrompt::find(
            b"\xff\xfeOpen https://microsoft.com/devicelogin and enter the code ABCD1234\n",
        )
        .expect("a prompt");
        assert_eq!(
            prompt.url.as_deref(),
            Some("https://microsoft.com/devicelogin")
        );
        assert_eq!(prompt.code.as_deref(), Some("ABCD1234"));
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn only_the_latest_lines_are_kept_and_each_is_cut_short() {
        let mut text = String::new();
        for n in 0..20 {
            text.push_str(&format!("progress line {n}\n"));
        }
        text.push_str(&format!(
            "Open https://aka.ms/devicelogin {}\n",
            "x".repeat(2000)
        ));
        let prompt = find(&text);
        assert_eq!(prompt.lines.len(), 8, "{:?}", prompt.lines);
        assert_eq!(prompt.lines[0], "progress line 13");
        assert!(
            prompt.lines[7].chars().count() <= 401,
            "{}",
            prompt.lines[7].len()
        );
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn a_page_that_scrolled_out_of_the_latest_lines_ends_the_prompt() {
        let mut text = String::from("Open https://aka.ms/devicelogin\n");
        for n in 0..8 {
            text.push_str(&format!("later line {n}\n"));
        }
        assert_eq!(SignInPrompt::find(text.as_bytes()), None);
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn debug_output_leaves_out_the_page_and_the_code() {
        let prompt = find("Open https://microsoft.com/devicelogin and enter the code ABCD1234\n");
        let printed = format!("{prompt:?}");
        assert!(!printed.contains("ABCD1234"), "{printed}");
        assert!(!printed.contains("devicelogin"), "{printed}");
    }

    /// Hands out one chunk per read, so a test decides where reads end.
    #[cfg(feature = "desktop")]
    struct Chunks(VecDeque<&'static [u8]>);

    #[cfg(feature = "desktop")]
    impl AsyncRead for Chunks {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            if let Some(chunk) = self.0.pop_front() {
                buf.put_slice(chunk);
            }
            Poll::Ready(Ok(()))
        }
    }

    #[cfg(feature = "desktop")]
    #[tokio::test]
    async fn the_prompt_is_reported_once_its_line_is_complete_and_again_when_it_changes() {
        let reader = Chunks(VecDeque::from([
            b"starting\n".as_slice(),
            b"Open https://microsoft.com/dev",
            b"icelogin and enter the code ABCD1234\n",
            b"Waiting\n",
            b"\r\n",
        ]));
        let mut reports = Vec::new();
        let kept = read_stderr(reader, |prompt| reports.push(prompt)).await;

        assert_eq!(
            kept,
            b"starting\nOpen https://microsoft.com/devicelogin and enter the code ABCD1234\n\
              Waiting\n\r\n"
        );
        let urls: Vec<_> = reports
            .iter()
            .map(|prompt| prompt.as_ref().and_then(|prompt| prompt.url.clone()))
            .collect();
        // Never the half-written address, and nothing for the blank line.
        assert_eq!(
            urls,
            [
                Some("https://microsoft.com/devicelogin".to_owned()),
                Some("https://microsoft.com/devicelogin".to_owned()),
            ]
        );
        assert_eq!(reports[1].as_ref().unwrap().lines.len(), 3);
    }

    #[cfg(feature = "desktop")]
    #[tokio::test]
    async fn a_long_stderr_keeps_its_start_and_still_reports_its_latest_prompt() {
        let (mut writer, reader) = tokio::io::duplex(4096);
        let reading = tokio::spawn(async move {
            let mut last = None;
            let kept = read_stderr(reader, |prompt| last = prompt).await;
            (kept, last)
        });
        let noise = "n".repeat(1023) + "\n";
        for _ in 0..100 {
            writer.write_all(noise.as_bytes()).await.unwrap();
        }
        writer
            .write_all(b"Open https://microsoft.com/devicelogin and enter the code ABCD1234\n")
            .await
            .unwrap();
        drop(writer);
        let (kept, last) = reading.await.unwrap();

        assert_eq!(kept.len(), 64 * 1024);
        assert!(kept.starts_with(noise.as_bytes()));
        assert_eq!(
            last.and_then(|prompt| prompt.code).as_deref(),
            Some("ABCD1234")
        );
    }
}

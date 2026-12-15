//! The HTTP side of the cloud providers (web spec §5.11): one client, a size limit on answers,
//! and errors that name the step, the HTTP status and the cloud's own code and message, never a
//! credential or an answer body that could hold one (spec §7).

use std::fmt;
use std::future::Future;
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::StatusCode;
use url::Url;
use zeroize::Zeroizing;

use crate::error::{error_chain, sanitize_text, CoreResult, ErrorCode, IpcError};
use crate::secrets::Secret;

/// A cloud call runs while a connect waits for its first token, and that wait ends after 15 s
/// (`ConnectTimeouts::version`, `cluster/connect.rs`). A call that hangs fails after this long
/// with its own step's name. The two calls of a `roleArn` chain (the pod's credentials, then
/// STS AssumeRole) share one such deadline (`within`); an endpoint lookup gets its credentials
/// under that deadline, then calls DescribeCluster under a deadline of its own.
pub const CLOUD_TIMEOUT: Duration = Duration::from_secs(10);

/// The largest answer a step reads is an AKS kubeconfig or an EKS cluster description, a few
/// kilobytes. A bigger one is not what the step expects and is not kept in memory.
pub const ANSWER_LIMIT: usize = 1024 * 1024;

/// A cloud's message stays readable on one line of the connection log.
const MESSAGE_CHARS: usize = 300;

/// Cloud error codes are short names such as `AccessDenied` or `invalid_client`.
const CODE_CHARS: usize = 100;

pub const FORM: &str = "application/x-www-form-urlencoded";

/// The client every cloud call of the server uses.
pub fn cloud_http_client() -> CoreResult<reqwest::Client> {
    http_client(CLOUD_TIMEOUT)
}

pub fn http_client(timeout: Duration) -> CoreResult<reqwest::Client> {
    // As in tools/download.rs: reqwest takes the process's TLS provider, which must be ring.
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        // The Pod Identity agent and the metadata server are link-local and answer over plain
        // HTTP with a credential; a proxy must never see that exchange.
        .no_proxy()
        .build()
        .map_err(|error| {
            IpcError::new(
                ErrorCode::Internal,
                "The HTTP client for cloud calls could not be built.",
            )
            .with_details(error_chain(&error.without_url()))
        })
}

/// A cloud's answer. The body is wiped when dropped, since a successful one holds a credential.
pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Zeroizing<Vec<u8>>,
}

impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Answer")
            .field("status", &self.status.as_u16())
            .finish_non_exhaustive()
    }
}

/// Sends `request` and reads its answer, at most `ANSWER_LIMIT` bytes. Any status is an
/// answer; the caller reads its error body.
pub async fn send(step: &str, request: reqwest::RequestBuilder) -> CoreResult<Answer> {
    let mut response = request
        .send()
        .await
        .map_err(|error| transport_error(step, error))?;
    let status = response.status();
    let headers = response.headers().clone();
    if response
        .content_length()
        .is_some_and(|length| length > ANSWER_LIMIT as u64)
    {
        return Err(too_large(step));
    }
    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| transport_error(step, error))?
    {
        if body.len() + chunk.len() > ANSWER_LIMIT {
            return Err(too_large(step));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Answer {
        status,
        headers,
        body,
    })
}

/// `<step> answered HTTP <n> (<code>). <message>`, the code only when it looks like one and the
/// message flattened to one line of at most `MESSAGE_CHARS`.
pub fn status_error(
    step: &str,
    status: StatusCode,
    code: Option<&str>,
    message: Option<&str>,
) -> IpcError {
    let mut text = format!("{step} answered HTTP {}", status.as_u16());
    if let Some(code) = code.map(str::trim).filter(|code| is_code(code)) {
        text.push_str(&format!(" ({code})"));
    }
    text.push('.');
    if let Some(message) = message.map(one_line).filter(|message| !message.is_empty()) {
        text.push(' ');
        text.push_str(&message);
    }
    IpcError::new(error_code(status), text)
}

/// The error of a JSON answer: the first code and the first message found at the given paths.
/// A body that is not JSON gives the status alone.
pub fn json_error(
    step: &str,
    answer: &Answer,
    codes: &[&[&str]],
    messages: &[&[&str]],
) -> IpcError {
    let body = serde_json::from_slice::<serde_json::Value>(&answer.body).ok();
    let find = |paths: &[&[&str]]| -> Option<String> {
        let body = body.as_ref()?;
        paths
            .iter()
            .find_map(|path| json_text(body, path))
            .map(str::to_owned)
    };
    status_error(
        step,
        answer.status,
        find(codes).as_deref(),
        find(messages).as_deref(),
    )
}

/// The string at `path` in `body`, such as `["error", "message"]`.
pub fn json_text<'a>(body: &'a serde_json::Value, path: &[&str]) -> Option<&'a str> {
    let mut value = body;
    for key in path {
        value = value.get(key)?;
    }
    value.as_str()
}

/// A successful answer that does not hold what the step expects. Nothing of it is quoted: a
/// successful answer can hold a credential.
pub fn unreadable(step: &str) -> IpcError {
    IpcError::new(
        ErrorCode::Internal,
        format!("{step} sent an answer that could not be read."),
    )
}

/// `base` with `segments` appended to its path, each percent-encoded, `%` and `/` included.
pub fn join(base: &Url, segments: &[&str]) -> CoreResult<Url> {
    let mut url = base.clone();
    url.path_segments_mut()
        .map_err(|()| {
            IpcError::new(
                ErrorCode::Internal,
                "A cloud base address cannot take a path.",
            )
        })?
        .pop_if_empty()
        .extend(segments);
    Ok(url)
}

/// A header value that `Debug` output and HTTP/2 header tables never show.
pub fn sensitive_header(value: &Secret) -> CoreResult<HeaderValue> {
    let mut header = HeaderValue::from_str(value.expose()).map_err(|_| {
        IpcError::new(
            ErrorCode::Internal,
            "A credential is not a valid header value.",
        )
    })?;
    header.set_sensitive(true);
    Ok(header)
}

fn transport_error(step: &str, error: reqwest::Error) -> IpcError {
    let message = if error.is_timeout() {
        format!("{step} did not answer in time.")
    } else {
        format!("{step} could not be reached.")
    };
    IpcError::new(ErrorCode::Unreachable, message).with_details(error_chain(&error.without_url()))
}

fn too_large(step: &str) -> IpcError {
    IpcError::new(
        ErrorCode::Internal,
        format!("{step} sent an answer that is too large."),
    )
}

fn error_code(status: StatusCode) -> ErrorCode {
    match status.as_u16() {
        400 => ErrorCode::InvalidInput,
        401 => ErrorCode::Unauthorized,
        403 => ErrorCode::Forbidden,
        404 => ErrorCode::NotFound,
        408 | 429 | 500..=599 => ErrorCode::Unreachable,
        _ => ErrorCode::Internal,
    }
}

fn is_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= CODE_CHARS
        && code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// `text` with every run of white space and control characters made one space, then
/// sanitized as `IpcError` text is, then cut after `MESSAGE_CHARS` characters with `…`.
/// Sanitizing before the cut means a credential across the cut is removed whole, not left
/// as a piece the sanitizer no longer recognises.
fn one_line(text: &str) -> String {
    let flat = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let clean = sanitize_text(&flat);
    match clean.char_indices().nth(MESSAGE_CHARS) {
        Some((end, _)) => format!("{}…", &clean[..end]),
        None => clean,
    }
}

/// `work`, the call of `step`, cut at `deadline`: it then fails as `<step> did not answer in
/// time.` (`Unreachable`), the text of a call that ran out of its client's time. Calls given
/// one deadline share its time.
pub async fn within<T>(
    deadline: tokio::time::Instant,
    step: &str,
    work: impl Future<Output = CoreResult<T>>,
) -> CoreResult<T> {
    match tokio::time::timeout_at(deadline, work).await {
        Ok(result) => result,
        Err(_) => Err(IpcError::new(
            ErrorCode::Unreachable,
            format!("{step} did not answer in time."),
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::auth_providers::fake::FakeCloud;

    #[tokio::test]
    async fn a_request_and_its_answer_pass_whole() {
        let fake = FakeCloud::start().await;
        fake.answer(200, "text/plain", "hello");
        let client = cloud_http_client().unwrap();
        let mut url = join(&fake.base, &["a", "b"]).unwrap();
        url.query_pairs_mut().append_pair("x", "1");

        let answer = send(
            "Test step",
            client
                .post(url)
                .header("content-type", FORM)
                .body("Param1=value1"),
        )
        .await
        .unwrap();

        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(answer.body.as_slice(), b"hello");
        assert_eq!(format!("{answer:?}"), "Answer { status: 200, .. }");
        let seen = fake.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].method, "POST");
        assert_eq!(seen[0].path, "/a/b");
        assert_eq!(seen[0].query.as_deref(), Some("x=1"));
        assert_eq!(seen[0].header("content-type"), Some(FORM));
        assert_eq!(
            seen[0].form(),
            vec![("Param1".to_owned(), "value1".to_owned())]
        );
    }

    #[tokio::test]
    async fn an_answer_over_the_limit_is_refused() {
        let fake = FakeCloud::start().await;
        fake.answer(200, "application/json", vec![b'a'; ANSWER_LIMIT + 1]);
        let client = cloud_http_client().unwrap();

        let error = send("Test step", client.get(fake.base.clone()))
            .await
            .unwrap_err();

        assert_eq!(error.code, ErrorCode::Internal);
        assert_eq!(error.message, "Test step sent an answer that is too large.");
    }

    #[tokio::test]
    async fn a_step_that_does_not_answer_in_time_is_named() {
        let fake = FakeCloud::start().await;
        fake.answer_after(Duration::from_secs(5), 200, "text/plain", "late");
        let client = http_client(Duration::from_millis(200)).unwrap();

        let error = send("Test step", client.get(fake.base.clone()))
            .await
            .unwrap_err();

        assert_eq!(error.code, ErrorCode::Unreachable);
        assert_eq!(error.message, "Test step did not answer in time.");
    }

    #[test]
    fn a_status_error_names_the_step_the_status_the_code_and_the_message() {
        let error = status_error(
            "STS AssumeRole",
            StatusCode::FORBIDDEN,
            Some("AccessDenied"),
            Some(
                "User: arn:aws:sts::111122223333:assumed-role/skopos-web/skopos-web is not \
                 authorized to perform: sts:AssumeRole on resource: \
                 arn:aws:iam::444455556666:role/viewer",
            ),
        );
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.message,
            "STS AssumeRole answered HTTP 403 (AccessDenied). User: \
             arn:aws:sts::111122223333:assumed-role/skopos-web/skopos-web is not authorized to \
             perform: sts:AssumeRole on resource: arn:aws:iam::444455556666:role/viewer"
        );

        let bare = status_error(
            "STS AssumeRole",
            StatusCode::SERVICE_UNAVAILABLE,
            None,
            None,
        );
        assert_eq!(bare.code, ErrorCode::Unreachable);
        assert_eq!(bare.message, "STS AssumeRole answered HTTP 503.");
        assert_eq!(
            status_error("Test step", StatusCode::UNAUTHORIZED, None, None).code,
            ErrorCode::Unauthorized
        );
        assert_eq!(
            status_error("Test step", StatusCode::NOT_FOUND, None, None).code,
            ErrorCode::NotFound
        );
    }

    #[test]
    fn a_cloud_message_is_one_line_and_cut_and_an_odd_code_is_dropped() {
        let long = "a".repeat(400);
        let error = status_error(
            "Test step",
            StatusCode::BAD_REQUEST,
            Some("not a code <b>"),
            Some(&format!("first\r\nsecond\t{long}")),
        );
        assert_eq!(error.code, ErrorCode::InvalidInput);
        let kept: String = format!("first second {long}").chars().take(300).collect();
        assert_eq!(
            error.message,
            format!("Test step answered HTTP 400. {kept}…")
        );
    }

    #[test]
    fn a_token_across_the_cut_leaves_nothing_of_itself() {
        // 296 characters before the token, so the cut at 300 falls inside it.
        let token = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJza29wb3MifQ.c2lnbmF0dXJlLXZhbHVl";
        let message = format!("{} {token}", "a".repeat(295));
        let error = status_error("Test step", StatusCode::BAD_REQUEST, None, Some(&message));
        assert!(
            error
                .message
                .starts_with("Test step answered HTTP 400. aaa"),
            "{}",
            error.message
        );
        assert!(
            !error.message.contains("eyJ"),
            "no part of the token is left: {}",
            error.message
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_cut_at_its_deadline_names_its_step() {
        let deadline = tokio::time::Instant::now() + CLOUD_TIMEOUT;
        let error = within(
            deadline,
            "Test step",
            std::future::pending::<CoreResult<()>>(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Unreachable);
        assert_eq!(error.message, "Test step did not answer in time.");
        assert!(tokio::time::Instant::now() >= deadline);
        let later = tokio::time::Instant::now() + CLOUD_TIMEOUT;
        assert_eq!(
            within(later, "Test step", async { Ok::<_, IpcError>(7) })
                .await
                .ok(),
            Some(7),
            "a call that ends in time gives its answer"
        );
    }

    #[test]
    fn a_json_error_takes_the_first_code_and_message_found() {
        let answer = Answer {
            status: StatusCode::FORBIDDEN,
            headers: HeaderMap::new(),
            body: Zeroizing::new(
                br#"{"error":{"code":"AuthorizationFailed","message":"The client may not list credentials."}}"#
                    .to_vec(),
            ),
        };
        let error = json_error(
            "Azure Resource Manager listClusterUserCredential",
            &answer,
            &[&["error", "code"]],
            &[&["error", "message"]],
        );
        assert_eq!(
            error.message,
            "Azure Resource Manager listClusterUserCredential answered HTTP 403 \
             (AuthorizationFailed). The client may not list credentials."
        );

        let not_json = Answer {
            status: StatusCode::BAD_GATEWAY,
            headers: HeaderMap::new(),
            body: Zeroizing::new(b"<html>bad gateway</html>".to_vec()),
        };
        assert_eq!(
            json_error("Test step", &not_json, &[&["code"]], &[&["message"]]).message,
            "Test step answered HTTP 502."
        );
    }

    #[test]
    fn each_path_segment_is_percent_encoded() {
        let base = Url::parse("https://management.azure.com/").unwrap();
        let url = join(&base, &["resourceGroups", "a b", "c/d", "e%f", "grupo-ñ"]).unwrap();
        assert_eq!(
            url.as_str(),
            "https://management.azure.com/resourceGroups/a%20b/c%2Fd/e%25f/grupo-%C3%B1"
        );
    }

    #[test]
    fn a_credential_header_is_marked_sensitive() {
        let header = sensitive_header(&Secret::new("pod-identity-auth-Zx81")).unwrap();
        assert!(header.is_sensitive());
        assert_eq!(format!("{header:?}"), "Sensitive");
        let refused = sensitive_header(&Secret::new("two\nlines")).unwrap_err();
        assert_eq!(refused.message, "A credential is not a valid header value.");
    }
}

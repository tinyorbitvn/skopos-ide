//! Test doubles for the cloud providers: an HTTP server that records each request and plays
//! scripted answers, as the tests of `cloud/aws/portal.rs` and `cluster/connect.rs` do.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::response::Response;
use k8s_openapi::jiff::SignedDuration;
use url::Url;

use crate::auth_providers::env::{AwsBase, Clock, CloudEndpoints, CloudEnv, CloudIo, FileReader};
use crate::auth_providers::{BoxFuture, Timestamp};

/// One request the fake received.
#[derive(Clone, Debug)]
pub(crate) struct Seen {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    pub headers: http::HeaderMap,
    pub body: Vec<u8>,
}

impl Seen {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    /// The body read as a form.
    pub fn form(&self) -> Vec<(String, String)> {
        url::form_urlencoded::parse(&self.body)
            .into_owned()
            .collect()
    }
}

struct Scripted {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
    delay: Duration,
}

/// A cloud on `127.0.0.1` that answers requests in order with the scripted answers, and a 500
/// once they run out.
pub(crate) struct FakeCloud {
    /// `http://127.0.0.1:<port>/`.
    pub base: Url,
    seen: Arc<Mutex<Vec<Seen>>>,
    answers: Arc<Mutex<VecDeque<Scripted>>>,
}

impl FakeCloud {
    pub async fn start() -> FakeCloud {
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let answers: Arc<Mutex<VecDeque<Scripted>>> = Arc::default();
        let (recorded, scripted) = (seen.clone(), answers.clone());
        let router = axum::Router::new().fallback(move |request: Request| {
            let (recorded, scripted) = (recorded.clone(), scripted.clone());
            async move {
                let (parts, body) = request.into_parts();
                let body = axum::body::to_bytes(body, usize::MAX)
                    .await
                    .unwrap_or_default();
                recorded.lock().unwrap().push(Seen {
                    method: parts.method.to_string(),
                    path: parts.uri.path().to_owned(),
                    query: parts.uri.query().map(str::to_owned),
                    headers: parts.headers.clone(),
                    body: body.to_vec(),
                });
                let next = scripted.lock().unwrap().pop_front();
                let Some(next) = next else {
                    return Response::builder()
                        .status(500)
                        .body(Body::from("no scripted answer"))
                        .unwrap();
                };
                tokio::time::sleep(next.delay).await;
                Response::builder()
                    .status(next.status)
                    .header("content-type", next.content_type)
                    .body(Body::from(next.body))
                    .unwrap()
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        FakeCloud {
            base: Url::parse(&format!("http://{address}/")).unwrap(),
            seen,
            answers,
        }
    }

    pub fn answer(&self, status: u16, content_type: &'static str, body: impl Into<Vec<u8>>) {
        self.answer_after(Duration::ZERO, status, content_type, body);
    }

    pub fn answer_after(
        &self,
        delay: Duration,
        status: u16,
        content_type: &'static str,
        body: impl Into<Vec<u8>>,
    ) {
        self.answers.lock().unwrap().push_back(Scripted {
            status,
            content_type,
            body: body.into(),
            delay,
        });
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

/// A clock that moves only when a test moves it.
pub(crate) struct FixedClock(Mutex<Timestamp>);

impl FixedClock {
    pub fn at(time: &str) -> Arc<FixedClock> {
        Arc::new(FixedClock(Mutex::new(time.parse().unwrap())))
    }

    pub fn advance(&self, by: SignedDuration) {
        let mut now = self.0.lock().unwrap();
        *now = now.checked_add(by).unwrap();
    }
}

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        *self.0.lock().unwrap()
    }
}

/// Files in memory; a path never set reads as `NotFound`.
pub(crate) struct FakeFiles(Mutex<HashMap<PathBuf, Vec<u8>>>);

impl FakeFiles {
    pub fn new() -> Arc<FakeFiles> {
        Arc::new(FakeFiles(Mutex::new(HashMap::new())))
    }

    pub fn set(&self, path: &str, text: &str) {
        self.set_bytes(path, text.as_bytes().to_vec());
    }

    pub fn set_bytes(&self, path: &str, bytes: Vec<u8>) {
        self.0.lock().unwrap().insert(PathBuf::from(path), bytes);
    }
}

impl FileReader for FakeFiles {
    fn read<'a>(&'a self, path: &'a Path) -> BoxFuture<'a, std::io::Result<Vec<u8>>> {
        let found = self.0.lock().unwrap().get(path).cloned();
        Box::pin(async move {
            found.ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no such file"))
        })
    }
}

/// A self-signed certificate, PEM, as `catalog/source.rs` tests make one.
pub(crate) fn test_ca_pem() -> String {
    rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])
        .unwrap()
        .cert
        .pem()
}

/// The fixed time of the cloud tests.
pub(crate) const NOW: &str = "2026-12-12T10:00:00Z";
/// The pod's AWS credentials in the tests: the keys of the EKS token test of Task 3.
pub(crate) const ACCESS_KEY_ID: &str = "ASIAIOSFODNN7EXAMPLE";
pub(crate) const SECRET_ACCESS_KEY: &str = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYzEXAMPLEKEY";
pub(crate) const SESSION_TOKEN: &str =
    "IQoJb3JpZ2luX2VjEJr//////////wEaCWV1LXdlc3QtMSJHMEUCIQ+EXAMPLE=";
pub(crate) const POD_KEYS: [&str; 3] = [ACCESS_KEY_ID, SECRET_ACCESS_KEY, SESSION_TOKEN];

/// A pod environment whose every cloud address is `fake`.
pub(crate) fn cloud_env(
    fake: &FakeCloud,
    variables: &[(&str, &str)],
    files: Arc<FakeFiles>,
    clock: Arc<FixedClock>,
) -> CloudEnv {
    let io = CloudIo {
        http: crate::auth_providers::transport::cloud_http_client().unwrap(),
        files,
        clock,
    };
    let endpoints = CloudEndpoints {
        aws_sts: AwsBase::Fixed(fake.base.clone()),
        aws_eks: AwsBase::Fixed(fake.base.clone()),
        azure_authority: fake.base.clone(),
        azure_management: fake.base.clone(),
        gcp_metadata: fake.base.clone(),
        gcp_container: fake.base.clone(),
    };
    CloudEnv::new(
        variables
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
        io,
        endpoints,
    )
}

/// A successful STS answer for `action` (`AssumeRoleWithWebIdentity` or `AssumeRole`), as the
/// STS API reference shows one, with `keys` as access key ID, secret key and session token.
pub(crate) fn sts_answer(action: &str, keys: [&str; 3], expiration: &str) -> String {
    let [access_key_id, secret_access_key, session_token] = keys;
    format!(
        r#"<{action}Response xmlns="https://sts.amazonaws.com/doc/2011-06-15/">
  <{action}Result>
    <AssumedRoleUser>
      <Arn>arn:aws:sts::111122223333:assumed-role/skopos-web/skopos-web</Arn>
      <AssumedRoleId>AROA3XFRBF535PLBIFPI4:skopos-web</AssumedRoleId>
    </AssumedRoleUser>
    <Credentials>
      <AccessKeyId>{access_key_id}</AccessKeyId>
      <SecretAccessKey>{secret_access_key}</SecretAccessKey>
      <SessionToken>{session_token}</SessionToken>
      <Expiration>{expiration}</Expiration>
    </Credentials>
  </{action}Result>
  <ResponseMetadata>
    <RequestId>c6104cbe-af31-11e0-8154-cbc7ccf896c7</RequestId>
  </ResponseMetadata>
</{action}Response>"#
    )
}

pub(crate) fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

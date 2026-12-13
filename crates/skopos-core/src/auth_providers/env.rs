//! What the cloud providers take from the pod (web spec §5.11): its environment variables, its
//! projected token files, the clock, the HTTP client and the cloud base addresses. They all come
//! in through one `CloudEnv`; `CloudEnv::from_process` is the only code that reads the process.

use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use url::Url;
use zeroize::Zeroizing;

use crate::auth_providers::transport::cloud_http_client;
use crate::auth_providers::{BoxFuture, Timestamp};
use crate::error::{CoreResult, ErrorCode, IpcError};
use crate::secrets::Secret;

/// The variables a cloud identity is set up with, and the only ones `from_process` reads:
/// IAM roles for service accounts, EKS Pod Identity and Microsoft Entra Workload ID.
pub const CLOUD_VARIABLES: [&str; 8] = [
    "AWS_ROLE_ARN",
    "AWS_WEB_IDENTITY_TOKEN_FILE",
    "AWS_CONTAINER_CREDENTIALS_FULL_URI",
    "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
    "AZURE_CLIENT_ID",
    "AZURE_TENANT_ID",
    "AZURE_FEDERATED_TOKEN_FILE",
    "AZURE_AUTHORITY_HOST",
];

/// A projected service account token is a JWT of about a kilobyte. A bigger file is not a
/// token, and a wrong path must not read a large file into memory.
pub const TOKEN_FILE_LIMIT: u64 = 64 * 1024;

const AZURE_AUTHORITY: &str = "https://login.microsoftonline.com/";
const AZURE_MANAGEMENT: &str = "https://management.azure.com/";
const GCP_METADATA: &str = "http://metadata.google.internal/";
const GCP_CONTAINER: &str = "https://container.googleapis.com/";

pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

/// Reads a whole file.
pub trait FileReader: Send + Sync {
    fn read<'a>(&'a self, path: &'a Path) -> BoxFuture<'a, std::io::Result<Vec<u8>>>;
}

/// The pod's own files. Reads at most `TOKEN_FILE_LIMIT + 1` bytes, so a bigger file is seen
/// as too large without being read whole.
pub struct OsFiles;

impl FileReader for OsFiles {
    fn read<'a>(&'a self, path: &'a Path) -> BoxFuture<'a, std::io::Result<Vec<u8>>> {
        Box::pin(async move {
            use tokio::io::AsyncReadExt as _;
            let file = tokio::fs::File::open(path).await?;
            let mut bytes = Vec::new();
            file.take(TOKEN_FILE_LIMIT + 1)
                .read_to_end(&mut bytes)
                .await?;
            Ok(bytes)
        })
    }
}

/// The client, the files and the clock every cloud call uses.
#[derive(Clone)]
pub struct CloudIo {
    pub http: reqwest::Client,
    pub files: Arc<dyn FileReader>,
    pub clock: Arc<dyn Clock>,
}

impl CloudIo {
    pub fn production() -> CoreResult<CloudIo> {
        Ok(CloudIo {
            http: cloud_http_client()?,
            files: Arc::new(OsFiles),
            clock: Arc::new(SystemClock),
        })
    }

    /// The token in the file at `path`, which `variable` names, without its trailing line
    /// break. Read again on every call: the kubelet rotates projected tokens.
    pub async fn read_token_file(&self, variable: &str, path: &str) -> CoreResult<Secret> {
        let refused = |what: &str| {
            IpcError::new(
                ErrorCode::Unauthorized,
                format!("The file named by {variable} {what}."),
            )
        };
        let bytes = Zeroizing::new(
            self.files
                .read(Path::new(path))
                .await
                .map_err(|error| refused("could not be read").with_details(error.to_string()))?,
        );
        if bytes.len() as u64 > TOKEN_FILE_LIMIT {
            return Err(refused("is too large to be a token"));
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| refused("is not text"))?;
        let text = match text.strip_suffix('\n') {
            Some(line) => line.strip_suffix('\r').unwrap_or(line),
            None => text,
        };
        if text.trim().is_empty() {
            return Err(refused("is empty"));
        }
        Ok(Secret::new(text))
    }
}

/// Where an AWS service is called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AwsBase {
    /// `https://<service>.<region>.amazonaws.com/`, the commercial partition's regional
    /// endpoint (the only partition this beta supports).
    Regional,
    /// One address for every region: the fake in tests.
    Fixed(Url),
}

impl AwsBase {
    /// The base address of `service` in `region`. The caller has checked `region`.
    pub fn url(&self, service: &str, region: &str) -> CoreResult<Url> {
        match self {
            AwsBase::Regional => Url::parse(&format!("https://{service}.{region}.amazonaws.com/"))
                .map_err(|_| {
                    IpcError::new(
                        ErrorCode::InvalidInput,
                        "The AWS region does not make a valid address.",
                    )
                }),
            AwsBase::Fixed(url) => Ok(url.clone()),
        }
    }
}

/// The cloud base addresses. Production sets them from the constants above; tests point them
/// at a fake.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloudEndpoints {
    pub aws_sts: AwsBase,
    pub aws_eks: AwsBase,
    pub azure_authority: Url,
    pub azure_management: Url,
    pub gcp_metadata: Url,
    pub gcp_container: Url,
}

impl CloudEndpoints {
    pub fn production() -> CoreResult<CloudEndpoints> {
        let parse = |address: &str| {
            Url::parse(address).map_err(|_| {
                IpcError::new(
                    ErrorCode::Internal,
                    "A cloud base address is not a valid URL.",
                )
            })
        };
        Ok(CloudEndpoints {
            aws_sts: AwsBase::Regional,
            aws_eks: AwsBase::Regional,
            azure_authority: parse(AZURE_AUTHORITY)?,
            azure_management: parse(AZURE_MANAGEMENT)?,
            gcp_metadata: parse(GCP_METADATA)?,
            gcp_container: parse(GCP_CONTAINER)?,
        })
    }
}

type Shared = Arc<dyn Any + Send + Sync>;

/// Everything the cloud providers take from the pod, and the identities made from it, shared
/// by every cluster that uses them.
pub struct CloudEnv {
    variables: BTreeMap<String, String>,
    io: CloudIo,
    endpoints: CloudEndpoints,
    identities: Mutex<HashMap<String, Shared>>,
}

impl CloudEnv {
    pub fn new(
        variables: BTreeMap<String, String>,
        io: CloudIo,
        endpoints: CloudEndpoints,
    ) -> CloudEnv {
        CloudEnv {
            variables,
            io,
            endpoints,
            identities: Mutex::new(HashMap::new()),
        }
    }

    /// The value kept under `key`, or `make`'s, kept for the next caller. A failure is not
    /// kept. `make` runs under the lock and must not call `shared`.
    pub(crate) fn shared<T>(&self, key: &str, make: impl FnOnce() -> CoreResult<T>) -> CoreResult<T>
    where
        T: Clone + Send + Sync + 'static,
    {
        let mut identities = self
            .identities
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = identities
            .get(key)
            .and_then(|shared| (**shared).downcast_ref::<T>())
        {
            return Ok(found.clone());
        }
        let made = make()?;
        identities.insert(key.to_owned(), Arc::new(made.clone()));
        Ok(made)
    }

    /// The pod's own: the variables of `CLOUD_VARIABLES`, its files, the system clock, the
    /// cloud client and the production addresses. The only reader of `std::env` here.
    pub fn from_process() -> CoreResult<CloudEnv> {
        let variables = CLOUD_VARIABLES
            .iter()
            .filter_map(|name| {
                std::env::var(name)
                    .ok()
                    .map(|value| ((*name).to_owned(), value))
            })
            .collect();
        Ok(CloudEnv::new(
            variables,
            CloudIo::production()?,
            CloudEndpoints::production()?,
        ))
    }

    /// The variable's value without surrounding white space; unset when blank.
    pub fn variable(&self, name: &str) -> Option<&str> {
        self.variables
            .get(name)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
    }

    pub fn io(&self) -> &CloudIo {
        &self.io
    }

    pub fn endpoints(&self) -> &CloudEndpoints {
        &self.endpoints
    }
}

impl fmt::Debug for CloudEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudEnv")
            .field("variables", &self.variables.keys().collect::<Vec<_>>())
            .field("endpoints", &self.endpoints)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth_providers::fake::{FakeFiles, FixedClock};

    fn env_with(variables: &[(&str, &str)], files: Arc<FakeFiles>) -> CloudEnv {
        let io = CloudIo {
            http: crate::auth_providers::transport::cloud_http_client().unwrap(),
            files,
            clock: FixedClock::at("2026-12-12T10:00:00Z"),
        };
        CloudEnv::new(
            variables
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            io,
            CloudEndpoints::production().unwrap(),
        )
    }

    #[test]
    fn a_blank_variable_is_unset_and_debug_shows_names_only() {
        let env = env_with(
            &[
                ("AWS_ROLE_ARN", "arn:aws:iam::111122223333:role/skopos-web"),
                ("AWS_WEB_IDENTITY_TOKEN_FILE", " /var/run/secrets/token \n"),
                ("AZURE_CLIENT_ID", "   "),
            ],
            FakeFiles::new(),
        );
        assert_eq!(
            env.variable("AWS_ROLE_ARN"),
            Some("arn:aws:iam::111122223333:role/skopos-web")
        );
        assert_eq!(
            env.variable("AWS_WEB_IDENTITY_TOKEN_FILE"),
            Some("/var/run/secrets/token")
        );
        assert_eq!(env.variable("AZURE_CLIENT_ID"), None);
        assert_eq!(env.variable("AZURE_TENANT_ID"), None);
        let debug = format!("{env:?}");
        assert!(debug.contains("AWS_ROLE_ARN"));
        assert!(!debug.contains("111122223333"));
        assert!(!debug.contains("/var/run/secrets/token"));
    }

    #[tokio::test]
    async fn a_token_file_loses_one_trailing_line_break_and_is_read_again_each_time() {
        let files = FakeFiles::new();
        files.set("/var/run/secrets/token", "pod-web-identity-7Hq2\n");
        let env = env_with(&[], files.clone());

        let first = env
            .io()
            .read_token_file("AWS_WEB_IDENTITY_TOKEN_FILE", "/var/run/secrets/token")
            .await
            .unwrap();
        assert_eq!(first.expose(), "pod-web-identity-7Hq2");

        // The kubelet rotates a projected token; the next read sees the new one.
        files.set("/var/run/secrets/token", "pod-web-identity-8Jr3\r\n");
        let second = env
            .io()
            .read_token_file("AWS_WEB_IDENTITY_TOKEN_FILE", "/var/run/secrets/token")
            .await
            .unwrap();
        assert_eq!(second.expose(), "pod-web-identity-8Jr3");
    }

    #[tokio::test]
    async fn a_missing_empty_binary_or_large_token_file_is_refused() {
        let files = FakeFiles::new();
        files.set("/empty", "\n");
        files.set_bytes("/binary", vec![0xff, 0xfe, 0x00]);
        files.set_bytes("/large", vec![b'a'; TOKEN_FILE_LIMIT as usize + 1]);
        let env = env_with(&[], files);
        let read = |path: &'static str| {
            let io = env.io().clone();
            async move {
                io.read_token_file("AZURE_FEDERATED_TOKEN_FILE", path)
                    .await
                    .unwrap_err()
            }
        };

        let missing = read("/missing").await;
        assert_eq!(missing.code, ErrorCode::Unauthorized);
        assert_eq!(
            missing.message,
            "The file named by AZURE_FEDERATED_TOKEN_FILE could not be read."
        );
        assert_eq!(missing.details.as_deref(), Some("no such file"));
        assert_eq!(
            read("/empty").await.message,
            "The file named by AZURE_FEDERATED_TOKEN_FILE is empty."
        );
        assert_eq!(
            read("/binary").await.message,
            "The file named by AZURE_FEDERATED_TOKEN_FILE is not text."
        );
        assert_eq!(
            read("/large").await.message,
            "The file named by AZURE_FEDERATED_TOKEN_FILE is too large to be a token."
        );
    }

    #[test]
    fn production_endpoints_are_the_global_cloud_addresses() {
        let endpoints = CloudEndpoints::production().unwrap();
        assert_eq!(endpoints.aws_sts, AwsBase::Regional);
        assert_eq!(
            endpoints.aws_sts.url("sts", "eu-west-1").unwrap().as_str(),
            "https://sts.eu-west-1.amazonaws.com/"
        );
        assert_eq!(
            endpoints.aws_eks.url("eks", "us-east-2").unwrap().as_str(),
            "https://eks.us-east-2.amazonaws.com/"
        );
        assert_eq!(
            endpoints.azure_authority.as_str(),
            "https://login.microsoftonline.com/"
        );
        assert_eq!(
            endpoints.azure_management.as_str(),
            "https://management.azure.com/"
        );
        assert_eq!(
            endpoints.gcp_metadata.as_str(),
            "http://metadata.google.internal/"
        );
        assert_eq!(
            endpoints.gcp_container.as_str(),
            "https://container.googleapis.com/"
        );
        let fixed = AwsBase::Fixed(Url::parse("http://127.0.0.1:9/").unwrap());
        assert_eq!(
            fixed.url("sts", "eu-west-1").unwrap().as_str(),
            "http://127.0.0.1:9/"
        );
    }

    #[test]
    fn the_production_environment_builds_without_a_cloud_identity() {
        let env = CloudEnv::from_process().unwrap();
        assert_eq!(*env.endpoints(), CloudEndpoints::production().unwrap());
    }
}

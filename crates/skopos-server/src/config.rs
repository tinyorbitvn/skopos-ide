//! The server's configuration file (contracts section 3) and its two secret files.

use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use url::Url;

use crate::secret::SecretString;

pub const CONFIG_ENV: &str = "SKOPOS_SERVER_CONFIG";
pub const DEFAULT_CONFIG_PATH: &str = "/etc/skopos/config.yaml";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServerConfig {
    #[serde(default = "default_listen")]
    pub listen: SocketAddr,
    pub public_url: String,
    #[serde(default = "default_ui_dir")]
    pub ui_dir: PathBuf,
    pub oidc: OidcConfig,
    #[serde(default)]
    pub access: AccessConfig,
    #[serde(default)]
    pub session: SessionConfig,
    #[serde(default)]
    pub features: FeaturesConfig,
    #[serde(default)]
    pub credentials: CredentialsConfig,
    #[serde(default)]
    pub limits: LimitsConfig,
}

fn default_listen() -> SocketAddr {
    SocketAddr::from(([0, 0, 0, 0], 8080))
}

fn default_ui_dir() -> PathBuf {
    PathBuf::from("/usr/share/skopos/ui")
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OidcConfig {
    pub issuer_url: String,
    pub client_id: String,
    #[serde(default = "default_client_secret_file")]
    pub client_secret_file: PathBuf,
    #[serde(default = "default_scopes")]
    pub scopes: Vec<String>,
    #[serde(default = "default_username_claim")]
    pub username_claim: String,
    #[serde(default = "default_prefix")]
    pub username_prefix: String,
    #[serde(default = "default_groups_claim")]
    pub groups_claim: String,
    #[serde(default = "default_prefix")]
    pub groups_prefix: String,
}

fn default_client_secret_file() -> PathBuf {
    PathBuf::from("/etc/skopos/secrets/oidc-client-secret")
}

fn default_scopes() -> Vec<String> {
    vec![
        "openid".to_string(),
        "profile".to_string(),
        "email".to_string(),
    ]
}

fn default_username_claim() -> String {
    "preferred_username".to_string()
}

fn default_groups_claim() -> String {
    "groups".to_string()
}

fn default_prefix() -> String {
    "oidc:".to_string()
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct AccessConfig {
    pub sign_in_groups: Vec<String>,
    pub admin_groups: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct SessionConfig {
    pub cookie_key_file: PathBuf,
    pub idle_minutes: u32,
    pub max_hours: u32,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            cookie_key_file: PathBuf::from("/etc/skopos/secrets/cookie-key"),
            idle_minutes: 30,
            max_hours: 10,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct FeaturesConfig {
    pub node_shell: bool,
    pub secret_values: bool,
    pub service_account_kubeconfig: bool,
}

impl Default for FeaturesConfig {
    fn default() -> Self {
        Self {
            node_shell: true,
            secret_values: true,
            service_account_kubeconfig: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct CredentialsConfig {
    pub token_lifetime_hours: u32,
}

impl Default for CredentialsConfig {
    fn default() -> Self {
        Self {
            token_lifetime_hours: 24,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct LimitsConfig {
    pub clusters_per_user: u32,
    pub subscriptions_per_user: u32,
    pub sessions_per_user: u32,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            clusters_per_user: 10,
            subscriptions_per_user: 200,
            sessions_per_user: 10,
        }
    }
}

/// The two secret files' contents.
pub struct Secrets {
    pub client_secret: SecretString,
    pub cookie_key: [u8; 32],
}

impl fmt::Debug for Secrets {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Secrets { .. }")
    }
}

/// A checked configuration with its secrets.
#[derive(Debug)]
pub struct LoadedConfig {
    pub config: ServerConfig,
    /// `publicUrl`'s origin, `https://skopos.example.com`; `Origin` headers must equal it.
    pub public_origin: String,
    pub secrets: Secrets,
}

/// Why the configuration was refused. Never holds a secret file's content.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read the configuration file {path}: {reason}")]
    Read { path: String, reason: String },
    #[error("the configuration file {path} is not valid: {reason}")]
    Parse { path: String, reason: String },
    #[error("{key}: {reason}")]
    Invalid { key: &'static str, reason: String },
}

fn invalid(key: &'static str, reason: &str) -> ConfigError {
    ConfigError::Invalid {
        key,
        reason: reason.to_string(),
    }
}

impl ServerConfig {
    pub fn from_yaml(text: &str, path: &str) -> Result<Self, ConfigError> {
        serde_yaml_ng::from_str(text).map_err(|error| ConfigError::Parse {
            path: path.to_string(),
            reason: error.to_string(),
        })
    }

    /// Checks what the file format cannot, and returns `publicUrl`'s origin.
    pub fn validate(&self) -> Result<String, ConfigError> {
        let public =
            Url::parse(&self.public_url).map_err(|_| invalid("publicUrl", "is not a URL"))?;
        let loopback = matches!(public.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if public.scheme() != "https" && !(public.scheme() == "http" && loopback) {
            return Err(invalid(
                "publicUrl",
                "must be an https URL (http only for localhost)",
            ));
        }
        if !public.username().is_empty()
            || public.password().is_some()
            || public.query().is_some()
            || public.fragment().is_some()
            || public.path() != "/"
        {
            return Err(invalid(
                "publicUrl",
                "must be a scheme and a host, without path, query or user",
            ));
        }
        let issuer = Url::parse(&self.oidc.issuer_url)
            .map_err(|_| invalid("oidc.issuerUrl", "is not a URL"))?;
        if !matches!(issuer.scheme(), "https" | "http")
            || issuer.query().is_some()
            || issuer.fragment().is_some()
        {
            return Err(invalid(
                "oidc.issuerUrl",
                "must be an http or https URL without query",
            ));
        }
        if self.oidc.client_id.trim().is_empty() {
            return Err(invalid("oidc.clientId", "must not be empty"));
        }
        if self
            .oidc
            .scopes
            .iter()
            .any(|scope| scope.is_empty() || scope.contains(char::is_whitespace))
        {
            return Err(invalid("oidc.scopes", "each scope must be one word"));
        }
        if self.oidc.username_claim.is_empty() {
            return Err(invalid("oidc.usernameClaim", "must not be empty"));
        }
        if self.oidc.groups_claim.is_empty() {
            return Err(invalid("oidc.groupsClaim", "must not be empty"));
        }
        if !(1..=1440).contains(&self.session.idle_minutes) {
            return Err(invalid("session.idleMinutes", "must be between 1 and 1440"));
        }
        if !(1..=168).contains(&self.session.max_hours) {
            return Err(invalid("session.maxHours", "must be between 1 and 168"));
        }
        if !(1..=1000).contains(&self.limits.sessions_per_user) {
            return Err(invalid(
                "limits.sessionsPerUser",
                "must be between 1 and 1000",
            ));
        }
        Ok(public.origin().ascii_serialization())
    }
}

/// The content of a secret file without one final newline (`\n` or `\r\n`).
fn read_secret(path: &Path, key: &'static str) -> Result<String, ConfigError> {
    let text = std::fs::read_to_string(path).map_err(|error| ConfigError::Invalid {
        key,
        reason: format!("cannot read {}: {}", path.display(), error.kind()),
    })?;
    let value = text
        .strip_suffix('\n')
        .map(|rest| rest.strip_suffix('\r').unwrap_or(rest))
        .unwrap_or(&text);
    if value.is_empty() {
        return Err(ConfigError::Invalid {
            key,
            reason: format!("{} is empty", path.display()),
        });
    }
    Ok(value.to_string())
}

/// 64 hex characters as 32 bytes.
pub fn parse_cookie_key(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut key = [0u8; 32];
    for (index, slot) in key.iter_mut().enumerate() {
        let pair = text.get(index * 2..index * 2 + 2)?;
        *slot = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(key)
}

/// Reads, checks and completes the configuration at `path`.
pub fn load(path: &Path) -> Result<LoadedConfig, ConfigError> {
    let shown = path.display().to_string();
    let text = std::fs::read_to_string(path).map_err(|error| ConfigError::Read {
        path: shown.clone(),
        reason: error.kind().to_string(),
    })?;
    let config = ServerConfig::from_yaml(&text, &shown)?;
    let public_origin = config.validate()?;
    let client_secret = SecretString::new(read_secret(
        &config.oidc.client_secret_file,
        "oidc.clientSecretFile",
    )?);
    let key_text = read_secret(&config.session.cookie_key_file, "session.cookieKeyFile")?;
    let cookie_key = parse_cookie_key(&key_text).ok_or_else(|| {
        invalid(
            "session.cookieKeyFile",
            "must hold 64 hex characters (32 bytes)",
        )
    })?;
    Ok(LoadedConfig {
        config,
        public_origin,
        secrets: Secrets {
            client_secret,
            cookie_key,
        },
    })
}

/// `load` on `SKOPOS_SERVER_CONFIG`, or on `/etc/skopos/config.yaml` when it is unset.
pub fn load_from_env() -> Result<LoadedConfig, ConfigError> {
    let path = std::env::var_os(CONFIG_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_CONFIG_PATH));
    load(&path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTRACT_EXAMPLE: &str = r#"listen: 0.0.0.0:8080
publicUrl: https://skopos.example.com          # required
uiDir: /usr/share/skopos/ui
oidc:
  issuerUrl: https://keycloak.example.com/realms/main   # required
  clientId: skopos-web                                   # required
  clientSecretFile: /etc/skopos/secrets/oidc-client-secret
  scopes: [openid, profile, email]
  usernameClaim: preferred_username
  usernamePrefix: "oidc:"
  groupsClaim: groups
  groupsPrefix: "oidc:"
access:
  signInGroups: []
  adminGroups: []
session:
  cookieKeyFile: /etc/skopos/secrets/cookie-key
  idleMinutes: 30
  maxHours: 10
features:
  nodeShell: true
  secretValues: true
  serviceAccountKubeconfig: false
credentials:
  tokenLifetimeHours: 24
limits:
  clustersPerUser: 10
  subscriptionsPerUser: 200
  sessionsPerUser: 10
"#;

    const MINIMAL: &str = "publicUrl: https://skopos.example.com\noidc:\n  issuerUrl: https://idp.example.com\n  clientId: skopos-web\n";

    #[test]
    fn the_contract_example_parses_and_equals_the_defaults() {
        let full = ServerConfig::from_yaml(CONTRACT_EXAMPLE, "config.yaml").expect("parses");
        let minimal = ServerConfig::from_yaml(MINIMAL, "config.yaml").expect("parses");
        assert_eq!(full.listen, minimal.listen);
        assert_eq!(full.listen.to_string(), "0.0.0.0:8080");
        assert_eq!(full.ui_dir, minimal.ui_dir);
        assert_eq!(
            full.oidc.client_secret_file,
            minimal.oidc.client_secret_file
        );
        assert_eq!(full.oidc.scopes, minimal.oidc.scopes);
        assert_eq!(minimal.oidc.username_claim, "preferred_username");
        assert_eq!(minimal.oidc.username_prefix, "oidc:");
        assert_eq!(minimal.oidc.groups_claim, "groups");
        assert_eq!(minimal.oidc.groups_prefix, "oidc:");
        assert!(minimal.access.sign_in_groups.is_empty() && minimal.access.admin_groups.is_empty());
        assert_eq!(
            minimal.session.cookie_key_file,
            PathBuf::from("/etc/skopos/secrets/cookie-key")
        );
        assert_eq!(
            (minimal.session.idle_minutes, minimal.session.max_hours),
            (30, 10)
        );
        assert!(minimal.features.node_shell && minimal.features.secret_values);
        assert!(!minimal.features.service_account_kubeconfig);
        assert_eq!(minimal.credentials.token_lifetime_hours, 24);
        assert_eq!(
            (
                minimal.limits.clusters_per_user,
                minimal.limits.subscriptions_per_user,
                minimal.limits.sessions_per_user
            ),
            (10, 200, 10)
        );
        assert_eq!(
            full.validate().expect("valid"),
            "https://skopos.example.com"
        );
    }

    #[test]
    fn unknown_and_missing_keys_are_refused() {
        let unknown_top = format!("{MINIMAL}colour: blue\n");
        assert!(ServerConfig::from_yaml(&unknown_top, "c").is_err());
        let unknown_nested = format!("{MINIMAL}session:\n  idleMinute: 5\n");
        assert!(ServerConfig::from_yaml(&unknown_nested, "c").is_err());
        let no_public_url = "oidc:\n  issuerUrl: https://idp.example.com\n  clientId: skopos-web\n";
        assert!(ServerConfig::from_yaml(no_public_url, "c").is_err());
        let no_client_id =
            "publicUrl: https://skopos.example.com\noidc:\n  issuerUrl: https://idp.example.com\n";
        assert!(ServerConfig::from_yaml(no_client_id, "c").is_err());
    }

    fn validated(yaml: &str) -> Result<String, ConfigError> {
        ServerConfig::from_yaml(yaml, "c")
            .expect("parses")
            .validate()
    }

    #[test]
    fn public_url_and_limits_are_checked() {
        let http = MINIMAL.replace("https://skopos.example.com", "http://skopos.example.com");
        assert!(validated(&http).is_err());
        let local = MINIMAL.replace("https://skopos.example.com", "http://localhost:8080");
        assert_eq!(validated(&local).expect("valid"), "http://localhost:8080");
        let with_path = MINIMAL.replace(
            "https://skopos.example.com",
            "https://skopos.example.com/app",
        );
        assert!(validated(&with_path).is_err());
        let fake_issuer = MINIMAL.replace("https://idp.example.com", "http://127.0.0.1:5556");
        assert!(validated(&fake_issuer).is_ok());
        let idle_zero = format!("{MINIMAL}session:\n  idleMinutes: 0\n");
        assert!(validated(&idle_zero).is_err());
        let too_many = format!("{MINIMAL}limits:\n  sessionsPerUser: 0\n");
        assert!(validated(&too_many).is_err());
    }

    #[test]
    fn cookie_keys_are_64_hex_characters() {
        let key = parse_cookie_key(&"ab".repeat(32)).expect("key");
        assert_eq!(key, [0xab; 32]);
        assert!(parse_cookie_key(&"ab".repeat(31)).is_none());
        assert!(parse_cookie_key(&"zz".repeat(32)).is_none());
    }

    fn write_config(dir: &Path, secret: &str, key: &str) -> PathBuf {
        let secret_path = dir.join("secret");
        let key_path = dir.join("key");
        std::fs::write(&secret_path, secret).expect("write");
        std::fs::write(&key_path, key).expect("write");
        let yaml = format!(
            "{MINIMAL}  clientSecretFile: '{}'\nsession:\n  cookieKeyFile: '{}'\n",
            secret_path.display(),
            key_path.display()
        );
        let path = dir.join("config.yaml");
        std::fs::write(&path, yaml).expect("write");
        path
    }

    #[test]
    fn secret_files_load_with_or_without_a_final_newline() {
        let dir = tempfile::tempdir().expect("temp dir");
        let key = "0f".repeat(32);
        let path = write_config(dir.path(), "s3cret-value\n", &format!("{key}\r\n"));
        let loaded = load(&path).expect("loads");
        assert_eq!(loaded.secrets.client_secret.expose(), "s3cret-value");
        assert_eq!(loaded.secrets.cookie_key, [0x0f; 32]);
        assert_eq!(loaded.public_origin, "https://skopos.example.com");
        let path = write_config(dir.path(), "s3cret-value", &key);
        assert!(load(&path).is_ok());
    }

    #[test]
    fn errors_never_quote_a_secret_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = write_config(dir.path(), "s3cret-value", "not-a-key-but-secret-text");
        let message = load(&path).expect_err("refused").to_string();
        assert!(message.contains("session.cookieKeyFile"), "{message}");
        assert!(!message.contains("not-a-key-but-secret-text"), "{message}");
        assert!(!message.contains("s3cret-value"), "{message}");
        let path = write_config(dir.path(), "\n", &"0f".repeat(32));
        let message = load(&path).expect_err("refused").to_string();
        assert!(message.contains("oidc.clientSecretFile"), "{message}");
    }
}

//! A cluster's terminal variables (cluster tools spec §6): the checks on their names and
//! values, and the keychain accounts of the secret ones. No value is ever logged or put in an
//! error.

use std::sync::Arc;

use dashmap::DashMap;
use serde::Deserialize;

use crate::app_core::AppCore;
use crate::error::{CoreResult, ErrorCode, IpcError};
use crate::kubeconfig::ClusterId;
use crate::prefs::TerminalEnvVar;
use crate::secrets::{Secret, SecretStore};
use crate::tunnels::secrets::keychain_reason;

pub const MAX_VARS: usize = 64;
pub const MAX_NAME_BYTES: usize = 128;
pub const MAX_PLAIN_BYTES: usize = 32 * 1024;
/// At most 2048 bytes as UTF-16, under Windows Credential Manager's 2560-byte cap.
pub const MAX_SECRET_BYTES: usize = 1024;

const NAME_ERROR: &str = "Use letters, digits and _, not starting with a digit";

fn refused(message: &str, details: String) -> IpcError {
    IpcError::new(ErrorCode::InvalidInput, message).with_details(details)
}

/// Why `name` cannot be used, or `None`.
fn name_problem(name: &str) -> Option<&'static str> {
    let mut bytes = name.bytes();
    let first_ok = bytes
        .next()
        .is_some_and(|b| b == b'_' || b.is_ascii_alphabetic());
    if !first_ok || !bytes.all(|b| b == b'_' || b.is_ascii_alphanumeric()) {
        return Some(NAME_ERROR);
    }
    if name.len() > MAX_NAME_BYTES {
        return Some("A name can be at most 128 characters");
    }
    let upper = name.to_ascii_uppercase();
    if upper == "PATH" {
        return Some("PATH is set by the app");
    }
    if upper == "KUBECONFIG" {
        return Some("KUBECONFIG is set by the app");
    }
    if upper.starts_with("SKOPOS_") {
        return Some("SKOPOS_ names are reserved");
    }
    None
}

pub fn check_secret_value(value: &str) -> Result<(), String> {
    if value.contains('\0') {
        return Err("A value cannot contain a NUL character".into());
    }
    if value.len() > MAX_SECRET_BYTES {
        return Err("A secret value can be at most 1024 bytes".into());
    }
    Ok(())
}

/// The variables to save: names trimmed and checked, plain values checked, secret values
/// blanked. `InvalidInput` names the field in `details` (`terminalEnv.<index>.name|value`).
pub fn normalized(vars: Vec<TerminalEnvVar>) -> CoreResult<Vec<TerminalEnvVar>> {
    if vars.len() > MAX_VARS {
        return Err(refused(
            "A cluster can have at most 64 variables",
            "terminalEnv".into(),
        ));
    }
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::with_capacity(vars.len());
    for (index, var) in vars.into_iter().enumerate() {
        let name = var.name.trim().to_owned();
        if let Some(problem) = name_problem(&name) {
            return Err(refused(problem, format!("terminalEnv.{index}.name")));
        }
        let folded = name.to_ascii_uppercase();
        if seen.contains(&folded) {
            return Err(refused(
                "Another variable has this name",
                format!("terminalEnv.{index}.name"),
            ));
        }
        seen.push(folded);
        let value = if var.secret {
            String::new()
        } else {
            if var.value.contains('\0') {
                return Err(refused(
                    "A value cannot contain a NUL character",
                    format!("terminalEnv.{index}.value"),
                ));
            }
            if var.value.len() > MAX_PLAIN_BYTES {
                return Err(refused(
                    "A value can be at most 32 KiB",
                    format!("terminalEnv.{index}.value"),
                ));
            }
            var.value
        };
        out.push(TerminalEnvVar {
            name,
            value,
            secret: var.secret,
        });
    }
    Ok(out)
}

pub fn secret_names(vars: &[TerminalEnvVar]) -> Vec<String> {
    vars.iter()
        .filter(|var| var.secret)
        .map(|var| var.name.clone())
        .collect()
}

/// The keychain account of a secret variable in the `SkoposIDE terminal env` service. The name
/// is upper-cased: names are unique without case, and Windows compares targets without case.
pub fn account(cluster: &str, name: &str) -> String {
    format!("{cluster}:{}", name.to_ascii_uppercase())
}

/// A typed secret value from the settings page. `value` never shows in `Debug`.
#[derive(Debug, Deserialize)]
pub struct TerminalEnvSecret {
    pub name: String,
    pub value: Secret,
}

/// The `SkoposIDE terminal env` keychain service and the values read from it this session.
pub(crate) struct EnvSecrets {
    store: Arc<dyn SecretStore>,
    read: DashMap<String, Secret>,
}

fn env_keychain_error(error: &IpcError) -> IpcError {
    IpcError::new(
        error.code,
        format!(
            "The system keychain is not available ({}). Clear Secret to keep the value in the settings file instead.",
            keychain_reason(&error.message)
        ),
    )
}

impl EnvSecrets {
    pub(crate) fn new(store: Arc<dyn SecretStore>) -> EnvSecrets {
        EnvSecrets {
            store,
            read: DashMap::new(),
        }
    }

    /// Blocks.
    pub(crate) fn get(&self, account: &str) -> CoreResult<Option<Secret>> {
        if let Some(secret) = self.read.get(account) {
            return Ok(Some(secret.clone()));
        }
        let secret = self
            .store
            .get(&account.to_owned())
            .map_err(|e| env_keychain_error(&e))?;
        if let Some(secret) = &secret {
            self.read.insert(account.to_owned(), secret.clone());
        }
        Ok(secret)
    }

    /// Blocks.
    pub(crate) fn set(&self, account: &str, secret: Secret) -> CoreResult<()> {
        self.store
            .set(&account.to_owned(), &secret)
            .map_err(|e| env_keychain_error(&e))?;
        self.read.insert(account.to_owned(), secret);
        Ok(())
    }

    /// Forgets the value. A store that cannot delete it only logs the account, by name.
    pub(crate) fn delete(&self, account: &str) {
        self.read.remove(account);
        if let Err(error) = self.store.delete(&account.to_owned()) {
            tracing::warn!(
                "the terminal variable {account} could not be deleted from the keychain: {}",
                error.message
            );
        }
    }
}

impl AppCore {
    /// The secret variables of the cluster that have a value in the keychain. Names only.
    /// Blocks.
    pub fn terminal_env_secrets_saved(&self, id: &ClusterId) -> CoreResult<Vec<String>> {
        let names = secret_names(&self.cluster_settings_get(id).terminal_env);
        let mut saved = Vec::new();
        for name in names {
            if self.env_secrets().get(&account(id, &name))?.is_some() {
                saved.push(name);
            }
        }
        Ok(saved)
    }

    /// Saves typed secret values, before the settings that declare them are saved (spec
    /// §6.2). `env` is the list about to be saved: each value must name a secret variable in
    /// it. Blocks.
    pub fn terminal_env_secrets_set(
        &self,
        id: &ClusterId,
        env: Vec<TerminalEnvVar>,
        values: Vec<TerminalEnvSecret>,
    ) -> CoreResult<()> {
        let env = normalized(env)?;
        let secrets = secret_names(&env);
        for value in &values {
            if !secrets.contains(&value.name) {
                return Err(IpcError::new(
                    ErrorCode::InvalidInput,
                    format!("{} is not a secret variable of this cluster", value.name),
                ));
            }
            check_secret_value(value.value.expose())
                .map_err(|message| IpcError::new(ErrorCode::InvalidInput, message))?;
        }
        for value in values {
            self.env_secrets()
                .set(&account(id, &value.name), value.value)?;
        }
        Ok(())
    }

    /// The values of the cluster's secret variables, for the person's own terminal, and a note
    /// for each one that cannot be read. Blocks.
    #[allow(dead_code)] // Read by the local terminal in Task 7.
    pub(crate) fn terminal_env_secret_values(
        &self,
        id: &ClusterId,
        vars: &[TerminalEnvVar],
    ) -> (Vec<(String, String)>, Vec<String>) {
        let mut values = Vec::new();
        let mut notes = Vec::new();
        for var in vars.iter().filter(|var| var.secret) {
            match self.env_secrets().get(&account(id, &var.name)) {
                Ok(Some(secret)) => values.push((var.name.clone(), secret.expose().to_owned())),
                Ok(None) => notes.push(format!("{} is not set: no value is saved.", var.name)),
                Err(error) => notes.push(format!("{} is not set: {}", var.name, error.message)),
            }
        }
        (values, notes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    fn var(name: &str, value: &str, secret: bool) -> TerminalEnvVar {
        TerminalEnvVar {
            name: name.into(),
            value: value.into(),
            secret,
        }
    }

    fn refused(vars: Vec<TerminalEnvVar>) -> (String, Option<String>) {
        let error = normalized(vars).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        (error.message, error.details)
    }

    #[test]
    fn names_are_checked_trimmed_and_unique_without_case() {
        let vars = normalized(vec![
            var(" AWS_PROFILE ", "prod", false),
            var("_x1", "", false),
        ])
        .unwrap();
        assert_eq!(vars[0].name, "AWS_PROFILE");
        assert_eq!(
            refused(vec![var("1ABC", "x", false)]),
            (
                "Use letters, digits and _, not starting with a digit".into(),
                Some("terminalEnv.0.name".into())
            )
        );
        assert_eq!(
            refused(vec![var("A-B", "x", false)]).0,
            "Use letters, digits and _, not starting with a digit"
        );
        assert_eq!(
            refused(vec![var("aws", "1", false), var("AWS", "2", false)]),
            (
                "Another variable has this name".into(),
                Some("terminalEnv.1.name".into())
            )
        );
    }

    #[test]
    fn reserved_names_are_refused_in_any_case() {
        assert_eq!(
            refused(vec![var("Path", "x", false)]).0,
            "PATH is set by the app"
        );
        assert_eq!(
            refused(vec![var("KUBECONFIG", "x", false)]).0,
            "KUBECONFIG is set by the app"
        );
        assert_eq!(
            refused(vec![var("skopos_agent_token", "x", false)]).0,
            "SKOPOS_ names are reserved"
        );
        assert!(normalized(vec![var("TERM", "xterm", false)]).is_ok());
    }

    #[test]
    fn values_have_limits_and_secret_values_are_blanked() {
        assert_eq!(
            refused(vec![var("A", "x\0y", false)]),
            (
                "A value cannot contain a NUL character".into(),
                Some("terminalEnv.0.value".into())
            )
        );
        assert_eq!(
            refused(vec![var("A", &"x".repeat(MAX_PLAIN_BYTES + 1), false)]).0,
            "A value can be at most 32 KiB"
        );
        let vars = normalized(vec![var("VAULT_TOKEN", "leak", true)]).unwrap();
        assert_eq!(vars[0].value, "");
        assert_eq!(check_secret_value(&"é".repeat(512)), Ok(()));
        assert_eq!(
            check_secret_value(&"é".repeat(513)),
            Err("A secret value can be at most 1024 bytes".into())
        );
    }

    #[test]
    fn at_most_64_variables() {
        let many: Vec<_> = (0..=MAX_VARS)
            .map(|i| var(&format!("V{i}"), "", false))
            .collect();
        assert_eq!(
            refused(many),
            (
                "A cluster can have at most 64 variables".into(),
                Some("terminalEnv".into())
            )
        );
    }

    #[test]
    fn an_old_settings_file_loads_with_no_variables() {
        let settings: crate::prefs::ClusterSettings =
            serde_json::from_str(r#"{"displayName":"prod"}"#).unwrap();
        assert!(settings.terminal_env.is_empty());
    }

    #[test]
    fn secret_names_and_accounts() {
        let vars = vec![var("A", "1", false), var("B", "", true)];
        assert_eq!(secret_names(&vars), ["B"]);
        assert_eq!(account("c1", "B"), "c1:B");
        // One account per name whatever its case: Windows compares targets without case.
        assert_eq!(account("c1", "vault_token"), "c1:VAULT_TOKEN");
    }
}

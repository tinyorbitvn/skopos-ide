//! Secret terminal variables (cluster tools spec §6.2): values in the keychain store, never in
//! the settings file, entries deleted with their variable.

use std::sync::Arc;

use skopos_core::app_core::AppCore;
use skopos_core::error::{CoreResult, ErrorCode};
use skopos_core::kubeconfig::ClusterId;
use skopos_core::paths::AppPaths;
use skopos_core::prefs::{ClusterSettings, TerminalEnvVar};
use skopos_core::secrets::{keychain_unavailable, MemorySecretStore, Secret, SecretStore};
use skopos_core::terminal_env::TerminalEnvSecret;
use tempfile::TempDir;

struct Refusing;

impl SecretStore for Refusing {
    fn get(&self, _: &ClusterId) -> CoreResult<Option<Secret>> {
        Err(keychain_unavailable("no Secret Service"))
    }
    fn set(&self, _: &ClusterId, _: &Secret) -> CoreResult<()> {
        Err(keychain_unavailable("no Secret Service"))
    }
    fn delete(&self, _: &ClusterId) -> CoreResult<()> {
        Ok(())
    }
}

async fn start(root: &TempDir, env_secrets: Arc<dyn SecretStore>) -> AppCore {
    let paths = AppPaths::under(&root.path().join("app"), &root.path().join("home"));
    AppCore::start_with_all_secret_stores(
        paths,
        None,
        Arc::new(MemorySecretStore::default()),
        Arc::new(MemorySecretStore::default()),
        env_secrets,
    )
    .await
    .unwrap()
}

fn var(name: &str, value: &str, secret: bool) -> TerminalEnvVar {
    TerminalEnvVar {
        name: name.into(),
        value: value.into(),
        secret,
    }
}

fn typed(name: &str, value: &str) -> TerminalEnvSecret {
    TerminalEnvSecret {
        name: name.into(),
        value: Secret::new(value),
    }
}

fn save(core: &AppCore, id: &str, env: Vec<TerminalEnvVar>) {
    let settings = ClusterSettings {
        terminal_env: env,
        ..core.cluster_settings_get(&id.to_owned())
    };
    core.cluster_settings_set(&id.to_owned(), settings).unwrap();
}

/// Every file under `dir`, read as text.
fn all_text(dir: &std::path::Path) -> String {
    let mut text = String::new();
    for entry in walk(dir) {
        text.push_str(&String::from_utf8_lossy(
            &std::fs::read(entry).unwrap_or_default(),
        ));
    }
    text
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for item in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = item.path();
        if path.is_dir() {
            files.extend(walk(&path))
        } else {
            files.push(path)
        }
    }
    files
}

#[tokio::test]
async fn secret_values_never_reach_the_settings_file() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(MemorySecretStore::default());
    let core = start(&root, store.clone()).await;
    let env = vec![
        var("AWS_PROFILE", "prod", false),
        var("VAULT_TOKEN", "", true),
    ];

    core.terminal_env_secrets_set(
        &"c1".into(),
        env.clone(),
        vec![typed("VAULT_TOKEN", "s3cret-value")],
    )
    .unwrap();
    // A webview that sends the value anyway: core blanks it.
    save(
        &core,
        "c1",
        vec![
            var("AWS_PROFILE", "prod", false),
            var("VAULT_TOKEN", "leaked-value", true),
        ],
    );

    let saved = store.get(&"c1:VAULT_TOKEN".to_owned()).unwrap().unwrap();
    assert_eq!(saved.expose(), "s3cret-value");
    assert_eq!(
        core.terminal_env_secrets_saved(&"c1".into()).unwrap(),
        ["VAULT_TOKEN"]
    );
    assert_eq!(
        core.cluster_settings_get(&"c1".into()).terminal_env[1].value,
        ""
    );
    core.shutdown().await;
    let files = all_text(&root.path().join("app"));
    assert!(!files.contains("s3cret-value") && !files.contains("leaked-value"));
}

#[tokio::test]
async fn a_value_for_a_variable_that_is_not_secret_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let core = start(&root, Arc::new(MemorySecretStore::default())).await;
    let error = core
        .terminal_env_secrets_set(
            &"c1".into(),
            vec![var("AWS_PROFILE", "", false)],
            vec![typed("AWS_PROFILE", "x")],
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "AWS_PROFILE is not a secret variable of this cluster"
    );
    core.shutdown().await;
}

#[tokio::test]
async fn renaming_or_unmarking_a_secret_deletes_its_entry() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(MemorySecretStore::default());
    let core = start(&root, store.clone()).await;
    let env = vec![var("ONE", "", true), var("TWO", "", true)];
    core.terminal_env_secrets_set(
        &"c1".into(),
        env.clone(),
        vec![typed("ONE", "1"), typed("TWO", "2")],
    )
    .unwrap();
    save(&core, "c1", env);

    save(
        &core,
        "c1",
        vec![var("ONE_RENAMED", "", true), var("TWO", "plain now", false)],
    );

    assert!(store.get(&"c1:ONE".to_owned()).unwrap().is_none());
    assert!(store.get(&"c1:TWO".to_owned()).unwrap().is_none());
    assert!(core
        .terminal_env_secrets_saved(&"c1".into())
        .unwrap()
        .is_empty());

    // A case-only rename is the same entry, and keeps its value.
    let env = vec![var("token", "", true)];
    core.terminal_env_secrets_set(&"c1".into(), env.clone(), vec![typed("token", "kept")])
        .unwrap();
    save(&core, "c1", env);
    save(&core, "c1", vec![var("TOKEN", "", true)]);
    assert_eq!(
        store.get(&"c1:TOKEN".to_owned()).unwrap().unwrap().expose(),
        "kept"
    );
    core.shutdown().await;
}

#[tokio::test]
async fn a_keychain_that_refuses_gives_advice_for_variables() {
    let root = tempfile::tempdir().unwrap();
    let core = start(&root, Arc::new(Refusing)).await;
    let error = core
        .terminal_env_secrets_set(
            &"c1".into(),
            vec![var("TOKEN", "", true)],
            vec![typed("TOKEN", "hunter2")],
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unreachable);
    assert_eq!(
        error.message,
        "The system keychain is not available (no Secret Service). Clear Secret to keep the value in the settings file instead."
    );
    core.shutdown().await;
}

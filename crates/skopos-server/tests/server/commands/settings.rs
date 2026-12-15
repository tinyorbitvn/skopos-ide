//! Tests of the `settings` commands (see `src/commands/settings.rs`).

use std::path::Path;

use serde_json::{json, Value};
use skopos_core::kubeconfig::SyncSource;
use skopos_core::metrics::{MetricsProviderSetting, RemoteAuth};
use skopos_core::prefs::{
    ClusterAgentSettings, ClusterSettings, ClusterTools, Prefs, TerminalEnvVar, ToolChoice,
};

use super::cluster::{alpha_connected, audit_lines, call_ok, TAB};
use crate::support::Setup;

/// `name` under `dir`, as the text a page sends: absolute on every platform.
fn under(dir: &Path, name: &str) -> String {
    dir.join(name).display().to_string()
}

/// Settings a person might choose, most of which the web resets. CA paths have a test of
/// their own (`a_remote_metrics_path_gives_the_same_answer_whatever_is_at_it`).
fn chosen_settings(dir: &Path) -> ClusterSettings {
    ClusterSettings {
        display_name: Some("Production".to_owned()),
        default_namespace: Some("shop".to_owned()),
        accessible_namespaces: vec!["shop".to_owned()],
        terminal_cwd: Some(under(dir, "srv")),
        tunnel: Some("bastion".to_owned()),
        node_shell_image: Some("busybox:1.37".to_owned()),
        metrics_provider: MetricsProviderSetting::Remote {
            url: "https://mimir.example.com/prometheus".to_owned(),
            tenant: None,
            matcher: None,
            auth: RemoteAuth::Anonymous,
            ca_path: None,
        },
        agent: ClusterAgentSettings {
            namespaces: Some(vec!["shop".to_owned()]),
            ..ClusterAgentSettings::default()
        },
        tools: ClusterTools {
            kubectl: ToolChoice::Path {
                path: under(dir, "kubectl"),
            },
            helm: ToolChoice::Default,
        },
        terminal_env: vec![TerminalEnvVar {
            name: "AWS_PROFILE".to_owned(),
            value: "prod".to_owned(),
            secret: false,
        }],
        ..ClusterSettings::default()
    }
}

fn chosen_prefs(dir: &Path) -> Prefs {
    Prefs {
        sync_sources: vec![SyncSource::File(under(dir, "admin.conf"))],
        terminal_shell: Some(under(dir, "zsh")),
        helm_path: Some(under(dir, "helm")),
        kubectl_path: Some(under(dir, "kubectl")),
        ssh_path: Some(under(dir, "ssh")),
        http_proxy: Some("http://169.254.169.254:80".to_owned()),
        update_check: false,
        ..Prefs::default()
    }
}

#[tokio::test]
async fn settings_set_through_the_commands_lose_what_the_web_resets() {
    let (server, _kube, alice, _record, _socket) = alpha_connected(Setup::new()).await;
    // The paths are made under a folder of the test's own; nothing is written there.
    let dir = tempfile::tempdir().expect("a temporary folder");

    let mut settings = serde_json::to_value(chosen_settings(dir.path())).expect("settings JSON");
    // `proxyUrl` is never serialized, but a page could still send it.
    settings["proxyUrl"] = json!("http://10.0.0.1:3128");
    let body = json!({ "id": "alpha", "settings": settings });
    assert_eq!(
        call_ok(&server, &alice, "cluster_settings_set", body).await,
        Value::Null
    );
    let kept: ClusterSettings = serde_json::from_value(
        call_ok(
            &server,
            &alice,
            "cluster_settings_get",
            json!({ "id": "alpha" }),
        )
        .await,
    )
    .expect("cluster settings");
    assert_eq!(
        kept,
        ClusterSettings {
            display_name: Some("Production".to_owned()),
            default_namespace: Some("shop".to_owned()),
            accessible_namespaces: vec!["shop".to_owned()],
            node_shell_image: Some("busybox:1.37".to_owned()),
            ..ClusterSettings::default()
        }
    );
    let core = server.running_core("alice").expect("alice's core runs");
    assert_eq!(
        core.cluster_settings_get(&"alpha".to_string()).proxy_url,
        None
    );

    let body = json!({
        "prefs": serde_json::to_value(chosen_prefs(dir.path())).expect("prefs JSON"),
    });
    assert_eq!(
        call_ok(&server, &alice, "prefs_set", body).await,
        Value::Null
    );
    let kept: Prefs =
        serde_json::from_value(call_ok(&server, &alice, "prefs_get", json!({})).await)
            .expect("preferences");
    assert_eq!(
        kept,
        Prefs {
            update_check: false,
            ..Prefs::default()
        }
    );
    assert!(
        audit_lines(&server, "command")
            .iter()
            .all(|line| line["command"] == json!("cluster_connect")),
        "a settings change writes no audit line"
    );
}

#[tokio::test]
async fn the_hotbar_shows_only_the_callers_clusters() {
    let (server, _kube, alice, _record, _socket) = alpha_connected(Setup::new()).await;
    assert_eq!(
        call_ok(
            &server,
            &alice,
            "hotbar_set",
            json!({ "ids": ["alpha", "beta"] })
        )
        .await,
        Value::Null
    );
    assert_eq!(
        call_ok(&server, &alice, "hotbar_get", json!({})).await,
        json!(["alpha"])
    );
}

#[tokio::test]
async fn secret_values_never_come_back_in_an_answer_an_error_or_a_line() {
    let (server, _kube, alice, _record, _socket) = alpha_connected(Setup::new()).await;
    let mut bodies = Vec::new();

    // A secret terminal variable: the web keeps no terminal variable at all.
    let secret = json!({ "id": "alpha", "settings": { "terminalEnv": [
        { "name": "API_TOKEN", "value": "hunter2-secret", "secret": true },
    ] } });
    let saved = server
        .call(&alice, TAB, "cluster_settings_set", &secret.to_string())
        .await;
    assert_eq!(saved.json(), json!({ "ok": null }), "{}", saved.body);
    let read = server
        .call(&alice, TAB, "cluster_settings_get", r#"{"id":"alpha"}"#)
        .await;
    assert_eq!(read.json()["ok"]["terminalEnv"], json!([]), "{}", read.body);
    bodies.extend([saved.body, read.body]);

    // A bad name is reset with the other variables before anything checks it (Task 3), so
    // its value does not come back in a refusal either.
    let bad = json!({ "id": "alpha", "settings": { "terminalEnv": [
        { "name": "1BAD", "value": "hunter2-plain", "secret": false },
    ] } });
    let dropped = server
        .call(&alice, TAB, "cluster_settings_set", &bad.to_string())
        .await;
    assert_eq!(dropped.json(), json!({ "ok": null }), "{}", dropped.body);
    bodies.push(dropped.body);

    // A proxy address with a password is reset before anything checks it (Task 3).
    let proxy = json!({ "prefs": { "httpProxy": "ftp://user:hunter2-proxy@proxy.example" } });
    let reset = server
        .call(&alice, TAB, "prefs_set", &proxy.to_string())
        .await;
    assert_eq!(reset.json(), json!({ "ok": null }), "{}", reset.body);
    let read = server.call(&alice, TAB, "prefs_get", "{}").await;
    assert_eq!(read.json()["ok"]["httpProxy"], Value::Null, "{}", read.body);
    bodies.extend([reset.body, read.body]);

    // A setting the web keeps is still checked, and its refusal does not repeat the value.
    let tenant = json!({ "id": "alpha", "settings": { "metricsProvider": {
        "kind": "prometheus", "namespace": "monitoring", "service": "prometheus",
        "port": 9090, "tenant": "hunter2 tenant"
    } } });
    let refused = server
        .call(&alice, TAB, "cluster_settings_set", &tenant.to_string())
        .await;
    assert_eq!(
        refused.json()["error"]["code"],
        json!("InvalidInput"),
        "{}",
        refused.body
    );
    bodies.push(refused.body);

    let lines = server.audit.lines();
    for text in bodies.iter().chain(lines.iter()) {
        assert!(
            !text.contains("hunter2"),
            "a secret value came back: {text}"
        );
    }
}

/// The web never reads a file a `remote` metrics setting names (Task 3): an existing PEM
/// file, a file that is not PEM, a folder and a missing path, each as the CA file and as the
/// client certificate and key, give the same answer, and the saved provider is `auto` each
/// time.
#[tokio::test]
async fn a_remote_metrics_path_gives_the_same_answer_whatever_is_at_it() {
    let (server, _kube, alice, _record, _socket) = alpha_connected(Setup::new()).await;
    let files = tempfile::tempdir().expect("a temporary folder");
    let pem = files.path().join("ca.pem");
    std::fs::write(
        &pem,
        "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
    )
    .expect("ca.pem");
    let not_pem = files.path().join("notes.txt");
    std::fs::write(&not_pem, "not a certificate\n").expect("notes.txt");
    let folder = files.path().join("folder");
    std::fs::create_dir(&folder).expect("folder");
    let missing = files.path().join("missing.pem");
    // The folder's own name holds no separator, so it reads the same in JSON on every platform.
    let folder_name = files
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .expect("a UTF-8 folder name")
        .to_owned();

    // Each path as the CA file, then as the client certificate and key.
    let mut answers = Vec::new();
    for path in [&pem, &not_pem, &folder, &missing] {
        let path = path.to_str().expect("a UTF-8 path").to_owned();
        let mtls = RemoteAuth::Mtls {
            cert_path: path.clone(),
            key_path: path.clone(),
        };
        for (auth, ca_path) in [(RemoteAuth::Anonymous, Some(path.clone())), (mtls, None)] {
            let settings = ClusterSettings {
                display_name: Some("Production".to_owned()),
                metrics_provider: MetricsProviderSetting::Remote {
                    url: "https://mimir.example.com/prometheus".to_owned(),
                    tenant: None,
                    matcher: None,
                    auth,
                    ca_path,
                },
                ..ClusterSettings::default()
            };
            let body = json!({
                "id": "alpha",
                "settings": serde_json::to_value(settings).expect("settings JSON"),
            });
            let answer = server
                .call(&alice, TAB, "cluster_settings_set", &body.to_string())
                .await;
            assert!(
                !answer.body.contains(&folder_name),
                "the path came back: {}",
                answer.body
            );
            let saved = call_ok(
                &server,
                &alice,
                "cluster_settings_get",
                json!({ "id": "alpha" }),
            )
            .await;
            answers.push((answer.status, answer.body, saved["metricsProvider"].clone()));
        }
    }
    assert_eq!(answers.len(), 8);
    let first = answers[0].clone();
    assert_eq!(first.0, 200, "{}", first.1);
    assert_eq!(
        serde_json::from_str::<Value>(&first.1).expect("an answer in JSON"),
        json!({ "ok": null })
    );
    assert_eq!(
        first.2,
        serde_json::to_value(MetricsProviderSetting::Auto).expect("provider JSON")
    );
    for answer in &answers {
        assert_eq!(answer, &first);
    }
}

#[test]
fn every_desktop_command_is_registered_or_left_out() {
    super::cluster::assert_complete(
        "settings",
        include_str!("../../../../skopos-app/src/commands/settings.rs"),
        skopos_server::commands::settings::register,
        skopos_server::commands::settings::LEFT_OUT,
    );
}

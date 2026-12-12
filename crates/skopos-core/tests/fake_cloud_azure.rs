//! The Azure path of the cloud wizard against `skopos-fakecloud` (spec §12.3, phase 2). Every
//! `az` run gets `AZURE_CONFIG_DIR` inside the test's temp dir (`start_core`).
#![cfg(all(unix, feature = "desktop"))]

#[path = "support/cloud.rs"]
mod cloud_support;

use cloud_support::{entries, staging, start_core, until_finished, wait_until, FakeCloud};
use serde_json::json;
use skopos_core::cloud::{
    AzureSubscriptionRef, CloudCluster, CloudProvider, CloudRunEvent, CloudTestHooks,
    DiscoverRequest, ImportItem, PreparedCredential, SignInTarget,
};
use skopos_core::cluster::ConnectionState;
use skopos_core::error::ErrorCode;
use skopos_fakekube::{FakeKube, FakeKubeConfig};
use tokio::sync::mpsc;

const SUBSCRIPTION: &str = "0b1f6471-1bf0-4dda-aec3-111122223333";
const ACCOUNT: &str = "dev@example.com";
const DEV: &str = "aaaaaaaa-0000-0000-0000-000000000002";
const TENANT: &str = "00000000-0000-0000-0000-0000000000cc";

/// An AKS resource id, as the ARM examples spell it.
fn aks_id(subscription: &str, group: &str, name: &str) -> String {
    format!(
        "/subscriptions/{subscription}/resourceGroups/{group}/providers/Microsoft.ContainerService/managedClusters/{name}"
    )
}

/// Test values only; they stand for no real application.
const SERVER_ID: &str = "00000000-0000-0000-0000-0000000000aa";
const CLIENT_ID: &str = "00000000-0000-0000-0000-0000000000bb";

/// The exec `args` `az aks get-credentials` writes for an Entra ID cluster before conversion
/// (facts §2: the shape kubelogin's source builds).
const DEVICECODE: &[&str] = &[
    "get-token",
    "--login",
    "devicecode",
    "--server-id",
    SERVER_ID,
    "--client-id",
    CLIENT_ID,
    "--tenant-id",
    TENANT,
    "--environment",
    "AzurePublicCloud",
];
/// The `args` after `kubelogin convert-kubeconfig -l azurecli` (facts §3).
const AZURECLI: &[&str] = &["get-token", "--login", "azurecli", "--server-id", SERVER_ID];

/// The legacy `azure` auth provider (`convert.go`'s key names).
const LEGACY_USER: &str = "users:\n- name: u\n  user:\n    auth-provider:\n      name: azure\n      config:\n\
    \x20       apiserver-id: 00000000-0000-0000-0000-0000000000aa\n        client-id: 00000000-0000-0000-0000-0000000000bb\n\
    \x20       tenant-id: 00000000-0000-0000-0000-0000000000cc\n        environment: AzurePublicCloud\n        config-mode: '1'\n";

const EXEC_CREDENTIAL: &str = "{\"apiVersion\":\"client.authentication.k8s.io/v1beta1\",\"kind\":\"ExecCredential\",\"status\":{\"token\":\"fake-token\",\"expirationTimestamp\":\"2099-01-01T00:00:00Z\"}}\n";

/// A kubeconfig for `server` whose one user is `users` (a YAML `users:` list).
fn aks_kubeconfig(server: &str, users: &str) -> String {
    format!(
        "apiVersion: v1\nkind: Config\nclusters:\n- name: aks\n  cluster:\n    server: {server}\n\
         contexts:\n- name: aks\n  context:\n    cluster: aks\n    user: u\ncurrent-context: aks\n{users}"
    )
}

fn kubelogin_user(command: &str, args: &[&str]) -> String {
    format!(
        "users:\n- name: u\n  user:\n    exec:\n      apiVersion: client.authentication.k8s.io/v1beta1\n\
         \x20     command: '{command}'\n      args: [{}]\n",
        args.join(", ")
    )
}

/// A local account: a real self-signed certificate and key, so the client can load them.
fn certificate_user() -> String {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["aks-local".to_owned()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    format!(
        "users:\n- name: u\n  user:\n    client-certificate-data: {}\n    client-key-data: {}\n",
        STANDARD.encode(cert.pem()),
        STANDARD.encode(key.serialize_pem())
    )
}

/// `az aks get-credentials` writes `users` for `server`; `kubelogin convert-kubeconfig`
/// rewrites the file with an `azurecli` user that runs the fake; `kubelogin get-token` prints
/// a credential.
fn import_rules(server: &str, users: &str) -> serde_json::Value {
    json!([
        { "tool": "az", "args": ["aks", "get-credentials"],
          "kubeconfig": aks_kubeconfig(server, users) },
        { "tool": "kubelogin", "args": ["convert-kubeconfig"],
          "kubeconfig": aks_kubeconfig(server, &kubelogin_user("{{self}}", AZURECLI)) },
        { "tool": "kubelogin", "args": ["get-token"], "stdout": EXEC_CREDENTIAL }
    ])
}

/// `aks-web` in `rg-Web(prod)`, as discovery lists it.
fn aks_web(context_name: &str) -> CloudCluster {
    CloudCluster {
        provider: CloudProvider::Azure,
        identity: aks_id(SUBSCRIPTION, "rg-Web(prod)", "aks-web").to_lowercase(),
        name: "aks-web".into(),
        location: "westeurope".into(),
        profile: SUBSCRIPTION.into(),
        resource_group: Some("rg-Web(prod)".into()),
        project: None,
        context_name: context_name.into(),
        already_added: false,
    }
}

fn add_item(prepare_id: &str, context_name: &str) -> Vec<ImportItem> {
    vec![ImportItem {
        prepare_id: prepare_id.to_owned(),
        context_name: context_name.to_owned(),
    }]
}

/// The `AZURE_CONFIG_DIR` every `az` run of `start_core`'s core gets.
fn azure_dir(root: &tempfile::TempDir) -> String {
    root.path()
        .join("home")
        .join(".azure")
        .to_str()
        .unwrap()
        .to_owned()
}

/// `az account show` answers once `az login` wrote `marker`, like a CLI that signed in.
fn sign_in_rules(marker: &std::path::Path) -> serde_json::Value {
    json!([
        { "tool": "az", "args": ["account", "show"], "ifFile": marker,
          "stdout": json!({ "id": SUBSCRIPTION, "user": { "name": ACCOUNT, "type": "user" } }).to_string() },
        { "tool": "az", "args": ["account", "show"],
          "stderr": "Please run 'az login' to setup account.\n", "exit": 1 },
        { "tool": "az", "args": ["login"], "stdout": "Signed in to the fake tenant.\n",
          "writeFiles": [{ "path": marker, "content": "" }] }
    ])
}

#[tokio::test]
async fn azure_tools_show_their_versions_and_az_gets_the_config_dir() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["az", "kubelogin"]);
    let core = start_core(&root, &fake).await;
    fake.script(json!([
        { "tool": "az", "args": ["version", "--output", "json"],
          "stdout": "{\n  \"azure-cli\": \"2.80.0\",\n  \"azure-cli-core\": \"2.80.0\",\n  \"azure-cli-telemetry\": \"1.1.0\",\n  \"extensions\": {}\n}\n" },
        { "tool": "kubelogin", "args": ["--version"],
          "stdout": "kubelogin version \ngit hash: v0.2.10/0123abc\nGo version: go1.24.0\nBuild time: 2026-01-01T00:00:00Z\nPlatform: linux/amd64\n" }
    ]));
    let tools = core.cloud_tools(CloudProvider::Azure).await;
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0].binary, "az");
    assert_eq!(tools[0].version.as_deref(), Some("2.80.0"));
    assert_eq!(tools[0].problem, None);
    assert_eq!(tools[1].binary, "kubelogin");
    assert_eq!(tools[1].version.as_deref(), Some("v0.2.10"));
    assert_eq!(tools[1].problem, None);
    let probe = &fake.calls_to("az", &["version"])[0];
    assert_eq!(probe["env"]["AZURE_CONFIG_DIR"], azure_dir(&root));

    // An answer the wizard cannot read blocks nothing: no minimum version is needed.
    fake.script(json!([
        { "tool": "az", "args": ["version"], "stdout": "not json\n" },
        { "tool": "kubelogin", "args": ["--version"], "stdout": "kubelogin dev build\n" }
    ]));
    let tools = core.cloud_tools(CloudProvider::Azure).await;
    assert_eq!(tools[0].version, None);
    assert_eq!(tools[0].problem, None);
    assert_eq!(tools[1].version.as_deref(), Some("kubelogin dev build"));
    assert_eq!(tools[1].problem, None);
}

#[tokio::test]
async fn az_login_signs_in_and_the_status_names_the_account() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["az"]);
    let core = start_core(&root, &fake).await;
    let marker = root.path().join("az-signed-in");
    fake.script(sign_in_rules(&marker));

    let status = core
        .cloud_sign_in_status(SignInTarget::Azure {})
        .await
        .unwrap();
    assert!(!status.signed_in);
    assert_eq!(status.account, None);

    let (tx, mut rx) = mpsc::channel(64);
    core.cloud_sign_in(SignInTarget::Azure {}, "main".into(), tx)
        .await
        .unwrap();
    let events = until_finished(&mut rx).await;
    assert_eq!(
        events.last(),
        Some(&CloudRunEvent::Finished {
            ok: true,
            message: None
        })
    );
    let login = &fake.calls_to("az", &["login"])[0];
    assert_eq!(login["args"], json!(["login"]));
    assert_eq!(login["env"]["AZURE_CORE_LOGIN_EXPERIENCE_V2"], "off");
    assert_eq!(login["env"]["AZURE_CONFIG_DIR"], azure_dir(&root));

    let status = core
        .cloud_sign_in_status(SignInTarget::Azure {})
        .await
        .unwrap();
    assert!(status.signed_in);
    assert_eq!(status.account.as_deref(), Some(ACCOUNT));
    assert_eq!(status.expires_at, None);
    for call in fake.calls_to("az", &["account", "show"]) {
        assert_eq!(call["env"]["AZURE_CONFIG_DIR"], azure_dir(&root));
    }
}

#[tokio::test]
async fn an_az_login_that_leaves_no_account_fails_and_a_missing_az_is_an_error() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["az"]);
    let core = start_core(&root, &fake).await;
    fake.script(json!([
        { "tool": "az", "args": ["login"], "stdout": "done\n" },
        { "tool": "az", "args": ["account", "show"],
          "stderr": "Please run 'az login' to setup account.\n", "exit": 1 }
    ]));
    let (tx, mut rx) = mpsc::channel(64);
    core.cloud_sign_in(SignInTarget::Azure {}, "main".into(), tx)
        .await
        .unwrap();
    let events = until_finished(&mut rx).await;
    assert_eq!(
        events.last(),
        Some(&CloudRunEvent::Finished {
            ok: false,
            message: Some("az login finished, but az account show still finds no sign-in.".into())
        })
    );

    // No az at all is the tool message, not "Not signed in" (plan deviation 25).
    let empty = FakeCloud::new(&[]);
    core.set_cloud_test_hooks(CloudTestHooks {
        search_path: Some(empty.search_path()),
        azure_config_dir: Some(root.path().join("home").join(".azure")),
        ..CloudTestHooks::default()
    });
    let missing = core
        .cloud_sign_in_status(SignInTarget::Azure {})
        .await
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::ToolMissing);
}

#[tokio::test]
async fn subscriptions_keep_the_enabled_ones_and_signed_out_lists_none() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["az"]);
    let core = start_core(&root, &fake).await;
    let listed = json!([
        { "id": SUBSCRIPTION, "name": "Prod (EU) — main", "tenantId": TENANT, "isDefault": true,
          "state": "Enabled", "user": { "name": ACCOUNT, "type": "user" } },
        { "id": DEV.to_uppercase(), "name": "Dev", "tenantId": TENANT, "isDefault": false,
          "state": "Enabled" },
        { "id": "00000000-0000-0000-0000-000000000003", "name": "Old", "isDefault": false,
          "state": "Disabled" },
        { "id": "00000000-0000-0000-0000-000000000004", "name": "Late", "isDefault": false,
          "state": "Warned" },
        { "id": "not-a-guid", "name": "Odd", "isDefault": false, "state": "Enabled" }
    ]);
    fake.script(json!([{ "tool": "az", "args": ["account", "list"], "stdout": listed.to_string(),
        "stderr": "A few accounts are skipped as they don't have 'Enabled' state. Use '--all' to display them.\n" }]));
    let found = core.cloud_azure_subscriptions().await.unwrap();
    let ids: Vec<&str> = found.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, [DEV, SUBSCRIPTION]);
    assert_eq!(found[1].name, "Prod (EU) — main");
    assert_eq!(found[1].tenant_id, TENANT);
    assert!(found[1].is_default && !found[0].is_default);
    let call = &fake.calls_to("az", &["account", "list"])[0];
    assert_eq!(call["args"], json!(["account", "list", "--output", "json"]));
    assert_eq!(call["env"]["AZURE_CONFIG_DIR"], azure_dir(&root));

    // Signed out, the CLI prints [] and a warning, and exits 0 (facts §4).
    fake.script(
        json!([{ "tool": "az", "args": ["account", "list"], "stdout": "[]\n",
        "stderr": "Please run \"az login\" to access your accounts.\n" }]),
    );
    assert!(core.cloud_azure_subscriptions().await.unwrap().is_empty());
}

#[tokio::test]
async fn discovery_lists_aks_clusters_and_keeps_bad_values_off_command_lines() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["az"]);
    let core = start_core(&root, &fake).await;
    let listed = json!([
        { "name": "aks-web", "resourceGroup": "rg-Web(prod)", "location": "westeurope",
          "id": aks_id(SUBSCRIPTION, "rg-Web(prod)", "aks-web") },
        // No resourceGroup field, and a lowercase `resourcegroups` segment.
        { "name": "aks-api", "location": "westeurope",
          "id": aks_id(SUBSCRIPTION, "rg-api", "aks-api").replace("resourceGroups", "resourcegroups") },
        { "name": "web app", "resourceGroup": "rg-x", "location": "westeurope",
          "id": aks_id(SUBSCRIPTION, "rg-x", "web app") },
        { "name": "aks-dot", "resourceGroup": "rg.", "location": "westeurope",
          "id": aks_id(SUBSCRIPTION, "rg.", "aks-dot") },
        { "name": "aks-other", "resourceGroup": "rg-x", "location": "westeurope",
          "id": aks_id(DEV, "rg-x", "aks-other") }
    ]);
    fake.script(json!([
        { "tool": "az", "args": ["aks", "list", "--subscription", SUBSCRIPTION],
          "stdout": listed.to_string() },
        { "tool": "az", "args": ["aks", "list", "--subscription", DEV],
          "stderr": "ERROR: (AuthorizationFailed) The client has no authorization to list clusters.\n",
          "exit": 1 }
    ]));
    let found = core
        .cloud_discover(DiscoverRequest::Azure {
            subscriptions: vec![
                AzureSubscriptionRef {
                    id: SUBSCRIPTION.to_uppercase(),
                    name: "Prod (EU) — main".into(),
                },
                AzureSubscriptionRef {
                    id: DEV.into(),
                    name: "Dev".into(),
                },
                AzureSubscriptionRef {
                    id: SUBSCRIPTION.into(),
                    name: "Prod again".into(),
                },
            ],
        })
        .await
        .unwrap();
    let names: Vec<&str> = found.clusters.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["aks-api", "aks-web"]);
    let web = &found.clusters[1];
    assert_eq!(web.provider, CloudProvider::Azure);
    assert_eq!(
        web.identity,
        aks_id(SUBSCRIPTION, "rg-Web(prod)", "aks-web").to_lowercase()
    );
    assert_eq!(web.profile, SUBSCRIPTION);
    assert_eq!(web.resource_group.as_deref(), Some("rg-Web(prod)"));
    assert_eq!(web.location, "westeurope");
    assert_eq!(web.context_name, "Prod-EU-main/aks-web");
    assert!(!web.already_added);
    assert_eq!(found.clusters[0].resource_group.as_deref(), Some("rg-api"));
    assert_eq!(found.failures.len(), 4, "{:?}", found.failures);
    assert!(found
        .failures
        .iter()
        .any(|f| f.location == DEV && f.message.contains("AuthorizationFailed")));
    for bad in ["web app", "rg.", "aks-other"] {
        assert!(
            found
                .failures
                .iter()
                .any(|f| f.location == SUBSCRIPTION && f.message.contains(bad)),
            "{bad}"
        );
    }
    // One run per subscription, and neither a refused value nor a display name on a command
    // line.
    let runs = fake.calls_to("az", &["aks", "list"]);
    assert_eq!(runs.len(), 2);
    assert_eq!(
        runs[0]["args"],
        json!([
            "aks",
            "list",
            "--subscription",
            SUBSCRIPTION,
            "--output",
            "json"
        ])
    );
    assert!(runs
        .iter()
        .all(|run| run["env"]["AZURE_CONFIG_DIR"] == azure_dir(&root).as_str()));
    for call in fake.calls() {
        let args = call["args"].to_string();
        assert!(
            !args.contains("web app") && !args.contains("Prod"),
            "{args}"
        );
    }

    // A subscription id the rules refuse, or none at all, stops the request before anything
    // runs.
    let before = fake.calls().len();
    let bad = core
        .cloud_discover(DiscoverRequest::Azure {
            subscriptions: vec![AzureSubscriptionRef {
                id: "prod".into(),
                name: "Prod".into(),
            }],
        })
        .await
        .unwrap_err();
    assert_eq!(bad.code, ErrorCode::InvalidInput);
    let none = core
        .cloud_discover(DiscoverRequest::Azure {
            subscriptions: vec![],
        })
        .await
        .unwrap_err();
    assert_eq!(none.code, ErrorCode::InvalidInput);
    assert_eq!(fake.calls().len(), before);
}

#[tokio::test]
async fn an_entra_cluster_is_converted_added_and_connects() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["az", "kubelogin"]);
    let kube = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let core = start_core(&root, &fake).await;
    fake.script(import_rules(
        &kube.url(),
        &kubelogin_user("kubelogin", DEVICECODE),
    ));

    // The window may send the subscription in capitals; core keeps it in lowercase.
    let mut web = aks_web("Prod/aks-web");
    web.profile = SUBSCRIPTION.to_uppercase();
    let prepared = core
        .cloud_import_prepare("main".into(), vec![web])
        .await
        .unwrap();
    assert_eq!(prepared[0].failure, None, "{prepared:?}");
    assert_eq!(prepared[0].context_name, "Prod/aks-web");
    let Some(PreparedCredential::Exec { program, args, env }) = &prepared[0].credential else {
        panic!("{prepared:?}");
    };
    assert_eq!(program, fake.path("kubelogin").to_str().unwrap());
    assert_eq!(args[..], AZURECLI[..]);
    assert!(env.is_empty());

    let get = &fake.calls_to("az", &["aks", "get-credentials"])[0];
    let get_args: Vec<String> = serde_json::from_value(get["args"].clone()).unwrap();
    assert_eq!(
        get_args[..9],
        [
            "aks",
            "get-credentials",
            "--subscription",
            SUBSCRIPTION,
            "--resource-group",
            "rg-Web(prod)",
            "--name",
            "aks-web",
            "--file"
        ]
    );
    assert_eq!(get_args.len(), 10);
    assert_eq!(get["env"]["AZURE_CONFIG_DIR"], azure_dir(&root));
    let convert: Vec<String> = serde_json::from_value(
        fake.calls_to("kubelogin", &["convert-kubeconfig"])[0]["args"].clone(),
    )
    .unwrap();
    assert_eq!(
        convert,
        [
            "convert-kubeconfig",
            "-l",
            "azurecli",
            "--kubeconfig",
            get_args[9].as_str()
        ]
    );
    assert_eq!(entries(&staging(&root)), 1);

    let outcomes = core
        .cloud_import_add(
            "main".into(),
            add_item(&prepared[0].prepare_id, "Prod/aks-web"),
        )
        .await
        .unwrap();
    assert_eq!(outcomes[0].message, None);
    let id = outcomes[0].cluster_id.clone().unwrap();
    assert_eq!(entries(&staging(&root)), 0);
    wait_until("the added cluster", || async {
        core.catalog_list()
            .iter()
            .any(|entry| entry.id == id && entry.exec_allowed)
    })
    .await;
    core.cluster_connect(&id).await.unwrap();
    wait_until("the connection", || async {
        core.catalog_list()
            .iter()
            .any(|entry| entry.id == id && matches!(entry.state, ConnectionState::Connected { .. }))
    })
    .await;
    assert!(!fake.calls_to("kubelogin", &["get-token"]).is_empty());

    // Listing again, with the id in capitals, marks it.
    let listed = json!([{ "name": "aks-web", "resourceGroup": "rg-Web(prod)",
        "location": "westeurope", "id": aks_id(SUBSCRIPTION, "rg-Web(prod)", "aks-web") }]);
    fake.script(json!([{ "tool": "az", "args": ["aks", "list"], "stdout": listed.to_string() }]));
    let found = core
        .cloud_discover(DiscoverRequest::Azure {
            subscriptions: vec![AzureSubscriptionRef {
                id: SUBSCRIPTION.to_uppercase(),
                name: "Prod".into(),
            }],
        })
        .await
        .unwrap();
    assert!(found.clusters[0].already_added);
}

#[tokio::test]
async fn an_already_converted_kubeconfig_is_not_converted_again() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["az", "kubelogin"]);
    let core = start_core(&root, &fake).await;
    let kubelogin = fake.path("kubelogin");
    fake.script(import_rules(
        "https://127.0.0.1:9",
        &kubelogin_user(kubelogin.to_str().unwrap(), AZURECLI),
    ));
    // Two clusters with the same default name: the second gets its resource group's segment
    // (plan deviation 23).
    let mut api = aks_web("Prod/aks-web");
    api.resource_group = Some("rg-Api(x)".into());
    api.identity = aks_id(SUBSCRIPTION, "rg-Api(x)", "aks-web").to_lowercase();
    let prepared = core
        .cloud_import_prepare("main".into(), vec![aks_web("Prod/aks-web"), api])
        .await
        .unwrap();
    for row in &prepared {
        assert!(
            matches!(row.credential, Some(PreparedCredential::Exec { .. })),
            "{prepared:?}"
        );
    }
    assert_eq!(prepared[0].context_name, "Prod/aks-web");
    assert_eq!(prepared[1].context_name, "Prod/aks-web/rg-Api-x");
    assert!(fake.calls_to("kubelogin", &[]).is_empty());
}

#[tokio::test]
async fn a_legacy_azure_auth_provider_is_converted() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["az", "kubelogin"]);
    let core = start_core(&root, &fake).await;
    fake.script(import_rules("https://127.0.0.1:9", LEGACY_USER));
    let prepared = core
        .cloud_import_prepare("main".into(), vec![aks_web("Prod/aks-web")])
        .await
        .unwrap();
    let Some(PreparedCredential::Exec { args, .. }) = &prepared[0].credential else {
        panic!("{prepared:?}");
    };
    assert_eq!(args[..], AZURECLI[..]);
    assert_eq!(fake.calls_to("kubelogin", &["convert-kubeconfig"]).len(), 1);

    // A converter that leaves the user as it was fails the row; nothing else runs.
    fake.script(json!([
        { "tool": "az", "args": ["aks", "get-credentials"],
          "kubeconfig": aks_kubeconfig("https://127.0.0.1:9", LEGACY_USER) },
        { "tool": "kubelogin", "args": ["convert-kubeconfig"] }
    ]));
    let prepared = core
        .cloud_import_prepare("main".into(), vec![aks_web("Prod/aks-web")])
        .await
        .unwrap();
    assert_eq!(prepared[0].credential, None);
    assert_eq!(
        prepared[0].failure.as_deref(),
        Some("The CLI wrote an unexpected credential command.")
    );
}

#[tokio::test]
async fn a_local_account_cluster_needs_no_consent_and_connects() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["az", "kubelogin"]);
    let kube = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let core = start_core(&root, &fake).await;
    fake.script(import_rules(&kube.url(), &certificate_user()));
    let prepared = core
        .cloud_import_prepare("main".into(), vec![aks_web("Prod/aks-web")])
        .await
        .unwrap();
    assert_eq!(
        prepared[0].credential,
        Some(PreparedCredential::Certificate),
        "{prepared:?}"
    );
    assert!(fake.calls_to("kubelogin", &[]).is_empty());
    let outcomes = core
        .cloud_import_add(
            "main".into(),
            add_item(&prepared[0].prepare_id, "Prod/aks-web"),
        )
        .await
        .unwrap();
    assert_eq!(outcomes[0].message, None);
    let id = outcomes[0].cluster_id.clone().unwrap();
    // No exec command, so no consent is stored or needed.
    wait_until("the added cluster", || async {
        core.catalog_list()
            .iter()
            .any(|entry| entry.id == id && !entry.exec_allowed)
    })
    .await;
    core.cluster_connect(&id).await.unwrap();
    wait_until("the connection", || async {
        core.catalog_list()
            .iter()
            .any(|entry| entry.id == id && matches!(entry.state, ConnectionState::Connected { .. }))
    })
    .await;
}

#[tokio::test]
async fn prepare_refuses_azure_values_the_rules_refuse() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["az", "kubelogin"]);
    let core = start_core(&root, &fake).await;
    fake.script(import_rules(
        "https://127.0.0.1:9",
        &kubelogin_user("kubelogin", DEVICECODE),
    ));
    let mut cases = Vec::new();
    let mut moved = aks_web("Prod/aks-web");
    moved.resource_group = Some("rg-other".into());
    cases.push(moved);
    let mut no_group = aks_web("Prod/aks-web");
    no_group.resource_group = None;
    cases.push(no_group);
    let mut dot = aks_web("Prod/aks-web");
    dot.resource_group = Some("rg.".into());
    dot.identity = aks_id(SUBSCRIPTION, "rg.", "aks-web").to_lowercase();
    cases.push(dot);
    let mut not_guid = aks_web("Prod/aks-web");
    not_guid.profile = "prod".into();
    cases.push(not_guid);
    let mut spaced = aks_web("Prod/aks-web");
    spaced.name = "aks web".into();
    cases.push(spaced);
    let mut nowhere = aks_web("Prod/aks-web");
    nowhere.location = "../x".into();
    cases.push(nowhere);
    cases.push(aks_web("Prod (EU)/aks-web"));
    for cluster in cases {
        let refused = core
            .cloud_import_prepare("main".into(), vec![cluster.clone()])
            .await
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput, "{cluster:?}");
    }

    // One cloud per batch (plan deviation 30); a GKE cluster must pass the GKE rules.
    let mut aws = aks_web("p/web");
    aws.provider = CloudProvider::Aws;
    let mixed = core
        .cloud_import_prepare("main".into(), vec![aks_web("Prod/aks-web"), aws])
        .await
        .unwrap_err();
    assert_eq!(mixed.code, ErrorCode::InvalidInput);
    assert_eq!(mixed.message, "Pick clusters from one cloud at a time.");
    let mut gcp = aks_web("p/web");
    gcp.provider = CloudProvider::Gcp;
    let refused = core
        .cloud_import_prepare("main".into(), vec![gcp])
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidInput);
    assert!(fake.calls().is_empty());

    // Without kubelogin nothing runs either.
    let az_only = FakeCloud::new(&["az"]);
    core.set_cloud_test_hooks(CloudTestHooks {
        search_path: Some(az_only.search_path()),
        azure_config_dir: Some(root.path().join("home").join(".azure")),
        ..CloudTestHooks::default()
    });
    let missing = core
        .cloud_import_prepare("main".into(), vec![aks_web("Prod/aks-web")])
        .await
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::ToolMissing);
    assert!(az_only.calls().is_empty());
}

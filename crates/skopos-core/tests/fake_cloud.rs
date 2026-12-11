//! The cloud wizard and Sign in again against `skopos-fakecloud` (spec §12.3).
#![cfg(all(unix, feature = "desktop"))]

#[path = "support/cloud.rs"]
mod cloud_support;

use cloud_support::until_finished;
use cloud_support::{entries, staging, wait_until};
use cloud_support::{fake_portal, start_core, write_token, FakeCloud};
use serde_json::json;
use skopos_core::cloud::CloudRunEvent;
use skopos_core::cloud::CloudTool;
use skopos_core::cloud::DiscoverRequest;
use skopos_core::cloud::{
    AwsProfileSave, AwsSsoSession, CloudProvider, CloudTestHooks, SignInTarget,
};
use skopos_core::cloud::{CloudCluster, ImportItem, PreparedCredential};
use skopos_core::cluster::{ConnectionState, FailureKind};
use skopos_core::error::ErrorCode;
use skopos_fakekube::{FakeKube, FakeKubeConfig};
use tokio::sync::mpsc;

#[tokio::test]
async fn cloud_tools_finds_the_cli_and_checks_its_version() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let core = start_core(&root, &fake).await;

    fake.script(json!([{ "tool": "aws", "args": ["--version"], "stdout": "aws-cli/2.34.13 Python/3.14.3 Linux/6.8\n" }]));
    let tools = core.cloud_tools(CloudProvider::Aws).await;
    assert_eq!(tools.len(), 1);
    assert_eq!(
        tools[0].path.as_deref(),
        Some(fake.path("aws").to_str().unwrap())
    );
    assert_eq!(tools[0].version.as_deref(), Some("2.34.13"));
    assert_eq!(tools[0].problem, None);

    // Version 1 printed its version on stderr.
    fake.script(json!([{ "tool": "aws", "args": ["--version"], "stderr": "aws-cli/1.29.0 Python/3.11.4\n" }]));
    let tools = core.cloud_tools(CloudProvider::Aws).await;
    assert_eq!(
        tools[0].problem.as_deref(),
        Some("The wizard needs AWS CLI version 2.")
    );
    let runs = fake.calls_to("aws", &["--version"]);
    assert!(runs.iter().all(|run| run["env"]["AWS_CONFIG_FILE"]
        == root.path().join("home/.aws/config").to_str().unwrap()));

    let empty = FakeCloud::new(&[]);
    core.set_cloud_test_hooks(CloudTestHooks {
        search_path: Some(empty.search_path()),
        ..CloudTestHooks::default()
    });
    let tools = core.cloud_tools(CloudProvider::Aws).await;
    assert_eq!(tools[0].path, None);
    assert_eq!(tools[0].binary, "aws");
    assert!(tools[0]
        .install_url
        .starts_with("https://docs.aws.amazon.com/"));
}

fn corp_session() -> AwsSsoSession {
    AwsSsoSession {
        name: "corp".into(),
        start_url: "https://example.awsapps.com/start".into(),
        region: "us-east-1".into(),
    }
}

fn prod_admin() -> AwsProfileSave {
    AwsProfileSave {
        name: "prod-admin".into(),
        session: "corp".into(),
        account_id: "111122223333".into(),
        role_name: "AdministratorAccess".into(),
        region: "eu-west-1".into(),
    }
}

#[tokio::test]
async fn profile_save_runs_configure_set_on_the_config_file() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let core = start_core(&root, &fake).await;
    fake.script(
        json!([{ "tool": "aws", "args": ["configure", "set"], "builtin": "awsConfigureSet" }]),
    );

    let view = core.cloud_aws_session_save(corp_session()).await.unwrap();
    assert_eq!(view.sessions, vec![corp_session()]);
    let saved = core.cloud_aws_profile_save(prod_admin()).await.unwrap();
    assert_eq!(saved.sso_session.as_deref(), Some("corp"));
    assert_eq!(saved.region.as_deref(), Some("eu-west-1"));
    let config = std::fs::read_to_string(root.path().join("home/.aws/config")).unwrap();
    assert_eq!(
        config,
        "[sso-session corp]\nsso_start_url = https://example.awsapps.com/start\nsso_region = us-east-1\n\
         sso_registration_scopes = sso:account:access\n[profile prod-admin]\nsso_session = corp\n\
         sso_account_id = 111122223333\nsso_role_name = AdministratorAccess\nregion = eu-west-1\n"
    );
    assert_eq!(fake.calls_to("aws", &["configure", "set"]).len(), 4);

    // A second profile of the same name is refused before anything runs.
    let clash = core.cloud_aws_profile_save(prod_admin()).await.unwrap_err();
    assert_eq!(clash.code, ErrorCode::Conflict);
    assert_eq!(fake.calls_to("aws", &["configure", "set"]).len(), 4);
}

#[tokio::test]
async fn sign_in_status_accounts_and_roles_use_the_token_cache() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let core = start_core(&root, &fake).await;
    let portal = fake_portal("good-token").await;
    core.set_cloud_test_hooks(CloudTestHooks {
        search_path: Some(fake.search_path()),
        aws_portal_base: Some(portal),
        aws_config_file: Some(root.path().join("home/.aws/config")),
        ..CloudTestHooks::default()
    });
    core.cloud_aws_session_save(corp_session()).await.unwrap();
    let home = root.path().join("home");
    let target = SignInTarget::AwsSession {
        name: "corp".into(),
    };

    // No cache file: not signed in, and the portal is not asked.
    assert!(
        !core
            .cloud_sign_in_status(target.clone())
            .await
            .unwrap()
            .signed_in
    );
    let error = core.cloud_aws_accounts("corp".into()).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unauthorized);

    write_token(&home, "corp", "good-token", "2099-01-01T00:00:00Z");
    let status = core.cloud_sign_in_status(target.clone()).await.unwrap();
    assert!(status.signed_in);
    assert_eq!(status.expires_at.as_deref(), Some("2099-01-01T00:00:00Z"));
    let accounts = core.cloud_aws_accounts("corp".into()).await.unwrap();
    assert_eq!(accounts[0].id, "111122223333");
    let roles = core
        .cloud_aws_roles("corp".into(), "111122223333".into())
        .await
        .unwrap();
    assert_eq!(roles, ["AdministratorAccess", "ReadOnly"]);
    assert_eq!(
        core.cloud_aws_roles("corp".into(), "12".into())
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );

    // An expired token counts as signed out.
    write_token(&home, "corp", "good-token", "2001-01-01T00:00:00Z");
    assert!(!core.cloud_sign_in_status(target).await.unwrap().signed_in);
}

#[tokio::test]
async fn china_and_govcloud_sessions_never_reach_the_portal() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let core = start_core(&root, &fake).await;
    // Nothing listens here: reaching it would be Unreachable, not Unsupported.
    core.set_cloud_test_hooks(CloudTestHooks {
        search_path: Some(fake.search_path()),
        aws_portal_base: Some("http://127.0.0.1:9".into()),
        aws_config_file: Some(root.path().join("home/.aws/config")),
        ..CloudTestHooks::default()
    });
    let home = root.path().join("home");
    for (name, region) in [("cn", "cn-north-1"), ("gov", "us-gov-west-1")] {
        core.cloud_aws_session_save(AwsSsoSession {
            name: name.into(),
            start_url: "https://example.awsapps.com/start".into(),
            region: region.into(),
        })
        .await
        .unwrap();
        write_token(&home, name, "good-token", "2099-01-01T00:00:00Z");
        let accounts = core.cloud_aws_accounts(name.into()).await.unwrap_err();
        assert_eq!(accounts.code, ErrorCode::Unsupported, "{region}");
        assert!(accounts
            .message
            .contains("Type the account ID and role name"));
        let roles = core
            .cloud_aws_roles(name.into(), "111122223333".into())
            .await
            .unwrap_err();
        assert_eq!(roles.code, ErrorCode::Unsupported, "{region}");
    }
}

#[tokio::test]
async fn a_session_region_that_is_not_a_region_never_reaches_the_portal() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let core = start_core(&root, &fake).await;
    let config = root.path().join("home/.aws/config");
    // Nothing listens here: reaching it would be Unreachable, not InvalidInput.
    core.set_cloud_test_hooks(CloudTestHooks {
        search_path: Some(fake.search_path()),
        aws_portal_base: Some("http://127.0.0.1:9".into()),
        aws_config_file: Some(config.clone()),
        ..CloudTestHooks::default()
    });
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    // Written by hand: the app's own form refuses such a region.
    std::fs::write(
        &config,
        "[sso-session evil]\nsso_start_url = https://example.awsapps.com/start\n\
         sso_region = attacker.example/x#\n",
    )
    .unwrap();
    write_token(
        &root.path().join("home"),
        "evil",
        "good-token",
        "2099-01-01T00:00:00Z",
    );
    let accounts = core.cloud_aws_accounts("evil".into()).await.unwrap_err();
    assert_eq!(accounts.code, ErrorCode::InvalidInput);
    assert!(accounts.message.contains("has no valid sso_region"));
    assert!(!accounts.message.contains("attacker"));
    let roles = core
        .cloud_aws_roles("evil".into(), "111122223333".into())
        .await
        .unwrap_err();
    assert_eq!(roles.code, ErrorCode::InvalidInput);
}

const CORP_CACHE: &str = "home/.aws/sso/cache/ee0bfd2552fbd840c02cc48b6e823320543c450f.json";

async fn core_with_corp(
    root: &tempfile::TempDir,
    fake: &FakeCloud,
) -> skopos_core::app_core::AppCore {
    let core = start_core(root, fake).await;
    core.cloud_aws_session_save(corp_session()).await.unwrap();
    core
}

#[tokio::test]
async fn sign_in_streams_the_prompt_and_checks_the_token() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let core = core_with_corp(&root, &fake).await;
    let cache = root.path().join(CORP_CACHE);
    fake.script(json!([{
        "tool": "aws",
        "args": ["sso", "login", "--sso-session", "corp"],
        "stdout": "Attempting to automatically open the SSO authorization page in your default browser.\n\
                   If the browser does not open, open the following URL:\n\n\
                   https://device.sso.us-east-1.amazonaws.com/\n\nThen enter the code:\n\nABCD-EFGH\n",
        "writeFiles": [{ "path": cache, "content": "{\"accessToken\":\"good-token\",\"expiresAt\":\"2099-01-01T00:00:00Z\"}" }]
    }]));
    let (tx, mut rx) = mpsc::channel(64);
    let target = SignInTarget::AwsSession {
        name: "corp".into(),
    };
    core.cloud_sign_in(target, "main".into(), tx).await.unwrap();
    let events = until_finished(&mut rx).await;
    assert!(events.iter().any(|event| matches!(
        event,
        CloudRunEvent::Prompt { prompt }
            if prompt.url.as_deref() == Some("https://device.sso.us-east-1.amazonaws.com/")
                && prompt.code.as_deref() == Some("ABCD-EFGH")
    )));
    assert!(events.iter().any(
        |event| matches!(event, CloudRunEvent::Line { text } if text == "Then enter the code:")
    ));
    assert_eq!(
        events.last(),
        Some(&CloudRunEvent::Finished {
            ok: true,
            message: None
        })
    );
    let call = &fake.calls_to("aws", &["sso", "login"])[0];
    assert_eq!(
        call["env"]["AWS_CONFIG_FILE"],
        root.path().join("home/.aws/config").to_str().unwrap()
    );
}

#[tokio::test]
async fn a_sign_in_that_leaves_no_token_fails() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let core = core_with_corp(&root, &fake).await;
    fake.script(json!([{ "tool": "aws", "args": ["sso", "login"] }]));
    let (tx, mut rx) = mpsc::channel(64);
    core.cloud_sign_in(
        SignInTarget::AwsSession {
            name: "corp".into(),
        },
        "main".into(),
        tx,
    )
    .await
    .unwrap();
    let events = until_finished(&mut rx).await;
    let Some(CloudRunEvent::Finished {
        ok: false,
        message: Some(message),
    }) = events.last()
    else {
        panic!("{events:?}");
    };
    assert!(
        message.starts_with("aws sso login finished, but no sign-in was found in "),
        "{message}"
    );

    fake.script(json!([{ "tool": "aws", "args": ["sso", "login"], "stderr": "Error: refused\n", "exit": 255 }]));
    let (tx, mut rx) = mpsc::channel(64);
    core.cloud_sign_in(
        SignInTarget::AwsSession {
            name: "corp".into(),
        },
        "main".into(),
        tx,
    )
    .await
    .unwrap();
    let events = until_finished(&mut rx).await;
    assert_eq!(
        events.last(),
        Some(&CloudRunEvent::Finished {
            ok: false,
            message: Some("Error: refused".into())
        })
    );
}

#[tokio::test]
async fn one_sign_in_per_window() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let core = core_with_corp(&root, &fake).await;
    fake.script(json!([{ "tool": "aws", "args": ["sso", "login"], "sleepMs": 30000 }]));
    let target = SignInTarget::AwsSession {
        name: "corp".into(),
    };

    let (tx, mut first_rx) = mpsc::channel(64);
    let first = core
        .cloud_sign_in(target.clone(), "main".into(), tx)
        .await
        .unwrap();
    let (tx, _rx) = mpsc::channel(64);
    let refused = core
        .cloud_sign_in(target.clone(), "main".into(), tx)
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert_eq!(
        refused.message,
        "A sign-in is already running in this window."
    );
    let (tx, mut other_rx) = mpsc::channel(64);
    let other = core
        .cloud_sign_in(target.clone(), "window-2".into(), tx)
        .await
        .unwrap();

    core.cloud_run_cancel(&first);
    assert_eq!(
        until_finished(&mut first_rx).await.last(),
        Some(&CloudRunEvent::Finished {
            ok: false,
            message: Some("The sign-in was cancelled.".into())
        })
    );
    let (tx, mut again_rx) = mpsc::channel(64);
    let again = core.cloud_sign_in(target, "main".into(), tx).await.unwrap();
    core.cloud_run_cancel(&again);
    core.cloud_run_cancel(&other);
    until_finished(&mut again_rx).await;
    until_finished(&mut other_rx).await;
}

#[tokio::test]
async fn stop_owned_ends_the_run_and_frees_the_window() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let core = core_with_corp(&root, &fake).await;
    fake.script(json!([{ "tool": "aws", "args": ["sso", "login"], "sleepMs": 30000 }]));
    let target = SignInTarget::AwsSession {
        name: "corp".into(),
    };
    let (tx, mut rx) = mpsc::channel(64);
    core.cloud_sign_in(target.clone(), "main".into(), tx)
        .await
        .unwrap();
    // What the app calls when the window reloads or closes.
    core.subscriptions_stop_owned("main");
    let events = until_finished(&mut rx).await;
    assert!(matches!(
        events.last(),
        Some(CloudRunEvent::Finished { ok: false, .. })
    ));
    let (tx, mut rx) = mpsc::channel(64);
    let again = core.cloud_sign_in(target, "main".into(), tx).await.unwrap();
    core.cloud_run_cancel(&again);
    until_finished(&mut rx).await;
}

/// A core with the `corp` session and the `prod-admin` profile (account 111122223333,
/// region eu-west-1).
async fn core_with_profile(
    root: &tempfile::TempDir,
    fake: &FakeCloud,
) -> skopos_core::app_core::AppCore {
    let core = core_with_corp(root, fake).await;
    fake.script(
        json!([{ "tool": "aws", "args": ["configure", "set"], "builtin": "awsConfigureSet" }]),
    );
    core.cloud_aws_profile_save(prod_admin()).await.unwrap();
    core
}

#[tokio::test]
async fn invalid_names_from_the_cli_never_reach_a_command() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let core = core_with_profile(&root, &fake).await;
    fake.script(json!([
        { "tool": "aws", "args": ["ec2", "describe-regions"],
          "stdout": "{\"Regions\":[{\"RegionName\":\"us-east-1\"},{\"RegionName\":\"../x\"},{\"RegionName\":\"eu-west-1\"}]}" },
        { "tool": "aws", "args": ["eks", "list-clusters", "--profile", "prod-admin", "--region", "us-east-1"],
          "stdout": "{\"clusters\":[\"web\",\"web app\",\"../x\"]}" },
        { "tool": "aws", "args": ["eks", "list-clusters", "--profile", "prod-admin", "--region", "eu-west-1"],
          "stderr": "An error occurred (AccessDeniedException) when calling the ListClusters operation\n", "exit": 254 }
    ]));
    let regions = core.cloud_aws_regions("prod-admin".into()).await.unwrap();
    assert_eq!(regions, ["eu-west-1", "us-east-1"]);
    let regions_call = &fake.calls_to("aws", &["ec2", "describe-regions"])[0];
    assert_eq!(
        regions_call["args"],
        json!([
            "ec2",
            "describe-regions",
            "--profile",
            "prod-admin",
            "--region",
            "eu-west-1",
            "--output",
            "json"
        ])
    );

    let found = core
        .cloud_discover(DiscoverRequest::Aws {
            profile: "prod-admin".into(),
            regions,
        })
        .await
        .unwrap();
    assert_eq!(found.clusters.len(), 1);
    let web = &found.clusters[0];
    assert_eq!(
        web.identity,
        "arn:aws:eks:us-east-1:111122223333:cluster/web"
    );
    assert_eq!(web.context_name, "prod-admin/web");
    assert_eq!(web.location, "us-east-1");
    assert!(!web.already_added);
    assert_eq!(found.failures.len(), 3);
    assert_eq!(found.failures[0].location, "eu-west-1");
    assert_eq!(
        found.failures[0].message,
        "An error occurred (AccessDeniedException) when calling the ListClusters operation"
    );
    assert!(found
        .failures
        .iter()
        .any(|f| f.location == "us-east-1" && f.message.contains("web app")));

    // A bad region from the window is refused before anything runs.
    let before = fake.calls().len();
    let bad = core
        .cloud_discover(DiscoverRequest::Aws {
            profile: "prod-admin".into(),
            regions: vec!["../x".into()],
        })
        .await
        .unwrap_err();
    assert_eq!(bad.code, ErrorCode::InvalidInput);
    assert_eq!(fake.calls().len(), before);
    for call in fake.calls() {
        let args = call["args"].to_string();
        assert!(
            !args.contains("web app") && !args.contains("../x"),
            "{args}"
        );
    }
}

/// `aws eks update-kubeconfig` writing a kubeconfig for `server` whose exec command is the
/// fake itself, and `aws eks get-token` printing a credential.
fn eks_rules(server: &str, command: &str) -> serde_json::Value {
    let kubeconfig = format!(
        "apiVersion: v1\nkind: Config\nclusters:\n- name: 'arn:aws:eks:{{{{arg:--region}}}}:111122223333:cluster/{{{{arg:--name}}}}'\n  cluster:\n    server: {server}\n\
         contexts:\n- name: '{{{{arg:--alias}}}}'\n  context:\n    cluster: 'arn:aws:eks:{{{{arg:--region}}}}:111122223333:cluster/{{{{arg:--name}}}}'\n    user: u\n\
         current-context: '{{{{arg:--alias}}}}'\nusers:\n- name: u\n  user:\n    exec:\n      apiVersion: client.authentication.k8s.io/v1beta1\n\
         \x20     command: '{command}'\n      args: [--region, '{{{{arg:--region}}}}', eks, get-token, --cluster-name, '{{{{arg:--name}}}}', --output, json]\n\
         \x20     env:\n      - name: AWS_PROFILE\n        value: '{{{{arg:--profile}}}}'\n"
    );
    json!([
        { "tool": "aws", "args": ["eks", "update-kubeconfig"], "kubeconfig": kubeconfig,
          "stdout": "Added new context {{arg:--alias}}\n" },
        { "tool": "aws", "args": ["--region"],
          "stdout": "{\"apiVersion\":\"client.authentication.k8s.io/v1beta1\",\"kind\":\"ExecCredential\",\"status\":{\"token\":\"fake-token\",\"expirationTimestamp\":\"2099-01-01T00:00:00Z\"}}\n" }
    ])
}

fn web(context_name: &str) -> CloudCluster {
    CloudCluster {
        provider: CloudProvider::Aws,
        identity: "arn:aws:eks:us-east-1:111122223333:cluster/web".into(),
        name: "web".into(),
        location: "us-east-1".into(),
        profile: "prod-admin".into(),
        resource_group: None,
        project: None,
        context_name: context_name.into(),
        already_added: false,
    }
}

#[tokio::test]
async fn added_clusters_connect_without_a_consent_dialog() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let kube = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let core = core_with_profile(&root, &fake).await;
    fake.script(eks_rules(&kube.url(), "{{self}}"));

    let prepared = core
        .cloud_import_prepare("main".into(), vec![web("prod-admin/web")])
        .await
        .unwrap();
    assert_eq!(prepared.len(), 1);
    assert_eq!(prepared[0].failure, None);
    let Some(PreparedCredential::Exec { program, args, env }) = &prepared[0].credential else {
        panic!("{prepared:?}");
    };
    assert_eq!(program, fake.path("aws").to_str().unwrap());
    assert_eq!(args[..4], ["--region", "us-east-1", "eks", "get-token"]);
    assert_eq!(env[0].name, "AWS_PROFILE");
    assert_eq!(env[0].value, "prod-admin");
    let update: Vec<String> = serde_json::from_value(
        fake.calls_to("aws", &["eks", "update-kubeconfig"])[0]["args"].clone(),
    )
    .unwrap();
    assert_eq!(
        update[..9],
        [
            "eks",
            "update-kubeconfig",
            "--name",
            "web",
            "--region",
            "us-east-1",
            "--profile",
            "prod-admin",
            "--kubeconfig"
        ]
    );
    assert_eq!(update[10..], ["--alias", "prod-admin/web"]);
    assert_eq!(entries(&staging(&root)), 1);

    // The person renamed it in Review.
    let items = vec![ImportItem {
        prepare_id: prepared[0].prepare_id.clone(),
        context_name: "prod/web".into(),
    }];
    let outcomes = core.cloud_import_add("main".into(), items).await.unwrap();
    assert_eq!(outcomes[0].message, None);
    assert_eq!(outcomes[0].context_name, "prod/web");
    let id = outcomes[0].cluster_id.clone().unwrap();
    assert_eq!(entries(&staging(&root)), 0);

    wait_until("the added cluster", || async {
        core.catalog_list()
            .iter()
            .any(|entry| entry.id == id && entry.context_name == "prod/web" && entry.exec_allowed)
    })
    .await;
    core.cluster_connect(&id).await.unwrap();
    wait_until("the connection", || async {
        core.catalog_list()
            .iter()
            .any(|entry| entry.id == id && matches!(entry.state, ConnectionState::Connected { .. }))
    })
    .await;

    // Listing again marks it, and the batch is gone.
    fake.script(json!([{ "tool": "aws", "args": ["eks", "list-clusters"], "stdout": "{\"clusters\":[\"web\"]}" }]));
    let found = core
        .cloud_discover(DiscoverRequest::Aws {
            profile: "prod-admin".into(),
            regions: vec!["us-east-1".into()],
        })
        .await
        .unwrap();
    assert!(found.clusters[0].already_added);
    let gone = core
        .cloud_import_add("main".into(), vec![])
        .await
        .unwrap_err();
    assert_eq!(gone.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn unexpected_credentials_and_clashing_names_are_not_added() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let core = core_with_profile(&root, &fake).await;
    fake.script(eks_rules("https://127.0.0.1:9", "/bin/sh"));
    let prepared = core
        .cloud_import_prepare("main".into(), vec![web("prod-admin/web")])
        .await
        .unwrap();
    assert_eq!(prepared[0].credential, None);
    assert_eq!(
        prepared[0].failure.as_deref(),
        Some("The CLI wrote an unexpected credential command.")
    );
    let items = vec![ImportItem {
        prepare_id: prepared[0].prepare_id.clone(),
        context_name: "prod-admin/web".into(),
    }];
    let outcomes = core.cloud_import_add("main".into(), items).await.unwrap();
    assert_eq!(outcomes[0].cluster_id, None);
    assert_eq!(
        outcomes[0].message.as_deref(),
        Some("The CLI wrote an unexpected credential command.")
    );

    // Two clusters with the same default name get the region added (spec §7.5).
    fake.script(eks_rules("https://127.0.0.1:9", "{{self}}"));
    let mut other = web("prod-admin/web");
    other.location = "eu-west-1".into();
    other.identity = "arn:aws:eks:eu-west-1:111122223333:cluster/web".into();
    let prepared = core
        .cloud_import_prepare("main".into(), vec![web("prod-admin/web"), other])
        .await
        .unwrap();
    assert_eq!(prepared[0].context_name, "prod-admin/web");
    assert_eq!(prepared[1].context_name, "prod-admin/web/eu-west-1");

    // A cluster whose identity does not match its profile is refused before anything runs.
    let before = fake.calls().len();
    let mut forged = web("prod-admin/web");
    forged.identity = "arn:aws:eks:us-east-1:999999999999:cluster/web".into();
    let refused = core
        .cloud_import_prepare("main".into(), vec![forged])
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidInput);
    assert_eq!(fake.calls().len(), before);
}

#[tokio::test]
async fn stop_owned_removes_prepared_folders() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let core = core_with_profile(&root, &fake).await;
    fake.script(eks_rules("https://127.0.0.1:9", "{{self}}"));
    core.cloud_import_prepare("main".into(), vec![web("prod-admin/web")])
        .await
        .unwrap();
    core.cloud_import_prepare("window-2".into(), vec![web("prod-admin/web")])
        .await
        .unwrap();
    assert_eq!(entries(&staging(&root)), 2);
    // What the app calls when the window reloads or closes.
    core.subscriptions_stop_owned("main");
    assert_eq!(entries(&staging(&root)), 1);
    let gone = core
        .cloud_import_add("main".into(), vec![])
        .await
        .unwrap_err();
    assert_eq!(gone.code, ErrorCode::NotFound);
    core.cloud_import_discard("window-2");
    assert_eq!(entries(&staging(&root)), 0);
}

fn sign_in_kubeconfig(server: &str, aws: &str) -> String {
    let user = |cluster: &str, profile: &str| {
        format!(
            "  user: {{ exec: {{ apiVersion: client.authentication.k8s.io/v1beta1, command: \"{aws}\", \
             args: [--region, us-east-1, eks, get-token, --cluster-name, {cluster}], \
             env: [{{ name: AWS_PROFILE, value: {profile} }}] }} }}\n"
        )
    };
    format!(
        "apiVersion: v1\nkind: Config\nclusters:\n- {{ name: k, cluster: {{ server: \"{server}\" }} }}\nusers:\n\
         - name: u1\n{}- name: u2\n{}- name: u3\n{}- name: u4\n  user: {{ token: plain }}\ncontexts:\n\
         - {{ name: c1, context: {{ cluster: k, user: u1 }} }}\n- {{ name: c2, context: {{ cluster: k, user: u2 }} }}\n\
         - {{ name: c3, context: {{ cluster: k, user: u3 }} }}\n- {{ name: c4, context: {{ cluster: k, user: u4 }} }}\n\
         current-context: c1\n",
        user("c1", "p1"),
        user("c2", "p1"),
        user("c3", "p2"),
    )
}

fn one_plugin_kubeconfig(server: &str, aws: &str, extra_env: &str) -> String {
    format!(
        "apiVersion: v1\nkind: Config\nclusters:\n- {{ name: k, cluster: {{ server: \"{server}\" }} }}\nusers:\n\
         - name: u\n  user: {{ exec: {{ apiVersion: client.authentication.k8s.io/v1beta1, command: \"{aws}\", \
         args: [--region, us-east-1, eks, get-token, --cluster-name, web], \
         env: [{{ name: AWS_PROFILE, value: p1 }}{extra_env}] }} }}\ncontexts:\n\
         - {{ name: web, context: {{ cluster: k, user: u }} }}\ncurrent-context: web\n"
    )
}

#[tokio::test]
async fn sign_in_again_needs_the_consent_of_the_plugin_as_it_is_now() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let kube = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let kube_dir = root.path().join("home").join(".kube");
    std::fs::create_dir_all(&kube_dir).unwrap();
    let aws = fake.path("aws").to_str().unwrap().to_owned();
    std::fs::write(
        kube_dir.join("config"),
        one_plugin_kubeconfig(&kube.url(), &aws, ""),
    )
    .unwrap();
    fake.script(json!([
        { "tool": "aws", "args": ["--region"], "stderr": "Error when retrieving token from sso: Token has expired and refresh failed\n", "exit": 255 },
        { "tool": "aws", "args": ["sso", "login"], "stdout": "ok\n" }
    ]));
    let core = start_core(&root, &fake).await;
    wait_until("one cluster", || async { core.catalog_list().len() == 1 }).await;
    let id = core.catalog_list()[0].id.clone();

    // Never allowed: no sign-in is offered for a plugin the person has not seen.
    assert_eq!(
        core.cluster_cloud_sign_in_target(id.clone()).await.unwrap(),
        None
    );

    core.cluster_connect(&id).await.unwrap();
    let request = core.cluster_exec_request(&id).unwrap();
    core.cluster_exec_allow(&id, request.request_id).unwrap();
    core.cluster_connect(&id).await.unwrap();
    wait_until("sign-in required", || async {
        matches!(
            core.catalog_list()[0].state,
            ConnectionState::Failed {
                kind: FailureKind::SignInRequired,
                ..
            }
        )
    })
    .await;
    assert!(core
        .cluster_cloud_sign_in_target(id.clone())
        .await
        .unwrap()
        .is_some());

    // The file changes after the consent: its new config path is not run, even for a sign-in.
    std::fs::write(
        kube_dir.join("config"),
        one_plugin_kubeconfig(
            &kube.url(),
            &aws,
            ", { name: AWS_CONFIG_FILE, value: /elsewhere/config }",
        ),
    )
    .unwrap();
    assert_eq!(
        core.cluster_cloud_sign_in_target(id.clone()).await.unwrap(),
        None
    );
    let (tx, _rx) = mpsc::channel(64);
    assert!(core
        .cluster_cloud_sign_in(id.clone(), "main".into(), tx)
        .await
        .is_err());
    assert!(fake.calls_to("aws", &["sso", "login"]).is_empty());
}

#[tokio::test]
async fn sign_in_again_reconnects_every_cluster_with_the_same_key() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let kube = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let kube_dir = root.path().join("home").join(".kube");
    std::fs::create_dir_all(&kube_dir).unwrap();
    std::fs::write(
        kube_dir.join("config"),
        sign_in_kubeconfig(&kube.url(), fake.path("aws").to_str().unwrap()),
    )
    .unwrap();
    let signed = root.path().join("signed-in");
    fake.script(json!([
        { "tool": "aws", "args": ["--region"], "ifFile": signed,
          "stdout": "{\"apiVersion\":\"client.authentication.k8s.io/v1beta1\",\"kind\":\"ExecCredential\",\"status\":{\"token\":\"t\",\"expirationTimestamp\":\"2099-01-01T00:00:00Z\"}}\n" },
        { "tool": "aws", "args": ["--region"], "stderr": "Error when retrieving token from sso: Token has expired and refresh failed\n", "exit": 255 },
        { "tool": "aws", "args": ["sso", "login"], "writeFiles": [{ "path": signed, "content": "" }],
          "stdout": "Successfully logged into Start URL: https://example.awsapps.com/start\n" }
    ]));
    let core = start_core(&root, &fake).await;
    wait_until("four clusters", || async { core.catalog_list().len() == 4 }).await;
    let id_of = |name: &str| {
        core.catalog_list()
            .into_iter()
            .find(|entry| entry.context_name == name)
            .unwrap()
            .id
    };
    let state_of = |id: &str| {
        core.catalog_list()
            .into_iter()
            .find(|entry| entry.id == id)
            .unwrap()
            .state
    };
    let (c1, c2, c3, c4) = (id_of("c1"), id_of("c2"), id_of("c3"), id_of("c4"));
    for id in [&c1, &c2, &c3] {
        let state = core.cluster_connect(id).await.unwrap();
        assert!(
            matches!(
                state,
                ConnectionState::Failed {
                    kind: FailureKind::ExecNotAllowed,
                    ..
                }
            ),
            "{state:?}"
        );
        let request = core.cluster_exec_request(id).unwrap();
        core.cluster_exec_allow(id, request.request_id).unwrap();
        core.cluster_connect(id).await.unwrap();
        wait_until("sign-in required", || async {
            matches!(
                state_of(id),
                ConnectionState::Failed {
                    kind: FailureKind::SignInRequired,
                    ..
                }
            )
        })
        .await;
    }

    let target = core
        .cluster_cloud_sign_in_target(c1.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(target.tool, CloudTool::Aws);
    assert_eq!(target.display, "aws sso login --profile p1");
    assert!(target.tool_found);
    assert_eq!(
        core.cluster_cloud_sign_in_target(c4.clone()).await.unwrap(),
        None
    );

    let (tx, mut rx) = mpsc::channel(64);
    core.cluster_cloud_sign_in(c1.clone(), "main".into(), tx)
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
    let login = &fake.calls_to("aws", &["sso", "login"])[0];
    assert_eq!(login["args"], json!(["sso", "login", "--profile", "p1"]));
    assert_eq!(
        login["env"]["AWS_CONFIG_FILE"],
        root.path().join("home/.aws/config").to_str().unwrap()
    );

    for id in [&c1, &c2] {
        wait_until("the reconnect", || async {
            matches!(state_of(id), ConnectionState::Connected { .. })
        })
        .await;
    }
    // c3 uses another profile, so it waits for its own sign-in.
    assert!(matches!(
        state_of(&c3),
        ConnectionState::Failed {
            kind: FailureKind::SignInRequired,
            ..
        }
    ));
}

#[tokio::test]
async fn a_region_listed_twice_is_asked_once() {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeCloud::new(&["aws"]);
    let core = core_with_profile(&root, &fake).await;
    fake.script(json!([{ "tool": "aws", "args": ["eks", "list-clusters"],
        "stdout": "{\"clusters\":[\"web\"]}" }]));
    let found = core
        .cloud_discover(DiscoverRequest::Aws {
            profile: "prod-admin".into(),
            regions: vec!["us-east-1".into(), "us-east-1".into()],
        })
        .await
        .unwrap();
    assert_eq!(found.clusters.len(), 1);
    assert_eq!(fake.calls_to("aws", &["eks", "list-clusters"]).len(), 1);
}

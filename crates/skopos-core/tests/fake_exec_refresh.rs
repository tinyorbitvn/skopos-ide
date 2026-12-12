//! How often a kubeconfig's exec plugin runs, what happens once it starts failing, and the
//! sign-in prompts it shows while it waits, against the fake API server. Every plugin is a
//! `/bin/sh` script that counts its runs.
//! Every kubeconfig lives in a temp `<home>/.kube`; `KUBECONFIG` is never read.
#![cfg(all(unix, feature = "desktop"))]

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use k8s_openapi::jiff::{SignedDuration, Timestamp};
use skopos_core::app_core::{AppCore, CoreEvent};
use skopos_core::cluster::{ConnectTimeouts, ConnectionState, FailureKind, SignInPrompt};
use skopos_core::kubeconfig::ClusterId;
use skopos_core::paths::AppPaths;
use skopos_core::resources::{ResourceRef, WatchEvent};
use skopos_fakekube::{FakeKube, FakeKubeConfig};
use tempfile::TempDir;
use tokio::sync::mpsc;

const CONTEXT: &str = "fake";
const LIMIT: Duration = Duration::from_secs(10);
/// What an SSO-based plugin prints once its sign-in has expired.
const EXPIRED: &str = "Error when retrieving token from sso: Token has expired and refresh failed";

fn paths_in(root: &TempDir) -> AppPaths {
    AppPaths::under(&root.path().join("app"), &root.path().join("home"))
}

fn kube_config(root: &TempDir) -> PathBuf {
    let dir = root.path().join("home").join(".kube");
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("config")
}

async fn wait_until<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let started = Instant::now();
    while !check().await {
        assert!(started.elapsed() < LIMIT, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn config_text(server: &str, user: &str) -> String {
    format!(
        "apiVersion: v1\nkind: Config\n\
         clusters:\n- {{ name: c1, cluster: {{ server: \"{server}\" }} }}\n\
         users:\n- name: u1\n  user: {user}\n\
         contexts:\n- {{ name: {CONTEXT}, context: {{ cluster: c1, user: u1 }} }}\n\
         current-context: {CONTEXT}\n"
    )
}

/// A plugin script in `dir`. Each run adds a line to `runs`. While `expired` exists it
/// fails as an SSO plugin does; otherwise it prints a token that expires at `expires`.
struct Plugin {
    script: PathBuf,
    runs: PathBuf,
    expired: PathBuf,
}

impl Plugin {
    fn new(dir: &Path, expires: Timestamp) -> Plugin {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("auth-plugin");
        let runs = dir.join("runs");
        let expired = dir.join("expired");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n\
                 echo run >> '{runs}'\n\
                 if [ -e '{expired}' ]; then echo '{EXPIRED}' >&2; exit 255; fi\n\
                 echo '{{\"apiVersion\":\"client.authentication.k8s.io/v1\",\
                 \"kind\":\"ExecCredential\",\"status\":{{\"token\":\"from-plugin\",\
                 \"expirationTimestamp\":\"{expires}\"}}}}'\n",
                runs = runs.display(),
                expired = expired.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        Plugin {
            script,
            runs,
            expired,
        }
    }

    fn runs(&self) -> usize {
        std::fs::read_to_string(&self.runs)
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }

    fn expire(&self) {
        std::fs::write(&self.expired, "").unwrap();
    }

    /// The kubeconfig user. `mode` is the `interactiveMode`, which `aws eks
    /// update-kubeconfig` and others leave out.
    fn user(&self, mode: Option<&str>) -> String {
        let mode = mode.map_or(String::new(), |mode| format!(", interactiveMode: {mode}"));
        format!(
            "{{ exec: {{ apiVersion: client.authentication.k8s.io/v1, command: \"{}\"{mode} }} }}",
            self.script.display()
        )
    }
}

struct Setup {
    core: AppCore,
    fake: FakeKube,
    id: ClusterId,
    plugin: Plugin,
    _root: TempDir,
}

/// A core whose one cluster signs in through a `Plugin`, already allowed to run it.
async fn core_with_plugin(expires: Timestamp, mode: Option<&str>) -> Setup {
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let plugin = Plugin::new(root.path(), expires);
    let (core, id) = core_for_user(&root, &fake, &plugin.user(mode)).await;
    Setup {
        core,
        fake,
        id,
        plugin,
        _root: root,
    }
}

/// A core whose one cluster is `user` on `fake`, already allowed to run its plugin.
async fn core_for_user(root: &TempDir, fake: &FakeKube, user: &str) -> (AppCore, ClusterId) {
    std::fs::write(kube_config(root), config_text(&fake.url(), user)).unwrap();
    let core = AppCore::start_with_kubeconfig_env(paths_in(root), None)
        .await
        .unwrap();
    wait_until("the catalog entry", || async {
        core.catalog_list()
            .iter()
            .any(|entry| entry.context_name == CONTEXT)
    })
    .await;
    let id = core
        .catalog_list()
        .into_iter()
        .find(|entry| entry.context_name == CONTEXT)
        .unwrap()
        .id;
    let state = core.cluster_connect(&id).await.unwrap();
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
    let request = core.cluster_exec_request(&id).unwrap();
    core.cluster_exec_allow(&id, request.request_id).unwrap();
    (core, id)
}

fn in_an_hour() -> Timestamp {
    Timestamp::now() + SignedDuration::from_hours(1)
}

/// Inside the minute before expiry, where every request asks the plugin for a new token.
fn about_to_expire() -> Timestamp {
    Timestamp::now() + SignedDuration::from_secs(30)
}

fn resource(plural: &str, kind: &str) -> ResourceRef {
    ResourceRef {
        group: String::new(),
        version: "v1".into(),
        plural: plural.into(),
        kind: kind.into(),
        namespaced: plural != "namespaces",
    }
}

/// Opens a table watch and waits for its first rows.
async fn watch(core: &AppCore, id: &ClusterId, r: ResourceRef) -> mpsc::Receiver<WatchEvent> {
    let (tx, mut rx) = mpsc::channel(64);
    core.resources_subscribe(id, r, Vec::new(), tx, "main")
        .await
        .unwrap();
    loop {
        let event = tokio::time::timeout(LIMIT, rx.recv())
            .await
            .expect("timed out waiting for the snapshot")
            .expect("closed before the snapshot");
        if matches!(event, WatchEvent::Snapshot { .. }) {
            return rx;
        }
    }
}

/// Several reads at once, as the tables, the drawer and the map send them.
async fn read_concurrently(core: &AppCore, id: &ClusterId) {
    let namespaces = resource("namespaces", "Namespace");
    let reads = (0..4).map(|_| core.resource_get(id, &namespaces, None, "default"));
    let _ = futures::future::join_all(reads).await;
}

fn failure(state: &ConnectionState) -> (FailureKind, &str) {
    match state {
        ConnectionState::Failed { kind, message } => (*kind, message),
        other => panic!("expected Failed, got {other:?}"),
    }
}

#[tokio::test]
async fn a_connect_runs_the_plugin_once() {
    let s = core_with_plugin(in_an_hour(), Some("Never")).await;

    let state = s.core.cluster_connect(&s.id).await.unwrap();

    assert!(
        matches!(state, ConnectionState::Connected { .. }),
        "{state:?}"
    );
    let _pods = watch(&s.core, &s.id, resource("pods", "Pod")).await;
    read_concurrently(&s.core, &s.id).await;
    assert_eq!(
        s.plugin.runs(),
        1,
        "a token valid for an hour was asked for again"
    );
}

async fn an_expired_sign_in_while_connected_stops_the_plugin(mode: Option<&str>) {
    let s = core_with_plugin(about_to_expire(), mode).await;
    let state = s.core.cluster_connect(&s.id).await.unwrap();
    assert!(
        matches!(state, ConnectionState::Connected { .. }),
        "{state:?}"
    );
    let _pods = watch(&s.core, &s.id, resource("pods", "Pod")).await;
    let _maps = watch(&s.core, &s.id, resource("configmaps", "ConfigMap")).await;
    let _namespaces = watch(&s.core, &s.id, resource("namespaces", "Namespace")).await;
    let before = s.plugin.runs();

    s.plugin.expire();
    // Every watch starts again at once, and the reads queue behind the same refresh.
    s.fake.drop_watches();
    read_concurrently(&s.core, &s.id).await;

    let started = Instant::now();
    let state = loop {
        let state = s.core.cluster_state(&s.id);
        if matches!(state, ConnectionState::Failed { .. }) {
            break state;
        }
        assert!(
            started.elapsed() < LIMIT,
            "still {state:?} after {LIMIT:?}, and the failing plugin ran {} times",
            s.plugin.runs() - before
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let (kind, message) = failure(&state);
    assert_eq!(kind, FailureKind::SignInRequired, "{message}");
    assert!(message.contains("Token has expired"), "{message}");
    assert_eq!(
        s.plugin.runs(),
        before + 1,
        "the failing plugin ran more than once"
    );

    // Retries back off from one second; none of them may run the plugin again.
    tokio::time::sleep(Duration::from_secs(3)).await;
    s.fake.drop_watches();
    read_concurrently(&s.core, &s.id).await;
    assert_eq!(s.plugin.runs(), before + 1, "the failing plugin ran again");
    let log = serde_json::to_string(&s.core.cluster_log(&s.id)).unwrap();
    assert!(log.contains("Token has expired"), "{log}");
}

#[tokio::test]
async fn an_expired_sign_in_while_connected_stops_the_plugin_and_asks_to_sign_in() {
    an_expired_sign_in_while_connected_stops_the_plugin(Some("Never")).await;
}

#[tokio::test]
async fn an_expired_sign_in_stops_the_plugin_when_the_kubeconfig_leaves_out_interactive_mode() {
    an_expired_sign_in_while_connected_stops_the_plugin(None).await;
}

#[tokio::test]
async fn reconnecting_after_signing_in_again_runs_the_plugin_once_more() {
    let s = core_with_plugin(about_to_expire(), None).await;
    s.core.cluster_connect(&s.id).await.unwrap();
    s.plugin.expire();
    read_concurrently(&s.core, &s.id).await;
    wait_until("the cluster to ask for a new sign-in", || {
        let failed = matches!(s.core.cluster_state(&s.id), ConnectionState::Failed { .. });
        async move { failed }
    })
    .await;
    std::fs::remove_file(&s.plugin.expired).unwrap();
    let before = s.plugin.runs();

    let state = s.core.cluster_connect(&s.id).await.unwrap();

    assert!(
        matches!(state, ConnectionState::Connected { .. }),
        "{state:?}"
    );
    assert!(s.plugin.runs() > before);
}

#[tokio::test]
async fn an_expired_sign_in_at_connect_asks_to_sign_in_and_quotes_the_plugin() {
    let s = core_with_plugin(in_an_hour(), None).await;
    s.plugin.expire();

    let state = s.core.cluster_connect(&s.id).await.unwrap();

    let (kind, message) = failure(&state);
    assert_eq!(kind, FailureKind::SignInRequired, "{message}");
    assert!(message.contains("auth plugin \"auth-plugin\""), "{message}");
    // `kube` hands stderr to an interactive plugin, which leaves the reason out.
    assert!(message.contains("Token has expired"), "{message}");
    assert_eq!(s.plugin.runs(), 1);
}

/// What the plugin is given: `KUBERNETES_EXEC_INFO`, an `env` entry and its arguments.
#[tokio::test]
async fn the_plugin_gets_the_same_input_as_from_kube() {
    use std::os::unix::fs::PermissionsExt;
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let dump = root.path().join("dump");
    let script = root.path().join("auth-plugin");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n\
             printf '%s\\n%s\\n%s\\n' \"$KUBERNETES_EXEC_INFO\" \"$PLUGIN_ENV\" \"$*\" > '{}'\n\
             echo '{{\"apiVersion\":\"client.authentication.k8s.io/v1\",\
             \"kind\":\"ExecCredential\",\"status\":{{\"token\":\"from-plugin\"}}}}'\n",
            dump.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let user = format!(
        "{{ exec: {{ apiVersion: client.authentication.k8s.io/v1beta1, command: \"{}\", \
         args: [get-token, --cluster, one], env: [{{ name: PLUGIN_ENV, value: from-env }}], \
         provideClusterInfo: true }} }}",
        script.display()
    );
    std::fs::write(kube_config(&root), config_text(&fake.url(), &user)).unwrap();
    let core = AppCore::start_with_kubeconfig_env(paths_in(&root), None)
        .await
        .unwrap();
    wait_until("the catalog entry", || async {
        !core.catalog_list().is_empty()
    })
    .await;
    let id = core.catalog_list()[0].id.clone();
    core.cluster_connect(&id).await.unwrap();
    let request = core.cluster_exec_request(&id).unwrap();
    core.cluster_exec_allow(&id, request.request_id).unwrap();

    let state = core.cluster_connect(&id).await.unwrap();

    assert!(
        matches!(state, ConnectionState::Connected { .. }),
        "{state:?}"
    );
    let text = std::fs::read_to_string(&dump).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0],
        format!(
            "{{\"kind\":\"ExecCredential\",\"apiVersion\":\"client.authentication.k8s.io/v1beta1\",\
             \"spec\":{{\"interactive\":true,\"cluster\":{{\"server\":\"{}\"}}}}}}",
            fake.url()
        )
    );
    assert_eq!(lines[1], "from-env");
    assert_eq!(lines[2], "get-token --cluster one");
}

/// A plugin can answer with a client certificate instead of a token, which must reach the
/// TLS setup as the kubeconfig's own certificate would, or building the client fails.
#[tokio::test]
async fn a_plugin_that_gives_a_client_certificate_connects() {
    use std::os::unix::fs::PermissionsExt;
    let key = rcgen::KeyPair::generate().unwrap();
    let certificate = rcgen::CertificateParams::new(vec!["fake-user".to_owned()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    let fake = FakeKube::start(FakeKubeConfig::default()).await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let answer = root.path().join("answer.json");
    let runs = root.path().join("runs");
    std::fs::write(
        &answer,
        serde_json::json!({
            "apiVersion": "client.authentication.k8s.io/v1",
            "kind": "ExecCredential",
            "status": {
                "clientCertificateData": certificate.pem().trim_end(),
                "clientKeyData": key.serialize_pem().trim_end(),
            },
        })
        .to_string(),
    )
    .unwrap();
    let script = root.path().join("auth-plugin");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho run >> '{}'\ncat '{}'\n",
            runs.display(),
            answer.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let user = format!(
        "{{ exec: {{ apiVersion: client.authentication.k8s.io/v1, command: \"{}\" }} }}",
        script.display()
    );
    std::fs::write(kube_config(&root), config_text(&fake.url(), &user)).unwrap();
    let core = AppCore::start_with_kubeconfig_env(paths_in(&root), None)
        .await
        .unwrap();
    wait_until("the catalog entry", || async {
        !core.catalog_list().is_empty()
    })
    .await;
    let id = core.catalog_list()[0].id.clone();
    core.cluster_connect(&id).await.unwrap();
    let request = core.cluster_exec_request(&id).unwrap();
    core.cluster_exec_allow(&id, request.request_id).unwrap();

    let state = core.cluster_connect(&id).await.unwrap();

    assert!(
        matches!(state, ConnectionState::Connected { .. }),
        "{state:?}"
    );
    let runs = std::fs::read_to_string(&runs).unwrap();
    assert_eq!(runs.lines().count(), 1);
}

/// What `kubelogin` prints on stderr for Azure's device code flow.
const DEVICE_PROMPT: &str = "To sign in, use a web browser to open the page \
    https://microsoft.com/devicelogin and enter the code ABCD1234 to authenticate.";

/// A plugin that signs in with a device code. Each run adds a line to `runs` and writes its
/// process id to `pid`. Until `signed-in` exists it prints `DEVICE_PROMPT` on stderr and
/// waits; then it prints `credential`. While `refused` exists it gives up instead of waiting.
struct DevicePlugin {
    script: PathBuf,
    runs: PathBuf,
    pid: PathBuf,
    signed_in: PathBuf,
    refused: PathBuf,
    credential: PathBuf,
}

impl DevicePlugin {
    fn new(dir: &Path) -> DevicePlugin {
        use std::os::unix::fs::PermissionsExt;
        let file = |name: &str| dir.join(name);
        let plugin = DevicePlugin {
            script: file("device-plugin"),
            runs: file("runs"),
            pid: file("pid"),
            signed_in: file("signed-in"),
            refused: file("refused"),
            credential: file("credential"),
        };
        std::fs::write(
            &plugin.script,
            format!(
                "#!/bin/sh\n\
                 echo run >> '{runs}'\n\
                 echo $$ > '{pid}'\n\
                 if [ ! -e '{signed_in}' ]; then\n\
                 echo '{DEVICE_PROMPT}' >&2\n\
                 while [ ! -e '{signed_in}' ]; do\n\
                 if [ -e '{refused}' ]; then echo 'AADSTS70020: The device code expired.' >&2; exit 1; fi\n\
                 sleep 0.05\n\
                 done\n\
                 fi\n\
                 cat '{credential}'\n",
                runs = plugin.runs.display(),
                pid = plugin.pid.display(),
                signed_in = plugin.signed_in.display(),
                refused = plugin.refused.display(),
                credential = plugin.credential.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&plugin.script, std::fs::Permissions::from_mode(0o755)).unwrap();
        plugin.give(in_an_hour());
        plugin
    }

    /// The token that the next sign-in gives.
    fn give(&self, expires: Timestamp) {
        std::fs::write(
            &self.credential,
            format!(
                "{{\"apiVersion\":\"client.authentication.k8s.io/v1\",\"kind\":\"ExecCredential\",\
                 \"status\":{{\"token\":\"from-plugin\",\"expirationTimestamp\":\"{expires}\"}}}}\n"
            ),
        )
        .unwrap();
    }

    fn sign_in(&self) {
        std::fs::write(&self.signed_in, "").unwrap();
    }

    fn sign_out(&self) {
        std::fs::remove_file(&self.signed_in).unwrap();
    }

    fn refuse(&self) {
        std::fs::write(&self.refused, "").unwrap();
    }

    fn runs(&self) -> usize {
        std::fs::read_to_string(&self.runs)
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }

    /// Whether the latest run's process is still there.
    fn running(&self) -> bool {
        let pid = std::fs::read_to_string(&self.pid).unwrap();
        std::process::Command::new("kill")
            .args(["-0", pid.trim()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    /// As `kubelogin convert-kubeconfig -l devicecode` writes it, without `interactiveMode`.
    fn user(&self) -> String {
        format!(
            "{{ exec: {{ apiVersion: client.authentication.k8s.io/v1, command: \"{}\" }} }}",
            self.script.display()
        )
    }
}

struct DeviceSetup {
    core: AppCore,
    id: ClusterId,
    plugin: DevicePlugin,
    _fake: FakeKube,
    _root: TempDir,
}

async fn core_with_device_plugin() -> DeviceSetup {
    core_with_device_plugin_on(FakeKubeConfig::default()).await
}

async fn core_with_device_plugin_on(config: FakeKubeConfig) -> DeviceSetup {
    let fake = FakeKube::start(config).await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let plugin = DevicePlugin::new(root.path());
    let (core, id) = core_for_user(&root, &fake, &plugin.user()).await;
    DeviceSetup {
        core,
        id,
        plugin,
        _fake: fake,
        _root: root,
    }
}

impl DeviceSetup {
    fn connect(&self) -> tokio::task::JoinHandle<ConnectionState> {
        let (core, id) = (self.core.clone(), self.id.clone());
        tokio::spawn(async move { core.cluster_connect(&id).await.unwrap() })
    }

    async fn prompt(&self) -> SignInPrompt {
        wait_until("the sign-in prompt", || {
            let shown = self.core.cluster_sign_in(&self.id).is_some();
            async move { shown }
        })
        .await;
        self.core.cluster_sign_in(&self.id).unwrap()
    }

    fn log(&self) -> String {
        serde_json::to_string(&self.core.cluster_log(&self.id)).unwrap()
    }
}

/// Whether each `ClusterSignIn` event received so far brought a prompt or took it away.
fn sign_in_events(events: &mut tokio::sync::broadcast::Receiver<CoreEvent>) -> Vec<bool> {
    let mut seen = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let CoreEvent::ClusterSignIn { prompt, .. } = event {
            seen.push(prompt.is_some());
        }
    }
    seen
}

#[tokio::test]
async fn a_device_code_shows_while_connecting_and_a_second_connect_waits_for_the_same_run() {
    let s = core_with_device_plugin().await;
    let mut events = s.core.subscribe();

    let first = s.connect();
    let prompt = s.prompt().await;

    assert_eq!(
        prompt.url.as_deref(),
        Some("https://microsoft.com/devicelogin")
    );
    assert_eq!(prompt.code.as_deref(), Some("ABCD1234"));
    assert_eq!(prompt.lines, [DEVICE_PROMPT]);
    assert_eq!(s.core.cluster_state(&s.id), ConnectionState::Connecting);
    let second = s.connect();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let log = s.log();
    assert!(
        !log.contains("ABCD1234") && !log.contains("devicelogin"),
        "{log}"
    );

    s.plugin.sign_in();
    for connect in [first, second] {
        let state = connect.await.unwrap();
        assert!(
            matches!(state, ConnectionState::Connected { .. }),
            "{state:?}"
        );
    }
    assert_eq!(s.core.cluster_sign_in(&s.id), None);
    assert_eq!(
        s.plugin.runs(),
        1,
        "the second connect started the plugin again"
    );
    assert_eq!(sign_in_events(&mut events), [true, false]);
}

/// The connect limit in the tests below: room for the plugin to show its prompt on a busy
/// machine, short enough to run past.
const SHORT_LIMIT: Duration = Duration::from_secs(2);

#[tokio::test]
async fn a_plugin_that_shows_a_prompt_may_run_past_the_connect_limit() {
    let s = core_with_device_plugin().await;
    s.core.set_connect_timeouts_for_test(ConnectTimeouts {
        version_exec: SHORT_LIMIT,
        sign_in: Duration::from_secs(20),
        ..ConnectTimeouts::default()
    });
    let started = Instant::now();

    let connecting = s.connect();
    s.prompt().await;
    let past = started + SHORT_LIMIT + Duration::from_secs(1);
    tokio::time::sleep(past.saturating_duration_since(Instant::now())).await;
    assert_eq!(s.core.cluster_state(&s.id), ConnectionState::Connecting);
    s.plugin.sign_in();

    // `GET /version` and the rest get their own time once the person has signed in.
    let state = connecting.await.unwrap();
    assert!(
        matches!(state, ConnectionState::Connected { .. }),
        "{state:?}"
    );
}

#[tokio::test]
async fn a_sign_in_late_in_the_connect_limit_leaves_the_server_its_own_time() {
    let s = core_with_device_plugin_on(FakeKubeConfig {
        version_delay: Duration::from_millis(1500),
        ..FakeKubeConfig::default()
    })
    .await;
    s.core.set_connect_timeouts_for_test(ConnectTimeouts {
        version_exec: Duration::from_secs(3),
        sign_in: Duration::from_secs(20),
        ..ConnectTimeouts::default()
    });
    let started = Instant::now();

    let connecting = s.connect();
    s.prompt().await;
    // Less than the `GET /version` delay is left of the connect limit.
    let late = started + Duration::from_millis(2200);
    tokio::time::sleep(late.saturating_duration_since(Instant::now())).await;
    s.plugin.sign_in();

    let state = connecting.await.unwrap();
    assert!(
        matches!(state, ConnectionState::Connected { .. }),
        "{state:?}"
    );
}

#[tokio::test]
async fn a_prompt_nobody_answers_ends_at_the_sign_in_limit() {
    let s = core_with_device_plugin().await;
    let sign_in = SHORT_LIMIT + Duration::from_secs(1);
    s.core.set_connect_timeouts_for_test(ConnectTimeouts {
        version_exec: SHORT_LIMIT,
        sign_in,
        ..ConnectTimeouts::default()
    });
    let started = Instant::now();

    let state = s.connect().await.unwrap();

    assert!(started.elapsed() >= sign_in, "{:?}", started.elapsed());
    let (kind, message) = failure(&state);
    assert_eq!(kind, FailureKind::SignInRequired, "{message}");
    assert!(message.contains("timed out"), "{message}");
    assert_eq!(s.core.cluster_sign_in(&s.id), None);
    wait_until("the plugin to stop", || {
        let running = s.plugin.running();
        async move { !running }
    })
    .await;
}

#[tokio::test]
async fn a_plugin_that_gives_up_after_its_prompt_quotes_its_reason_without_the_code() {
    let s = core_with_device_plugin().await;

    let connecting = s.connect();
    s.prompt().await;
    s.plugin.refuse();
    let state = connecting.await.unwrap();

    let (kind, message) = failure(&state);
    assert_eq!(kind, FailureKind::SignInRequired, "{message}");
    assert!(message.contains("The device code expired"), "{message}");
    assert!(!message.contains("ABCD1234"), "{message}");
    assert!(!s.log().contains("ABCD1234"), "{}", s.log());
    assert_eq!(s.core.cluster_sign_in(&s.id), None);
}

#[tokio::test]
async fn a_prompt_during_a_refresh_shows_while_the_cluster_stays_connected() {
    let s = core_with_device_plugin().await;
    s.plugin.give(about_to_expire());
    s.plugin.sign_in();
    let state = s.core.cluster_connect(&s.id).await.unwrap();
    assert!(
        matches!(state, ConnectionState::Connected { .. }),
        "{state:?}"
    );
    let mut events = s.core.subscribe();

    s.plugin.sign_out();
    s.plugin.give(in_an_hour());
    let reads = {
        let (core, id) = (s.core.clone(), s.id.clone());
        tokio::spawn(async move { read_concurrently(&core, &id).await })
    };
    let prompt = s.prompt().await;
    // Connecting ran it once per request, since each token it gave was about to expire.
    let runs = s.plugin.runs();

    assert_eq!(prompt.code.as_deref(), Some("ABCD1234"));
    assert!(matches!(
        s.core.cluster_state(&s.id),
        ConnectionState::Connected { .. }
    ));
    read_concurrently_soon(&s).await;
    assert_eq!(s.plugin.runs(), runs, "a request started the plugin again");

    s.plugin.sign_in();
    reads.await.unwrap();
    wait_until("the prompt to go", || {
        let gone = s.core.cluster_sign_in(&s.id).is_none();
        async move { gone }
    })
    .await;
    assert!(matches!(
        s.core.cluster_state(&s.id),
        ConnectionState::Connected { .. }
    ));
    assert_eq!(s.plugin.runs(), runs);
    let kinds: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
        .filter(|event| matches!(event, CoreEvent::ClusterState { .. }))
        .collect();
    assert!(kinds.is_empty(), "the state changed: {kinds:?}");
}

/// More reads while a refresh waits for the person, given a moment to start a run if they
/// were going to.
async fn read_concurrently_soon(s: &DeviceSetup) {
    let (core, id) = (s.core.clone(), s.id.clone());
    let more = tokio::spawn(async move { read_concurrently(&core, &id).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    more.abort();
}

#[tokio::test]
async fn disconnecting_while_the_plugin_waits_for_a_sign_in_stops_it() {
    let s = core_with_device_plugin().await;
    let connecting = s.connect();
    s.prompt().await;
    let mut events = s.core.subscribe();

    s.core.cluster_disconnect(&s.id).await.unwrap();

    assert_eq!(s.core.cluster_state(&s.id), ConnectionState::Disconnected);
    assert_eq!(s.core.cluster_sign_in(&s.id), None);
    assert_eq!(connecting.await.unwrap(), ConnectionState::Disconnected);
    wait_until("the plugin to stop", || {
        let running = s.plugin.running();
        async move { !running }
    })
    .await;
    s.plugin.sign_in();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(s.core.cluster_state(&s.id), ConnectionState::Disconnected);
    assert_eq!(s.core.cluster_sign_in(&s.id), None);
    assert_eq!(sign_in_events(&mut events), [false]);
    assert_eq!(s.plugin.runs(), 1);
}

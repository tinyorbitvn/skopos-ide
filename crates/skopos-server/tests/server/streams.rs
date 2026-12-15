use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{json, Value};
use skopos_server::commands::{CallContext, CommandResult, CommandSpec, CommandTable};
use skopos_server::transport::tabs::CLOSE_SESSION_ENDED;

use crate::clusters::{
    catalog_ids, entry_files, fake, next_channel_event, pods_list_body, pods_subscribe_body,
};
use crate::support::{wait_until, Setup, TestServer};
use crate::wire_fixtures::fixture_answer;

const TAB: &str = "tab-0001";

/// How often the racing stream's `stop` ran.
static RACE_STOPS: AtomicUsize = AtomicUsize::new(0);

/// Opens a stream, then closes the tab's socket before confirming it: a tab that goes away
/// while its stream registers.
async fn racing_stream(context: CallContext, args: Value) -> CommandResult {
    let person = context.person().await?;
    let stream = context.open_stream(&person, &args, "onEvent")?;
    context
        .state
        .tabs
        .close_session(&context.session.hash, CLOSE_SESSION_ENDED);
    let _confirmed = stream.confirm(&context, || {
        RACE_STOPS.fetch_add(1, Ordering::SeqCst);
    })?;
    Ok(Value::Null)
}

/// Asks for a channel without being marked as a stream.
async fn unmarked_stream(context: CallContext, args: Value) -> CommandResult {
    let person = context.person().await?;
    let _stream = context.open_stream(&person, &args, "onEvent")?;
    Ok(Value::Null)
}

/// Sends one message on each of two channels, as a terminal sends data and its exit.
async fn two_channels(context: CallContext, args: Value) -> CommandResult {
    let person = context.person().await?;
    let stream = context
        .open_stream(&person, &args, "onData")?
        .confirm(&context, || {})?;
    let exit = stream.also(&args, "onExit")?;
    stream.channel().send(&json!("data"));
    exit.send(&json!("exit"));
    Ok(Value::Null)
}

fn with_test_commands(mut setup: Setup) -> Setup {
    let mut table = CommandTable::web();
    table.register(
        "test_racing_stream",
        CommandSpec::new(racing_stream).streaming(),
    );
    table.register("test_unmarked_stream", CommandSpec::new(unmarked_stream));
    table.register(
        "test_two_channels",
        CommandSpec::new(two_channels).streaming(),
    );
    setup.commands = table;
    setup
}

async fn one_cluster(mut setup: Setup) -> (skopos_fakekube::FakeKube, TestServer) {
    let kube = fake().await;
    setup.clusters = vec![(
        "alpha".to_string(),
        entry_files("Alpha", &kube.url(), "alpha-token", "[{name: team-a}]"),
    )];
    let server = TestServer::start(setup).await;
    (kube, server)
}

async fn connect_alpha(server: &TestServer, cookie: &str, tab: &str) {
    let answer = server
        .call(cookie, tab, "cluster_connect", r#"{"id":"alpha"}"#)
        .await;
    assert_eq!(
        answer.json()["ok"]["status"],
        json!("connected"),
        "{}",
        answer.body
    );
}

#[tokio::test]
async fn a_watch_reaches_its_tab_and_stops_when_the_socket_closes() {
    let (kube, server) = one_cluster(Setup::new()).await;
    kube.add_pod("default", "web-1");
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    let mut socket = server.connect(&alice, TAB).await;
    connect_alpha(&server, &alice, TAB).await;
    let list = server
        .call(&alice, TAB, "resources_list", &pods_list_body("alpha"))
        .await;
    assert_eq!(
        list.json()["ok"][0]["metadata"]["name"],
        json!("web-1"),
        "{}",
        list.body
    );
    let subscribed = server
        .call(
            &alice,
            TAB,
            "resources_subscribe",
            &pods_subscribe_body("alpha", 7),
        )
        .await;
    assert!(subscribed.json()["ok"].is_string(), "{}", subscribed.body);
    let snapshot = next_channel_event(&mut socket, 7, "snapshot").await;
    assert!(snapshot.to_string().contains("web-1"));
    assert_eq!(server.stream_count("alice"), 1);
    kube.add_pod("default", "web-2");
    let batch = next_channel_event(&mut socket, 7, "batch").await;
    assert!(batch.to_string().contains("web-2"));
    socket.close(None).await.expect("the socket closes");
    wait_until(|| server.stream_count("alice") == 0).await;
}

#[tokio::test]
async fn unsubscribing_ends_the_stream() {
    let (_kube, server) = one_cluster(Setup::new()).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    let mut socket = server.connect(&alice, TAB).await;
    connect_alpha(&server, &alice, TAB).await;
    let subscribed = server
        .call(
            &alice,
            TAB,
            "resources_subscribe",
            &pods_subscribe_body("alpha", 7),
        )
        .await;
    let id = subscribed.json()["ok"].as_str().expect("an id").to_string();
    next_channel_event(&mut socket, 7, "snapshot").await;
    let body = json!({ "subscriptionId": id }).to_string();
    let answer = server
        .call(&alice, TAB, "resources_unsubscribe", &body)
        .await;
    assert_eq!(answer.json(), json!({ "ok": null }));
    wait_until(|| server.stream_count("alice") == 0).await;
}

#[tokio::test]
async fn a_tab_that_goes_away_while_its_stream_registers_gets_409() {
    let server = TestServer::start(with_test_commands(Setup::new())).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    let _socket = server.connect(&alice, TAB).await;
    let answer = server
        .call(
            &alice,
            TAB,
            "test_racing_stream",
            r#"{"onEvent":{"__channel":7}}"#,
        )
        .await;
    assert_eq!(
        (answer.status, answer.json()),
        fixture_answer("tabNotConnected")
    );
    assert_eq!(
        RACE_STOPS.load(Ordering::SeqCst),
        1,
        "the stream was stopped once"
    );
    assert_eq!(server.stream_count("alice"), 0);
}

#[tokio::test]
async fn a_channel_in_an_unmarked_command_is_refused() {
    let server = TestServer::start(with_test_commands(Setup::new())).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    let _socket = server.connect(&alice, TAB).await;
    let answer = server
        .call(
            &alice,
            TAB,
            "test_unmarked_stream",
            r#"{"onEvent":{"__channel":7}}"#,
        )
        .await;
    assert_eq!(answer.status, 200);
    assert_eq!(
        answer.json()["error"]["message"],
        json!("This command does not take a channel")
    );
    let not_a_channel = server
        .call(
            &alice,
            TAB,
            "test_two_channels",
            r#"{"onData":{"__channel":3},"onExit":4}"#,
        )
        .await;
    assert_eq!(not_a_channel.json()["error"]["code"], json!("InvalidInput"));
    assert_eq!(
        not_a_channel.json()["error"]["message"],
        json!("onExit is not a channel")
    );
    assert_eq!(server.stream_count("alice"), 0);
}

#[tokio::test]
async fn a_command_may_take_two_channels() {
    let server = TestServer::start(with_test_commands(Setup::new())).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    let mut socket = server.connect(&alice, TAB).await;
    let answer = server
        .call(
            &alice,
            TAB,
            "test_two_channels",
            r#"{"onData":{"__channel":3},"onExit":{"__channel":4}}"#,
        )
        .await;
    assert_eq!(answer.json(), json!({ "ok": null }));
    let mut frames = Vec::new();
    while frames.len() < 2 {
        let message = crate::support::next_message(&mut socket).await;
        if let Ok(text) = message.into_text() {
            let frame: Value = serde_json::from_str(text.as_str()).expect("JSON");
            if frame.get("c").is_some() {
                frames.push(frame);
            }
        }
    }
    assert_eq!(
        frames,
        [
            json!({ "c": 3, "d": "data" }),
            json!({ "c": 4, "d": "exit" })
        ]
    );
}

#[tokio::test]
async fn streams_past_subscriptions_per_user_are_refused_across_tabs() {
    let mut setup = Setup::new();
    setup.subscriptions_per_user = 2;
    let (_kube, server) = one_cluster(setup).await;
    let (alice, _) = server.create_session("alice", &["team-a"]).await;
    let mut first = server.connect(&alice, "tab-0001").await;
    let mut second = server.connect(&alice, "tab-0002").await;
    connect_alpha(&server, &alice, "tab-0001").await;
    let subscribe = |tab: &'static str, channel: u32| {
        let body = pods_subscribe_body("alpha", channel);
        let server = &server;
        let alice = alice.clone();
        async move { server.call(&alice, tab, "resources_subscribe", &body).await }
    };
    let one = subscribe("tab-0001", 1).await;
    next_channel_event(&mut first, 1, "snapshot").await;
    let two = subscribe("tab-0002", 2).await;
    next_channel_event(&mut second, 2, "snapshot").await;
    assert!(one.json()["ok"].is_string() && two.json()["ok"].is_string());
    let refused = subscribe("tab-0001", 3).await;
    assert_eq!(refused.status, 429);
    assert_eq!(
        refused.json()["error"]["message"],
        json!("Limit reached: 2 subscriptions")
    );
    let id = one.json()["ok"].as_str().expect("an id").to_string();
    let body = json!({ "subscriptionId": id }).to_string();
    server
        .call(&alice, "tab-0001", "resources_unsubscribe", &body)
        .await;
    wait_until(|| server.stream_count("alice") == 1).await;
    let again = subscribe("tab-0001", 4).await;
    assert!(again.json()["ok"].is_string(), "{}", again.body);
}

#[tokio::test]
async fn requests_about_one_cluster_never_carry_another_clusters_credentials() {
    let kube_a = fake().await;
    let kube_b = fake().await;
    kube_a.accept_token("alpha", "system:serviceaccount:skopos:alpha", "alpha-token");
    kube_b.accept_token("beta", "system:serviceaccount:skopos:beta", "beta-token");
    let mut setup = Setup::new();
    setup.clusters = vec![
        (
            "alpha".to_string(),
            entry_files("Alpha", &kube_a.url(), "alpha-token", "[{name: team-a}]"),
        ),
        (
            "beta".to_string(),
            entry_files("Beta", &kube_b.url(), "beta-token", "[{name: team-b}]"),
        ),
    ];
    let server = TestServer::start(setup).await;
    let (alice, _) = server.create_session("alice", &["team-a", "team-b"]).await;
    let mut socket = server.connect(&alice, TAB).await;
    assert_eq!(
        catalog_ids(&server.call(&alice, TAB, "catalog_list", "").await),
        ["alpha", "beta"]
    );
    for (id, channel) in [("alpha", 1), ("beta", 2)] {
        let by_id = json!({ "id": id }).to_string();
        let connected = server.call(&alice, TAB, "cluster_connect", &by_id).await;
        assert_eq!(
            connected.json()["ok"]["status"],
            json!("connected"),
            "{}",
            connected.body
        );
        let list = server
            .call(&alice, TAB, "resources_list", &pods_list_body(id))
            .await;
        assert!(list.json()["ok"].is_array(), "{}", list.body);
        let subscribed = server
            .call(
                &alice,
                TAB,
                "resources_subscribe",
                &pods_subscribe_body(id, channel),
            )
            .await;
        let subscription = subscribed.json()["ok"].as_str().expect("an id").to_string();
        next_channel_event(&mut socket, channel, "snapshot").await;
        let body = json!({ "subscriptionId": subscription }).to_string();
        let ended = server
            .call(&alice, TAB, "resources_unsubscribe", &body)
            .await;
        assert_eq!(ended.json(), json!({ "ok": null }));
        let off = server.call(&alice, TAB, "cluster_disconnect", &by_id).await;
        assert_eq!(off.json(), json!({ "ok": null }));
    }
    for (kube, label, group) in [
        (&kube_a, "alpha", "oidc:team-a"),
        (&kube_b, "beta", "oidc:team-b"),
    ] {
        let requests = kube.requests();
        assert!(!requests.is_empty(), "{label} was reached");
        for request in requests {
            assert_eq!(
                request.token_label.as_deref(),
                Some(label),
                "{}",
                request.path
            );
            assert_eq!(
                request.impersonate_user.as_deref(),
                Some("oidc:alice"),
                "{}",
                request.path
            );
            assert_eq!(request.impersonate_groups, [group], "{}", request.path);
        }
    }
    let cookie_value = alice
        .split_once('=')
        .map(|(_, value)| value)
        .unwrap_or_default();
    for line in server.audit.lines() {
        for secret in [
            "alpha-token",
            "beta-token",
            cookie_value,
            "refresh-token-value",
            "id-token-value",
        ] {
            assert!(!line.contains(secret), "an audit line holds a secret");
        }
    }
}

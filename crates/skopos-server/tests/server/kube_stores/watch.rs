//! The Secret store's watch: deletes made elsewhere, lists after a watch that ended, and the
//! `sessions` gate. Real clock: each wait is `eventually` or `next_removed` (10 s) for what
//! the fake and the watch do at once.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use skopos_server::readiness::{Readiness, GATE_SESSIONS};
use skopos_server::sessions::production::record::{secret_name, RECORD_KEY};
use skopos_server::sessions::store::SessionStore;
use skopos_server::sessions::SessionRecord;

use super::fixture::{
    eventually, fixture, new_record, next_removed, ID_TOKEN, NAMESPACE, REFRESH_TOKEN, SECRETS_PATH,
};
use super::logs::{assert_holds_none, capture};

fn name_of(record: &SessionRecord) -> String {
    secret_name(&record.hash).expect("a valid name")
}

#[tokio::test]
async fn a_secret_deleted_elsewhere_is_reported_once_as_last_seen() {
    let fixture = fixture().await;
    let (store, _watch) = fixture.watched_sessions().await;
    let mut removed = store.removed_elsewhere();
    let (_, first) = new_record("alice", "sid-1");
    let (_, second) = new_record("bob", "sid-2");
    store.insert(first.clone()).await.expect("insert");
    store.insert(second.clone()).await.expect("insert");
    let mut changed = first.clone();
    changed.refresh_failures = 1;
    assert!(store.update(changed.clone()).await.expect("update"));
    fixture
        .fake
        .delete("secrets", Some(NAMESPACE), &name_of(&first));
    assert_eq!(next_removed(&mut removed).await, changed);
    fixture
        .fake
        .delete("secrets", Some(NAMESPACE), &name_of(&second));
    assert_eq!(
        next_removed(&mut removed).await,
        second,
        "the first delete was reported once"
    );
}

#[tokio::test]
async fn a_record_removed_through_remove_is_never_reported() {
    let fixture = fixture().await;
    let (store, _watch) = fixture.watched_sessions().await;
    let mut removed = store.removed_elsewhere();
    let (_, mine) = new_record("alice", "sid-1");
    let (_, theirs) = new_record("bob", "sid-2");
    let (_, later) = new_record("carol", "sid-3");
    store.insert(mine.clone()).await.expect("insert");
    store.insert(theirs.clone()).await.expect("insert");
    assert_eq!(
        store.remove(mine.hash.clone()).await.expect("remove"),
        Some(mine.clone())
    );
    fixture
        .fake
        .delete("secrets", Some(NAMESPACE), &name_of(&theirs));
    assert_eq!(
        next_removed(&mut removed).await,
        theirs,
        "not the own delete"
    );
    // A list after the watch ends must not report the own delete either.
    let before = fixture.fake.request_count(SECRETS_PATH);
    fixture.fake.drop_watches();
    eventually(|| fixture.fake.request_count(SECRETS_PATH) >= before + 2).await;
    store.insert(later.clone()).await.expect("insert");
    fixture
        .fake
        .delete("secrets", Some(NAMESPACE), &name_of(&later));
    assert_eq!(next_removed(&mut removed).await, later);
}

#[tokio::test]
async fn a_watch_that_ended_is_followed_by_a_list_that_reports_what_went_missing() {
    let (logs, _guard) = capture();
    let fixture = fixture().await;
    let (store, _watch) = fixture.watched_sessions().await;
    let mut removed = store.removed_elsewhere();
    let (id, gone) = new_record("alice", "sid-1");
    let (_, kept) = new_record("bob", "sid-2");
    store.insert(gone.clone()).await.expect("insert");
    store.insert(kept.clone()).await.expect("insert");
    let kept_secret = fixture
        .secrets()
        .get(&name_of(&kept))
        .await
        .expect("the Secret");
    let kept_data = STANDARD.encode(&kept_secret.data.unwrap_or_default()[RECORD_KEY].0);
    fixture.fake.fail_watches_with("secrets", Some(503));
    let before = fixture.fake.request_count(SECRETS_PATH);
    fixture.fake.drop_watches();
    eventually(|| fixture.fake.request_count(SECRETS_PATH) > before).await;
    // Deleted while no watch is open: only the next list can find it.
    fixture
        .fake
        .delete("secrets", Some(NAMESPACE), &name_of(&gone));
    fixture.fake.fail_watches_with("secrets", None);
    assert_eq!(next_removed(&mut removed).await, gone);
    fixture
        .fake
        .delete("secrets", Some(NAMESPACE), &name_of(&kept));
    assert_eq!(next_removed(&mut removed).await, kept, "the watch is back");
    let text = logs.text();
    assert!(
        text.contains("the session watch could not list: list failed: HTTP 503 ServiceUnavailable"),
        "the failed list is logged"
    );
    assert_holds_none(
        &text,
        &[
            REFRESH_TOKEN,
            ID_TOKEN,
            id.as_str(),
            gone.hash.as_str(),
            kept.hash.as_str(),
            &kept_data,
        ],
    );
}

#[tokio::test]
async fn a_dropped_watch_lists_again_and_reports_each_delete_once() {
    let fixture = fixture().await;
    let (store, _watch) = fixture.watched_sessions().await;
    let mut removed = store.removed_elsewhere();
    let (_, between) = new_record("alice", "sid-1");
    let (_, after) = new_record("bob", "sid-2");
    store.insert(between.clone()).await.expect("insert");
    store.insert(after.clone()).await.expect("insert");
    let before = fixture.fake.request_count(SECRETS_PATH);
    fixture.fake.drop_watches();
    // Made while the store is between two watches: its next list or its next watch reports it.
    fixture
        .fake
        .delete("secrets", Some(NAMESPACE), &name_of(&between));
    assert_eq!(next_removed(&mut removed).await, between);
    eventually(|| fixture.fake.request_count(SECRETS_PATH) >= before + 2).await;
    fixture
        .fake
        .delete("secrets", Some(NAMESPACE), &name_of(&after));
    assert_eq!(
        next_removed(&mut removed).await,
        after,
        "the first delete was reported once"
    );
}

#[tokio::test]
async fn the_sessions_gate_is_pending_until_the_first_list_and_stays_ready() {
    // This test may reach the watch's log lines first. `capture()` keeps a second dispatcher
    // registered so that cannot turn the lines off for the tests that capture them; the
    // capture here is a second guard for the same thing.
    let (_logs, _guard) = capture();
    let fixture = fixture().await;
    fixture.fake.fail_watches_with("secrets", Some(503));
    let readiness = Readiness::new();
    let store = fixture.sessions();
    let _watch = tokio::spawn(store.watch(readiness.gate(GATE_SESSIONS)));
    eventually(|| fixture.fake.request_count(SECRETS_PATH) > 0).await;
    assert_eq!(readiness.pending(), vec![GATE_SESSIONS]);
    fixture.fake.fail_watches_with("secrets", None);
    eventually(|| readiness.pending().is_empty()).await;
    fixture.fake.fail_watches_with("secrets", Some(503));
    let before = fixture.fake.request_count(SECRETS_PATH);
    fixture.fake.drop_watches();
    eventually(|| fixture.fake.request_count(SECRETS_PATH) > before).await;
    assert!(
        readiness.pending().is_empty(),
        "a gate that turned ready stays ready"
    );
}

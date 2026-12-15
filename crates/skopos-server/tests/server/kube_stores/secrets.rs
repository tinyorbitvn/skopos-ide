//! The Secret store's calls against the fake API server. Real clock: the fake answers at
//! once, and no test here waits for anything else.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::TimeDelta;
use serde_json::{json, Value};
use skopos_server::secret::SecretString;
use skopos_server::sessions::production::record::{
    secret_name, KIND_LABEL, LAST_ACTIVE_ANNOTATION, RECORD_KEY, SESSION_KIND,
};
use skopos_server::sessions::store::SessionStore;
use skopos_server::sessions::SessionRecord;

use super::fixture::{
    fixture, new_record, secret_path, start, ID_TOKEN, NAMESPACE, REFRESH_TOKEN, SECRETS_PATH,
};
use super::logs::{assert_holds_none, capture};

fn name_of(record: &SessionRecord) -> String {
    secret_name(&record.hash).expect("a valid name")
}

#[tokio::test]
async fn a_record_is_one_secret_and_reads_back_whole() {
    let fixture = fixture().await;
    let store = fixture.sessions();
    let (_, record) = new_record("alice", "sid-1");
    store.insert(record.clone()).await.expect("insert");
    assert_eq!(
        store.get(record.hash.clone()).await.expect("get"),
        Some(record.clone())
    );
    let secret = fixture
        .secrets()
        .get(&name_of(&record))
        .await
        .expect("the Secret");
    let labels = secret.metadata.labels.clone().unwrap_or_default();
    assert_eq!(
        labels.get(KIND_LABEL).map(String::as_str),
        Some(SESSION_KIND)
    );
    let data = secret.data.clone().unwrap_or_default();
    assert_eq!(
        data.keys().cloned().collect::<Vec<_>>(),
        vec![RECORD_KEY.to_string()]
    );
    let stored: Value = serde_json::from_slice(&data[RECORD_KEY].0).expect("JSON");
    assert_eq!(stored, serde_json::to_value(&record).expect("JSON"));
    let annotations = secret.metadata.annotations.clone().unwrap_or_default();
    assert_eq!(
        annotations.get(LAST_ACTIVE_ANNOTATION).map(String::as_str),
        Some("2026-12-11T09:00:00Z")
    );
}

#[tokio::test]
async fn insert_of_a_name_that_exists_is_an_error_and_changes_nothing() {
    let fixture = fixture().await;
    let store = fixture.sessions();
    let (_, record) = new_record("alice", "sid-1");
    store.insert(record.clone()).await.expect("insert");
    let mut other = record.clone();
    other.user_name = "someone-else".to_string();
    let refused = store.insert(other).await.expect_err("refused");
    assert_eq!(
        refused.to_string(),
        "the session store is unavailable: insert failed: HTTP 409 AlreadyExists"
    );
    assert_eq!(
        store.get(record.hash.clone()).await.expect("get"),
        Some(record)
    );
}

#[tokio::test]
async fn update_and_activity_interleave_in_either_order() {
    let fixture = fixture().await;
    let store = fixture.sessions();
    let later = start() + TimeDelta::seconds(61);
    for activity_first in [true, false] {
        let (_, record) = new_record("alice", "sid-1");
        store.insert(record.clone()).await.expect("insert");
        let mut refreshed = record.clone();
        refreshed.refresh_token = Some(SecretString::new("rotated-refresh"));
        refreshed.id_token = SecretString::new("rotated-id-token");
        let gap = TimeDelta::seconds(60);
        if activity_first {
            assert!(store
                .record_activity(record.hash.clone(), later, gap)
                .await
                .expect("activity"));
            assert!(store.update(refreshed.clone()).await.expect("update"));
        } else {
            assert!(store.update(refreshed.clone()).await.expect("update"));
            assert!(store
                .record_activity(record.hash.clone(), later, gap)
                .await
                .expect("activity"));
        }
        let stored = store
            .get(record.hash.clone())
            .await
            .expect("get")
            .expect("a record");
        assert_eq!(
            stored.refresh_token.as_ref().map(SecretString::expose),
            Some("rotated-refresh")
        );
        assert_eq!(stored.id_token.expose(), "rotated-id-token");
        assert_eq!(stored.last_active_at, later, "the later activity stays");
        let patches = fixture
            .fake
            .writes("PATCH", &secret_path(&name_of(&record)));
        assert_eq!(patches.len(), 2);
        let activity = json!({ "metadata": { "annotations": { LAST_ACTIVE_ANNOTATION: "2026-12-11T09:01:01Z" } } });
        for patch in &patches {
            let only_the_record = patch.body.as_object().is_some_and(|body| body.len() == 1)
                && patch.body["data"]
                    .as_object()
                    .is_some_and(|data| data.len() == 1 && data.contains_key(RECORD_KEY));
            assert!(
                only_the_record || patch.body == activity,
                "a patch names one field"
            );
        }
    }
}

#[tokio::test]
async fn activity_is_written_only_after_its_gap() {
    let fixture = fixture().await;
    let store = fixture.sessions();
    let (_, record) = new_record("alice", "sid-1");
    store.insert(record.clone()).await.expect("insert");
    let gap = TimeDelta::seconds(60);
    let at = |seconds| start() + TimeDelta::seconds(seconds);
    assert!(!store
        .record_activity(record.hash.clone(), at(30), gap)
        .await
        .expect("activity"));
    assert!(store
        .record_activity(record.hash.clone(), at(61), gap)
        .await
        .expect("activity"));
    assert!(
        !store
            .record_activity(record.hash.clone(), at(62), gap)
            .await
            .expect("activity"),
        "the stored time is a second old"
    );
    let stored = store
        .get(record.hash.clone())
        .await
        .expect("get")
        .expect("a record");
    assert_eq!(stored.last_active_at, at(61));
}

#[tokio::test]
async fn update_and_activity_of_a_deleted_secret_answer_false_and_create_nothing() {
    let fixture = fixture().await;
    let store = fixture.sessions();
    let (_, record) = new_record("alice", "sid-1");
    store.insert(record.clone()).await.expect("insert");
    fixture
        .fake
        .delete("secrets", Some(NAMESPACE), &name_of(&record));
    assert!(!store.update(record.clone()).await.expect("update"));
    assert!(!store
        .record_activity(
            record.hash.clone(),
            start() + TimeDelta::seconds(61),
            TimeDelta::seconds(60)
        )
        .await
        .expect("activity"));
    assert_eq!(store.get(record.hash.clone()).await.expect("get"), None);
    assert_eq!(
        fixture.fake.writes("POST", SECRETS_PATH).len(),
        1,
        "only the insert created a Secret"
    );
}

#[tokio::test]
async fn remove_answers_the_record_once_and_list_holds_the_rest() {
    let fixture = fixture().await;
    let store = fixture.sessions();
    let (_, alice) = new_record("alice", "sid-1");
    let (_, bob) = new_record("bob", "sid-2");
    store.insert(alice.clone()).await.expect("insert");
    store.insert(bob.clone()).await.expect("insert");
    let mut listed = store.list().await.expect("list");
    listed.sort_by(|left, right| left.subject.cmp(&right.subject));
    assert_eq!(listed, vec![alice.clone(), bob.clone()]);
    assert_eq!(
        store.remove(alice.hash.clone()).await.expect("remove"),
        Some(alice.clone())
    );
    assert_eq!(
        store.remove(alice.hash.clone()).await.expect("remove"),
        None
    );
    assert_eq!(store.list().await.expect("list"), vec![bob]);
}

#[tokio::test]
async fn a_damaged_session_secret_is_left_out_with_one_line_naming_nothing_of_it() {
    let (logs, _guard) = capture();
    let fixture = fixture().await;
    let store = fixture.sessions();
    let (_, good) = new_record("alice", "sid-1");
    store.insert(good.clone()).await.expect("insert");
    let (_, damaged) = new_record("mallory", "sid-2");
    let damaged_name = name_of(&damaged);
    let damaged_text = format!("{{\"refreshToken\":\"{REFRESH_TOKEN}\"");
    let damaged_data = STANDARD.encode(&damaged_text);
    fixture.fake.upsert(
        "secrets",
        json!({
            "metadata": {
                "name": damaged_name,
                "namespace": NAMESPACE,
                "labels": { KIND_LABEL: SESSION_KIND },
            },
            "type": "Opaque",
            "data": { RECORD_KEY: damaged_data },
        }),
    );
    assert_eq!(store.list().await.expect("list"), vec![good]);
    assert_eq!(store.get(damaged.hash.clone()).await.expect("get"), None);
    let text = logs.text();
    assert!(
        text.contains("a session Secret is left out: its record is not a session record"),
        "the line is written"
    );
    assert_holds_none(
        &text,
        &[
            REFRESH_TOKEN,
            &damaged_name,
            damaged.hash.as_str(),
            &damaged_data,
        ],
    );
}

#[tokio::test]
async fn a_failure_names_the_operation_and_the_status_and_no_secret() {
    let (logs, _guard) = capture();
    let fixture = fixture().await;
    let store = fixture.sessions();
    let (id, record) = new_record("alice", "sid-1");
    store.insert(record.clone()).await.expect("insert");
    let name = name_of(&record);
    fixture.fake.fail_writes_to("secrets", &name, Some(503));
    let mut refreshed = record.clone();
    refreshed.refresh_failures = 1;
    let refused = store
        .update(refreshed)
        .await
        .expect_err("refused")
        .to_string();
    assert_eq!(
        refused,
        "the session store is unavailable: update failed: HTTP 503 ServiceUnavailable"
    );
    fixture.fake.fail_writes_to("secrets", &name, None);
    fixture.fake.fail_watches_with("secrets", Some(503));
    let listed = store.list().await.expect_err("refused").to_string();
    assert_eq!(
        listed,
        "the session store is unavailable: list failed: HTTP 503 ServiceUnavailable"
    );
    let stored = fixture.secrets().get(&name).await.expect("the Secret");
    let data = stored.data.unwrap_or_default();
    let encoded = STANDARD.encode(&data[RECORD_KEY].0);
    let everything = format!("{refused}\n{listed}\n{}", logs.text());
    assert_holds_none(
        &everything,
        &[
            REFRESH_TOKEN,
            ID_TOKEN,
            id.as_str(),
            record.hash.as_str(),
            &encoded,
        ],
    );
}

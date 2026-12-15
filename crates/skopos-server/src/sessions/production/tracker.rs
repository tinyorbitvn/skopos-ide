//! What the session store knows of its Secrets: enough to tell a delete it made from one made
//! elsewhere, in any order of its DELETE's answer and the watch event, and to find what went
//! missing while its watch was down. Pure: the store calls it under a lock that it never holds
//! across a call to the API server.

use std::collections::{BTreeMap, BTreeSet};

use crate::sessions::SessionRecord;

struct Seen {
    record: SessionRecord,
    /// The list round during which it was last seen.
    round: u64,
}

/// This store's deletes of one name in flight.
#[derive(Default)]
struct InFlight {
    count: usize,
    /// One of them deleted the Secret.
    deleted: bool,
    /// A delete seen meanwhile, sent only when none of them happened.
    held: Option<SessionRecord>,
}

#[derive(Default)]
pub struct Tracker {
    round: u64,
    /// The round of the last `resync`.
    last_resync: u64,
    known: BTreeMap<String, Seen>,
    /// Names of deletes met (a watch event, a list that no longer holds the name, or this
    /// store's delete that happened), with the round they were met in: a write's answer that
    /// comes later is ignored. Kept until a whole list round passed after them (far longer than
    /// a write's 5 s limit while the watch runs); session names never come back, so a tombstone
    /// hides nothing new.
    tombstones: BTreeMap<String, u64>,
    /// This store's deletes in flight, by name; two `remove`s of one session (a sweep and a
    /// sign-out) may overlap, and the last of them to end decides.
    deleting: BTreeMap<String, InFlight>,
    /// This store's deletes that succeeded and whose watch event has not come yet.
    deleted_here: BTreeSet<String>,
}

impl Tracker {
    pub fn new() -> Tracker {
        Tracker::default()
    }

    /// Starts a list round, right before the list is asked for.
    pub fn begin_list(&mut self) -> u64 {
        self.round += 1;
        self.round
    }

    /// A record as it is now: written by this store, or met on the watch. A name whose delete
    /// was met already is ignored.
    pub fn seen(&mut self, name: &str, record: SessionRecord) {
        if self.tombstones.contains_key(name) {
            return;
        }
        self.known.insert(
            name.to_string(),
            Seen {
                record,
                round: self.round,
            },
        );
    }

    /// The record as last seen.
    pub fn known(&self, name: &str) -> Option<SessionRecord> {
        self.known.get(name).map(|seen| seen.record.clone())
    }

    pub fn begin_delete(&mut self, name: &str) {
        self.deleting.entry(name.to_string()).or_default().count += 1;
    }

    /// Ends one of this store's deletes; `deleted` tells whether the API server deleted the
    /// Secret for it. The last delete of a name in flight to end decides: it returns a delete
    /// from elsewhere to report, held meanwhile, when none of them happened. A delete that did
    /// not happen keeps the last look: the Secret is still there, or another one deleted it,
    /// and then the watch or the next list reports it.
    pub fn finish_delete(&mut self, name: &str, deleted: bool) -> Option<SessionRecord> {
        let flight = self.deleting.get_mut(name)?;
        flight.count = flight.count.saturating_sub(1);
        flight.deleted |= deleted;
        if flight.count > 0 {
            return None;
        }
        let flight = self.deleting.remove(name)?;
        if !flight.deleted {
            return flight.held;
        }
        self.known.remove(name);
        self.tombstones.insert(name.to_string(), self.round);
        if flight.held.is_none() {
            self.deleted_here.insert(name.to_string());
        }
        None
    }

    /// A delete met on the watch, with the record its event held if it was readable. Returns
    /// the record to report when the delete was made elsewhere.
    pub fn deleted(&mut self, name: &str, last: Option<SessionRecord>) -> Option<SessionRecord> {
        self.tombstones.insert(name.to_string(), self.round);
        let previous = self.known.remove(name).map(|seen| seen.record);
        if self.deleted_here.remove(name) {
            return None;
        }
        let record = last.or(previous);
        if let Some(flight) = self.deleting.get_mut(name) {
            if flight.held.is_none() {
                flight.held = record;
            }
            return None;
        }
        record
    }

    /// Ends list round `round`; `listed` holds every readable session Secret of the list.
    /// Returns the records gone since this store last saw them: never one this store deleted,
    /// never one written during this round, and a gone one whose delete by this store is in
    /// flight is held for `finish_delete`.
    pub fn resync(
        &mut self,
        round: u64,
        listed: BTreeMap<String, SessionRecord>,
    ) -> Vec<SessionRecord> {
        let mut gone = Vec::new();
        for (name, seen) in std::mem::take(&mut self.known) {
            if seen.round >= round {
                self.known.insert(name, seen);
                continue;
            }
            // Listed again (it is put back below), or deleted by this store.
            if listed.contains_key(&name) || self.deleted_here.contains(&name) {
                continue;
            }
            // Gone since the last look: a write's answer that comes later must not bring it
            // back.
            self.tombstones.insert(name.clone(), round);
            match self.deleting.get_mut(&name) {
                Some(flight) => {
                    if flight.held.is_none() {
                        flight.held = Some(seen.record);
                    }
                }
                None => gone.push(seen.record),
            }
        }
        // A delete whose name the list no longer holds will send no event after the list.
        self.deleted_here.retain(|name| listed.contains_key(name));
        for (name, record) in listed {
            self.known.entry(name).or_insert(Seen { record, round });
        }
        // A tombstone met before the previous resync has seen a whole list round since.
        let previous = self.last_resync;
        self.tombstones.retain(|_, met| *met >= previous);
        self.last_resync = round;
        gone
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};
    use serde_json::json;

    use super::*;
    use crate::secret::SecretString;
    use crate::sessions::SessionHash;

    /// A record whose hash is `n` in 64 hex digits, and its Secret's name.
    fn record(n: u8) -> (String, SessionRecord) {
        let text = format!("{n:064x}");
        let hash: SessionHash = serde_json::from_value(json!(text)).expect("a hash");
        let at = DateTime::<Utc>::from_timestamp(1_796_979_600, 0).expect("a time");
        let record = SessionRecord {
            hash,
            issuer: "https://issuer.test".to_string(),
            subject: format!("subject-{n}"),
            user_name: format!("user-{n}"),
            groups: Vec::new(),
            admin: false,
            sid: None,
            refresh_token: None,
            id_token: SecretString::new("id-token-secret"),
            created_at: at,
            last_active_at: at,
            ends_at: at,
            access_expires_at: at,
            refresh_at: None,
            refresh_failures: 0,
        };
        (format!("skopos-session-{text}"), record)
    }

    fn listed(records: &[&(String, SessionRecord)]) -> BTreeMap<String, SessionRecord> {
        records
            .iter()
            .map(|(name, record)| (name.clone(), record.clone()))
            .collect()
    }

    #[test]
    fn a_delete_from_elsewhere_is_reported_once() {
        let mut tracker = Tracker::new();
        let (name, record) = record(1);
        tracker.seen(&name, record.clone());
        assert_eq!(
            tracker.deleted(&name, None),
            Some(record),
            "the record as last seen"
        );
        assert_eq!(tracker.deleted(&name, None), None, "only once");
    }

    #[test]
    fn an_own_delete_is_never_reported_whichever_comes_first() {
        let mut tracker = Tracker::new();
        let (first, first_record) = record(1);
        let (second, second_record) = record(2);
        tracker.seen(&first, first_record.clone());
        tracker.seen(&second, second_record.clone());
        // The DELETE answered before its watch event came.
        tracker.begin_delete(&first);
        assert_eq!(tracker.finish_delete(&first, true), None);
        assert_eq!(tracker.deleted(&first, Some(first_record)), None);
        // The watch event came while the DELETE was in flight.
        tracker.begin_delete(&second);
        assert_eq!(tracker.deleted(&second, Some(second_record)), None);
        assert_eq!(tracker.finish_delete(&second, true), None);
        let round = tracker.begin_list();
        assert!(tracker.resync(round, BTreeMap::new()).is_empty());
    }

    #[test]
    fn a_delete_from_elsewhere_during_an_own_delete_that_failed_is_reported_after_it() {
        let mut tracker = Tracker::new();
        let (name, record) = record(1);
        tracker.seen(&name, record.clone());
        tracker.begin_delete(&name);
        assert_eq!(tracker.deleted(&name, Some(record.clone())), None, "held");
        assert_eq!(tracker.finish_delete(&name, false), Some(record));
    }

    #[test]
    fn a_list_reports_what_went_missing_since_the_last_look() {
        let mut tracker = Tracker::new();
        let first = record(1);
        let second = record(2);
        let round = tracker.begin_list();
        assert!(tracker.resync(round, listed(&[&first, &second])).is_empty());
        let round = tracker.begin_list();
        assert_eq!(
            tracker.resync(round, listed(&[&first])),
            vec![second.1.clone()]
        );
        let round = tracker.begin_list();
        assert!(
            tracker.resync(round, listed(&[&first])).is_empty(),
            "only once"
        );
    }

    #[test]
    fn a_record_written_while_a_list_runs_is_not_missing_from_it() {
        let mut tracker = Tracker::new();
        let (name, record) = record(1);
        let round = tracker.begin_list();
        tracker.seen(&name, record.clone());
        assert!(tracker.resync(round, BTreeMap::new()).is_empty());
        let round = tracker.begin_list();
        assert_eq!(tracker.resync(round, BTreeMap::new()), vec![record]);
    }

    #[test]
    fn a_record_gone_during_an_own_delete_is_reported_only_when_that_delete_failed() {
        let mut tracker = Tracker::new();
        let first = record(1);
        let second = record(2);
        let round = tracker.begin_list();
        assert!(tracker.resync(round, listed(&[&first, &second])).is_empty());
        tracker.begin_delete(&first.0);
        tracker.begin_delete(&second.0);
        let round = tracker.begin_list();
        assert!(tracker.resync(round, BTreeMap::new()).is_empty(), "held");
        assert_eq!(tracker.finish_delete(&first.0, true), None);
        assert_eq!(
            tracker.finish_delete(&second.0, false),
            Some(second.1.clone())
        );
    }

    #[test]
    fn a_record_already_gone_when_an_own_delete_ran_is_reported_by_the_next_list() {
        let mut tracker = Tracker::new();
        let entry = record(1);
        let round = tracker.begin_list();
        assert!(tracker.resync(round, listed(&[&entry])).is_empty());
        tracker.begin_delete(&entry.0);
        assert_eq!(tracker.finish_delete(&entry.0, false), None, "nothing held");
        let round = tracker.begin_list();
        assert_eq!(
            tracker.resync(round, BTreeMap::new()),
            vec![entry.1.clone()]
        );
    }

    #[test]
    fn a_write_answer_after_the_delete_does_not_bring_the_record_back() {
        let mut tracker = Tracker::new();
        let (theirs, theirs_record) = record(1);
        let (mine, mine_record) = record(2);
        // Deleted elsewhere: reported, then a late answer of a write comes.
        tracker.seen(&theirs, theirs_record.clone());
        assert_eq!(tracker.deleted(&theirs, None), Some(theirs_record.clone()));
        tracker.seen(&theirs, theirs_record);
        // Deleted by this store, its event met, then a late answer of a write comes.
        tracker.seen(&mine, mine_record.clone());
        tracker.begin_delete(&mine);
        assert_eq!(tracker.finish_delete(&mine, true), None);
        assert_eq!(tracker.deleted(&mine, Some(mine_record.clone())), None);
        tracker.seen(&mine, mine_record);
        assert_eq!(tracker.known(&theirs), None);
        assert_eq!(tracker.known(&mine), None);
        let round = tracker.begin_list();
        assert!(
            tracker.resync(round, BTreeMap::new()).is_empty(),
            "no second report"
        );
    }

    #[test]
    fn a_write_answer_after_a_list_found_the_record_gone_does_not_bring_it_back() {
        let mut tracker = Tracker::new();
        let entry = record(1);
        let round = tracker.begin_list();
        assert!(tracker.resync(round, listed(&[&entry])).is_empty());
        let round = tracker.begin_list();
        assert_eq!(
            tracker.resync(round, BTreeMap::new()),
            vec![entry.1.clone()]
        );
        tracker.seen(&entry.0, entry.1.clone());
        let round = tracker.begin_list();
        assert!(
            tracker.resync(round, BTreeMap::new()).is_empty(),
            "no second report"
        );
    }

    #[test]
    fn two_own_deletes_of_one_name_report_nothing_whichever_ends_first() {
        let mut tracker = Tracker::new();
        let (name, record) = record(1);
        tracker.seen(&name, record.clone());
        tracker.begin_delete(&name);
        tracker.begin_delete(&name);
        assert_eq!(tracker.deleted(&name, Some(record)), None, "held");
        assert_eq!(
            tracker.finish_delete(&name, false),
            None,
            "the other is in flight"
        );
        assert_eq!(tracker.finish_delete(&name, true), None);
        let round = tracker.begin_list();
        assert!(tracker.resync(round, BTreeMap::new()).is_empty());
    }

    #[test]
    fn the_last_known_record_stays_until_its_delete_ends() {
        let mut tracker = Tracker::new();
        let (name, record) = record(1);
        tracker.seen(&name, record.clone());
        tracker.begin_delete(&name);
        assert_eq!(tracker.known(&name), Some(record));
        assert_eq!(tracker.finish_delete(&name, true), None);
        assert_eq!(tracker.known(&name), None);
    }
}

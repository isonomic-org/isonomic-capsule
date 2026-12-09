// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The record of used one-use approvals: one use each, kept across a
//! restart until the approval expires, and refusing whenever it cannot be
//! read or written.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};

use capsule_core::ManualClock;
use id_check::{verify_approval, ApprovalError, Approvals, Context, Request};
use id_core::Digest;
use id_grants::{Action, Approval, ApprovalId, Grant};
use id_resource::Selector;
use id_testkit::TestWorld;
use identity::approvals::{Refused, UsedApprovals, SWEEP_EVERY, SWEEP_SLACK_SECS};

const NOW: i64 = 1_800_000_000;
const SLACK: i64 = SWEEP_SLACK_SECS as i64;

fn db(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("registry.db")
}

fn id(n: u8) -> ApprovalId {
    Digest::from_bytes([n; 32])
}

fn open(path: &Path, now: i64) -> UsedApprovals {
    UsedApprovals::open(path, Arc::new(ManualClock::at(now))).expect("open")
}

fn drop_table(path: &Path) {
    let conn = rusqlite::Connection::open(path).expect("open");
    conn.execute_batch("DROP TABLE id_approvals_used")
        .expect("drop");
}

#[test]
fn a_second_use_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let used = open(&db(&dir), NOW);
    assert!(!used.is_used(&id(1)));
    used.record(&id(1), NOW as u64 + 60).expect("first use");
    assert!(used.is_used(&id(1)));
    assert!(matches!(
        used.record(&id(1), NOW as u64 + 60),
        Err(Refused::Used)
    ));
    assert!(!used.is_used(&id(2)), "another approval is untouched");
    used.record(&id(2), NOW as u64 + 60)
        .expect("another approval");
}

#[test]
fn of_two_threads_using_one_approval_exactly_one_goes() {
    let dir = tempfile::tempdir().unwrap();
    let used = open(&db(&dir), NOW);
    for round in 0..20u8 {
        let start = Arc::new(Barrier::new(2));
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let used = used.clone();
                let start = Arc::clone(&start);
                std::thread::spawn(move || {
                    start.wait();
                    used.record(&id(round), NOW as u64 + 60)
                })
            })
            .collect();
        let answers: Vec<_> = threads
            .into_iter()
            .map(|t| test_support::bound::join_within("a use to be recorded", t))
            .collect();
        let went = answers.iter().filter(|a| a.is_ok()).count();
        let replays = answers
            .iter()
            .filter(|a| matches!(a, Err(Refused::Used)))
            .count();
        assert_eq!((went, replays), (1, 1), "round {round}: {answers:?}");
    }
}

#[test]
fn a_use_is_kept_when_the_store_is_opened_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = db(&dir);
    let used = open(&path, NOW);
    used.record(&id(7), NOW as u64 + 3600).expect("first use");
    drop(used);

    let used = open(&path, NOW + 60);
    assert!(used.is_used(&id(7)));
    assert!(matches!(
        used.record(&id(7), NOW as u64 + 3600),
        Err(Refused::Used)
    ));
}

#[test]
fn opening_sweeps_only_rows_expired_by_more_than_the_slack() {
    let dir = tempfile::tempdir().unwrap();
    let path = db(&dir);
    let used = open(&path, NOW);
    used.record(&id(1), NOW as u64 + 10).unwrap();
    used.record(&id(2), NOW as u64 + 20).unwrap();
    used.record(&id(3), NOW as u64 + 30).unwrap();
    used.record(&id(4), u64::MAX).unwrap();
    drop(used);

    // Expired, but within the slack: every row stays.
    let used = open(&path, NOW + 20);
    for n in 1..=4 {
        assert!(used.contains(&id(n)).unwrap(), "{n} swept too soon");
    }
    drop(used);

    // A slack past approval 2's expiry: 1 and 2 go, 3 and 4 stay.
    let used = open(&path, NOW + 20 + SLACK);
    assert!(!used.contains(&id(1)).unwrap());
    assert!(!used.contains(&id(2)).unwrap());
    assert!(used.contains(&id(3)).unwrap());
    assert!(used.contains(&id(4)).unwrap());
    drop(used);

    // A clock that has not moved sweeps nothing more.
    let used = open(&path, NOW + 20 + SLACK);
    assert!(used.contains(&id(3)).unwrap());
    assert!(used.contains(&id(4)).unwrap());
}

/// The store is opened, and swept, after the approval expired; then the
/// clock is stepped back to before its expiry. The row is still there, so
/// the approval, unexpired again by that clock, is still a second use.
#[test]
fn a_clock_stepped_back_does_not_bring_a_used_approval_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = db(&dir);
    let clock = Arc::new(ManualClock::at(NOW));
    let used = UsedApprovals::open(&path, clock.clone()).unwrap();
    used.record(&id(9), NOW as u64 + 60).unwrap();
    drop(used);

    clock.set(NOW + 60 + SLACK - 1);
    let used = UsedApprovals::open(&path, clock.clone()).unwrap();
    assert_eq!(used.sweep().unwrap(), 0);
    clock.set(NOW + 30);
    assert!(used.is_used(&id(9)));
    assert!(matches!(
        used.record(&id(9), NOW as u64 + 60),
        Err(Refused::Used)
    ));
}

#[test]
fn rows_are_swept_every_so_many_records_too() {
    let dir = tempfile::tempdir().unwrap();
    let path = db(&dir);
    let clock = Arc::new(ManualClock::at(NOW));
    let used = UsedApprovals::open(&path, clock.clone()).unwrap();
    used.record(&id(0), NOW as u64 + 1).unwrap();
    clock.set(NOW + 1 + SLACK);
    // The first record was the first of the count: the sweep runs on the
    // record that makes it `SWEEP_EVERY`.
    for n in 1..SWEEP_EVERY - 1 {
        used.record(&big(n), u64::MAX).unwrap();
    }
    assert!(used.contains(&id(0)).unwrap(), "swept before its turn");
    used.record(&big(SWEEP_EVERY), u64::MAX).unwrap();
    assert!(!used.contains(&id(0)).unwrap(), "not swept");
    assert!(used.contains(&big(1)).unwrap());
}

fn big(n: u64) -> ApprovalId {
    let mut bytes = [0xff; 32];
    bytes[..8].copy_from_slice(&n.to_be_bytes());
    Digest::from_bytes(bytes)
}

#[test]
fn a_record_that_cannot_be_read_or_written_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let path = db(&dir);
    let used = open(&path, NOW);
    used.record(&id(1), NOW as u64 + 60).unwrap();
    drop_table(&path);

    assert!(used.contains(&id(2)).is_err());
    assert!(used.is_used(&id(2)), "unreadable counts as used");
    assert!(matches!(
        used.record(&id(2), NOW as u64 + 60),
        Err(Refused::Store(_))
    ));
    drop(used);

    // Opening cannot sweep a table that is not there, and says so.
    assert!(UsedApprovals::open(&path, Arc::new(ManualClock::at(NOW))).is_err());
}

#[test]
fn a_registry_that_cannot_be_opened_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let path = db(&dir);
    std::fs::create_dir(&path).unwrap();
    assert!(UsedApprovals::open(&path, Arc::new(ManualClock::at(NOW))).is_err());
}

#[test]
fn a_signed_approval_is_accepted_once_and_refused_after() {
    let now = NOW as u64;
    let mut world = TestWorld::new();
    let person = world.principal("person");
    let app = world.principal("app");
    let folder = world.resource(&person, None, &[]);
    let doc = world.resource(&person, Some(folder.id), &[]);
    let write = Action::new("write").unwrap();
    let grant = Grant::from_owner(
        person.id.clone(),
        app.id.clone(),
        Selector::Tree(folder.id),
        [write.clone()],
    )
    .until(now + 3600)
    .asking_first()
    .sign(&person.key)
    .unwrap();
    let chain = [grant.clone()];
    let request = Request {
        principal: &app.id,
        action: &write,
        resource: &doc.id,
        proof: &chain,
        context: Context::at(now),
    };
    let yes = Approval::new(
        person.id.clone(),
        app.id.clone(),
        write.clone(),
        doc.id,
        grant.id(),
        now + 60,
    )
    .sign(&person.key)
    .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let path = db(&dir);
    let used = open(&path, NOW);
    let id = verify_approval(&request, &yes, &world, &used).expect("approves");
    used.record(&id, yes.approval().expires).expect("first use");

    // The same approval again, also after a restart, is a second use.
    assert_eq!(
        verify_approval(&request, &yes, &world, &used),
        Err(ApprovalError::Used)
    );
    drop(used);
    let used = open(&path, NOW + 30);
    assert_eq!(
        verify_approval(&request, &yes, &world, &used),
        Err(ApprovalError::Used)
    );
    assert!(matches!(
        used.record(&id, yes.approval().expires),
        Err(Refused::Used)
    ));

    // A record that cannot be read refuses an approval never used.
    let fresh = Approval::new(
        person.id.clone(),
        app.id.clone(),
        write.clone(),
        doc.id,
        grant.id(),
        now + 60,
    )
    .sign(&person.key)
    .unwrap();
    drop_table(&path);
    assert_eq!(
        verify_approval(&request, &fresh, &world, &used),
        Err(ApprovalError::Used)
    );
}

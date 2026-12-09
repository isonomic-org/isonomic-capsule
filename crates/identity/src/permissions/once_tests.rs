// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! "Allow once" as signed one-use approvals: each wrong approval refused,
//! one use only, never a rescue from a deny, asked again after a restart,
//! and acting interleaved with a revoke at fixed points.

use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::thread;

use capsule_core::ManualClock;
use id_check::ApprovalError;
use id_grants::{Action, Approval, SignedApproval};
use isonomic_proto::agents::kits::{Effect, GrantAnswer, Remember, Scope, ScopeKind};
use isonomic_proto::agents::{AppId, CallId, SessionId};

use super::answers::{context, Approved};
use super::once::{spend, NotSpent, ONCE_FOR_SECS};
use super::store::Held;
use super::{Permissions, Point, ANY};
use crate::world::CapsuleWorld;
use crate::{memory_backend, IdentityService, Person};

const CHAT: &str = "com.isonomic.chat";
const NOTES: &str = "com.isonomic.notes";
const NOW: i64 = 1_800_000_000;
const WRITE: Effect = Effect::ModifiesData;
const ACT: Effect = Effect::ActsOutward;

struct World {
    dir: tempfile::TempDir,
    clock: Arc<ManualClock>,
    p: Permissions,
}

fn service(dir: &std::path::Path, clock: Arc<ManualClock>) -> Permissions {
    let key = "dddddddddddddddddddddddddddddddd";
    let person = Person::new(dir, key, memory_backend(), clock);
    IdentityService::new(person).permissions()
}

/// Chat holds write on two folders, asking first, and read on the first.
fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let p = service(dir.path(), Arc::clone(&clock));
    p.issue(CHAT, &WRITE, &folder(1), true).unwrap();
    p.issue(CHAT, &WRITE, &folder(2), true).unwrap();
    p.issue(CHAT, &Effect::ReadsPrivateData, &folder(1), false)
        .unwrap();
    p.issue(NOTES, &WRITE, &folder(1), true).unwrap();
    World { dir, clock, p }
}

fn scope(kind: ScopeKind, id: &str) -> Scope {
    Scope {
        kind,
        id: id.into(),
        label: id.into(),
    }
}

fn folder(n: u8) -> Scope {
    scope(ScopeKind::Folder, &format!("folder-{n}"))
}

fn chat() -> AppId {
    AppId::from(CHAT)
}

fn s(name: &str) -> SessionId {
    SessionId::from(name)
}

fn call(name: &str) -> CallId {
    CallId::from(name)
}

fn denied(answer: GrantAnswer) -> bool {
    matches!(answer, GrantAnswer::Deny(_))
}

/// How many approvals are recorded as used.
fn used_rows(w: &World) -> i64 {
    let conn = rusqlite::Connection::open(w.dir.path().join("registry.db")).unwrap();
    conn.query_row("SELECT count(*) FROM id_approvals_used", [], |r| r.get(0))
        .unwrap()
}

/// Chat's standing grant of `effect` on `scope`.
fn grant(p: &Permissions, app: &str, effect: &Effect, scope: &Scope) -> Held {
    let found = p.with(|open| {
        let held = open.grants.iter().find(|g| {
            g.app == app && g.effect == *effect && g.scope.id == scope.id && !g.remembered
        });
        held.cloned()
    });
    found.unwrap().expect("no such grant")
}

/// The approval held for `call` of session `s1`, minted by allowing once.
fn minted(p: &Permissions, on: &Scope, id: &str) -> SignedApproval {
    let signed = p.approve_once(&chat(), &s("s1"), &WRITE, on, &call(id));
    let signed = signed.unwrap().expect("signed");
    let kept = p.with(|open| {
        let holds = open.minted.get(&(s("s1"), call(id))).expect("held");
        let m = holds.iter().find(|m| m.approval_for_tests().id() == signed);
        m.expect("held by its id").approval_for_tests().clone()
    });
    kept.unwrap()
}

/// Sign an approval as the person, as `edit` changes it.
fn signed(p: &Permissions, edit: impl FnOnce(&mut Approval)) -> SignedApproval {
    let g = grant(p, CHAT, &WRITE, &folder(1));
    let (person, signer) = p.0.person.signer().unwrap();
    let caller = p.0.apps.principal(CHAT).unwrap();
    let write = Action::new("write").unwrap();
    let now = p.0.person.now();
    let expires = now + ONCE_FOR_SECS;
    let mut body = Approval::new(person, caller, write, g.resource, g.grant.id(), expires);
    edit(&mut body);
    body.sign(&signer).unwrap()
}

/// Spend `approval` for chat's write under the grant `held`, as `act` does.
fn try_spend(p: &Permissions, held: &Held, approval: &SignedApproval) -> Result<(), NotSpent> {
    let before = p.before(&WRITE).unwrap();
    let caller = p.0.apps.principal(CHAT).unwrap();
    let spent = p.with(|open| {
        let used = open.used(&p.0).unwrap();
        let world = CapsuleWorld {
            logs: p.0.person.logs(),
            resources: &before.resources,
            revoked: &open.revoked,
        };
        let request = id_check::Request {
            principal: &caller,
            action: &before.action,
            resource: &held.resource,
            proof: std::slice::from_ref(&held.grant),
            context: context(before.now, Approved::No),
        };
        spend(&request, approval, &world, &used).map(|_| ())
    });
    spent.unwrap()
}

fn refused(result: Result<(), NotSpent>) -> ApprovalError {
    match result {
        Err(NotSpent::Approval(e)) => e,
        other => panic!("not refused by the check: {other:?}"),
    }
}

#[test]
fn allow_once_allows_one_use_and_leaves_nothing() {
    let w = world();
    let (chat, s1) = (chat(), s("s1"));
    assert_eq!(w.p.check(&chat, &s1, &WRITE, &folder(1)), GrantAnswer::Ask);
    assert_eq!(
        w.p.act(&chat, &s1, &WRITE, &folder(1), &call("c1")),
        GrantAnswer::Ask
    );

    assert!(w
        .p
        .approve_once(&chat, &s1, &WRITE, &folder(1), &call("c1"))
        .unwrap()
        .is_some());
    // The answer is for that call alone.
    assert_eq!(
        w.p.act(&chat, &s1, &WRITE, &folder(1), &call("c2")),
        GrantAnswer::Ask
    );
    assert_eq!(
        w.p.act(&chat, &s1, &WRITE, &folder(1), &call("c1")),
        GrantAnswer::Allow
    );
    assert_eq!(used_rows(&w), 1);
    // Used: nothing is left after it, not in memory and not for the check.
    assert!(w.p.with(|open| open.minted.is_empty()).unwrap());
    assert_eq!(
        w.p.act(&chat, &s1, &WRITE, &folder(1), &call("c1")),
        GrantAnswer::Ask
    );
    assert_eq!(w.p.check(&chat, &s1, &WRITE, &folder(1)), GrantAnswer::Ask);
    assert!(w
        .p
        .held(&chat, &s1)
        .iter()
        .all(|h| h.ask_first || h.effect != WRITE));

    // An allowed use needs no approval and records none.
    let read = Effect::ReadsPrivateData;
    assert_eq!(
        w.p.act(&chat, &s1, &read, &folder(1), &call("c3")),
        GrantAnswer::Allow
    );
    // Nothing asks first for it: there is nothing to approve.
    assert!(!w
        .p
        .approve_once(&chat, &s1, &read, &folder(1), &call("c4"))
        .unwrap()
        .is_some());
    assert_eq!(used_rows(&w), 1);
}

#[test]
fn each_wrong_approval_is_refused() {
    let w = world();
    let p = &w.p;
    let held = grant(p, CHAT, &WRITE, &folder(1));
    let notes = p.0.apps.principal(NOTES).unwrap();
    let other = grant(p, CHAT, &WRITE, &folder(2));

    let wrong_caller = signed(p, |a| a.caller = notes.clone());
    assert_eq!(
        refused(try_spend(p, &held, &wrong_caller)),
        ApprovalError::WrongCaller
    );
    let wrong_action = signed(p, |a| a.action = Action::new("read").unwrap());
    assert_eq!(
        refused(try_spend(p, &held, &wrong_action)),
        ApprovalError::WrongAction
    );
    let wrong_resource = signed(p, |a| a.resource = other.resource);
    assert_eq!(
        refused(try_spend(p, &held, &wrong_resource)),
        ApprovalError::WrongResource
    );
    let wrong_chain = signed(p, |a| a.leaf = other.grant.id());
    assert_eq!(
        refused(try_spend(p, &held, &wrong_chain)),
        ApprovalError::WrongChain
    );

    let late = minted(p, &folder(1), "late");
    w.clock.advance(ONCE_FOR_SECS as i64);
    assert_eq!(refused(try_spend(p, &held, &late)), ApprovalError::Expired);
    // Expired by the clock at the moment of acting, too.
    assert_eq!(
        p.act(&chat(), &s("s1"), &WRITE, &folder(1), &call("late")),
        GrantAnswer::Ask
    );

    let good = minted(p, &folder(1), "good");
    try_spend(p, &held, &good).expect("the right approval is spent");
    // A replay: the same approval again.
    assert_eq!(refused(try_spend(p, &held, &good)), ApprovalError::Used);

    let after = minted(p, &folder(1), "after");
    p.revoke_on(CHAT, &folder(1)).unwrap();
    assert!(matches!(
        refused(try_spend(p, &held, &after)),
        ApprovalError::Proof(_)
    ));
    // None of the refused ones was recorded.
    assert_eq!(used_rows(&w), 1);
}

#[test]
fn an_approval_never_rescues_a_deny() {
    let w = world();
    let (chat, s1) = (chat(), s("s1"));
    // Another app's call is not this one's.
    let notes = AppId::from(NOTES);
    assert!(w
        .p
        .approve_once(&chat, &s1, &WRITE, &folder(1), &call("c0"))
        .unwrap()
        .is_some());
    assert_eq!(
        w.p.act(&notes, &s1, &WRITE, &folder(1), &call("c0")),
        GrantAnswer::Ask
    );
    assert!(w
        .p
        .approve_once(&chat, &s1, &WRITE, &folder(1), &call("c1"))
        .unwrap()
        .is_some());
    w.p.revoke_on(CHAT, &folder(1)).unwrap();
    assert!(denied(w.p.act(&chat, &s1, &WRITE, &folder(1), &call("c1"))));

    // An approval held for a call names its folder: on a folder no grant
    // covers, the call is denied, and the approval is gone with the use.
    assert!(w
        .p
        .approve_once(&chat, &s1, &WRITE, &folder(2), &call("c2"))
        .unwrap()
        .is_some());
    assert!(denied(w.p.act(&chat, &s1, &WRITE, &folder(3), &call("c2"))));
    assert_eq!(
        w.p.act(&chat, &s1, &WRITE, &folder(2), &call("c2")),
        GrantAnswer::Ask
    );
    assert_eq!(used_rows(&w), 0);
}

/// The approval is recorded as used and the engine stops before acting.
/// After the restart nothing is held for the call, so the person is asked
/// again, and the approval itself is a second use.
#[test]
fn a_restart_between_record_and_act_asks_again() {
    let w = world();
    let held = grant(&w.p, CHAT, &WRITE, &folder(1));
    let approval = minted(&w.p, &folder(1), "c1");
    try_spend(&w.p, &held, &approval).expect("recorded");
    drop(w.p);

    let p = service(w.dir.path(), Arc::clone(&w.clock));
    assert_eq!(
        p.act(&chat(), &s("s1"), &WRITE, &folder(1), &call("c1")),
        GrantAnswer::Ask
    );
    assert_eq!(
        refused(try_spend(&p, &held, &approval)),
        ApprovalError::Used
    );
    let w = World { p, ..w };
    assert_eq!(used_rows(&w), 1);
}

/// "Allow for this chat" signs nothing: it covers the same act on the same
/// folder or site, in that session only.
#[test]
fn allow_for_this_chat_covers_the_same_folder_or_site_only() {
    let w = world();
    let (chat, s1, s2) = (chat(), s("s1"), s("s2"));
    w.p.remember(&chat, &s1, &WRITE, &folder(1), &Remember::Session);
    assert_eq!(
        w.p.act(&chat, &s1, &WRITE, &folder(1), &call("c1")),
        GrantAnswer::Allow
    );
    assert_eq!(w.p.check(&chat, &s1, &WRITE, &folder(2)), GrantAnswer::Ask);
    assert_eq!(w.p.check(&chat, &s2, &WRITE, &folder(1)), GrantAnswer::Ask);

    w.p.issue(CHAT, &ACT, &scope(ScopeKind::Site, ANY), true)
        .unwrap();
    let (here, there) = (
        scope(ScopeKind::Site, "example.org"),
        scope(ScopeKind::Site, "example.net"),
    );
    w.p.remember(&chat, &s1, &ACT, &here, &Remember::Session);
    assert_eq!(w.p.check(&chat, &s1, &ACT, &here), GrantAnswer::Allow);
    assert_eq!(w.p.check(&chat, &s1, &ACT, &there), GrantAnswer::Ask);
    assert_eq!(w.p.check(&chat, &s2, &ACT, &here), GrantAnswer::Ask);
    // Once, on a site: the approval names the web grant's resource.
    assert!(w
        .p
        .approve_once(&chat, &s2, &ACT, &there, &call("c2"))
        .unwrap()
        .is_some());
    assert_eq!(
        w.p.act(&chat, &s2, &ACT, &here, &call("c2")),
        GrantAnswer::Ask
    );
    assert_eq!(used_rows(&w), 0);
}

type Hook = Arc<dyn Fn(Point) + Send + Sync>;

/// Stop at `at` until told to go.
fn stop_at(
    p: &Permissions,
    at: Point,
) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
    let (reached, here) = channel();
    let (go, wait) = channel::<()>();
    let wait = Mutex::new(wait);
    let hook: Hook = Arc::new(move |point| {
        if point == at {
            reached.send(()).unwrap();
            wait.lock().unwrap().recv().unwrap();
        }
    });
    *p.0.permissions.hook.lock().unwrap() = Some(hook);
    (here, go)
}

/// A revoke holds the lock while the call waits to act: it acts after the
/// revoke, is denied, and its approval is not used.
#[test]
fn a_call_waiting_on_a_revoke_is_denied() {
    let w = world();
    assert!(w
        .p
        .approve_once(&chat(), &s("s1"), &WRITE, &folder(1), &call("c1"))
        .unwrap()
        .is_some());
    let (here, go) = stop_at(&w.p, Point::Acting);
    let answer = thread::scope(|scope| {
        let kept = w.p.open().unwrap();
        let acting = scope.spawn(|| w.p.act(&chat(), &s("s1"), &WRITE, &folder(1), &call("c1")));
        here.recv().unwrap();
        go.send(()).unwrap();
        // The call is about to take the lock; the revoke holds it.
        let mut kept = kept;
        let open = kept.as_mut().unwrap();
        open.revoke(&w.p.0, |g| g.scope.id == "folder-1" && g.app == CHAT)
            .unwrap();
        drop(kept);
        acting.join().unwrap()
    });
    assert!(denied(answer.clone()), "{answer:?}");
    assert_eq!(used_rows(&w), 0);
}

/// The call has recorded its approval and holds the lock when the person
/// revokes: the revoke waits, the call acts, and the revoke ends the
/// grant for every later call.
#[test]
fn a_revoke_waiting_on_a_spent_call_ends_the_grant_after_it() {
    let w = world();
    assert!(w
        .p
        .approve_once(&chat(), &s("s1"), &WRITE, &folder(1), &call("c1"))
        .unwrap()
        .is_some());
    let (here, go) = stop_at(&w.p, Point::Spent);
    let answer = thread::scope(|scope| {
        let acting = scope.spawn(|| w.p.act(&chat(), &s("s1"), &WRITE, &folder(1), &call("c1")));
        here.recv().unwrap();
        let p = w.p.clone();
        let revoking = scope.spawn(move || p.revoke_on(CHAT, &folder(1)));
        go.send(()).unwrap();
        let answer = acting.join().unwrap();
        revoking.join().unwrap().unwrap();
        answer
    });
    assert_eq!(answer, GrantAnswer::Allow);
    assert_eq!(used_rows(&w), 1);
    *w.p.0.permissions.hook.lock().unwrap() = None;
    let later =
        w.p.approve_once(&chat(), &s("s1"), &WRITE, &folder(1), &call("c2"));
    assert!(later.unwrap().is_none(), "approved under a revoked grant");
    assert!(denied(w.p.act(
        &chat(),
        &s("s1"),
        &WRITE,
        &folder(1),
        &call("c2")
    )));
}

/// Two answers to one call: the host refuses the first after the second
/// was signed. Withdrawing the first leaves the second, which the call
/// then uses, once; the first, still held, is never used with it.
#[test]
fn a_withdrawn_answer_leaves_another_answer_to_the_call() {
    let w = world();
    let (chat, s1, c1) = (chat(), s("s1"), call("c1"));
    let first = w.p.approve_once(&chat, &s1, &WRITE, &folder(1), &c1);
    let first = first.unwrap().expect("signed");
    let second = w.p.approve_once(&chat, &s1, &WRITE, &folder(1), &c1);
    let second = second.unwrap().expect("signed");
    assert_ne!(first, second);
    w.p.withdraw_once(&s1, &c1, &first);
    assert!(
        w.p.holds_once(&s1, &c1),
        "the second answer was withdrawn too"
    );
    // Withdrawing an id that is not held changes nothing.
    w.p.withdraw_once(&s1, &c1, &first);
    assert!(w.p.holds_once(&s1, &c1));
    assert_eq!(
        w.p.act(&chat, &s1, &WRITE, &folder(1), &c1),
        GrantAnswer::Allow
    );
    assert!(!w.p.holds_once(&s1, &c1));
    assert_eq!(used_rows(&w), 1);

    // Both held: the call spends one and drops the other.
    w.p.approve_once(&chat, &s1, &WRITE, &folder(1), &call("c2"))
        .unwrap();
    w.p.approve_once(&chat, &s1, &WRITE, &folder(1), &call("c2"))
        .unwrap();
    assert_eq!(
        w.p.act(&chat, &s1, &WRITE, &folder(1), &call("c2")),
        GrantAnswer::Allow
    );
    assert_eq!(
        w.p.act(&chat, &s1, &WRITE, &folder(1), &call("c2")),
        GrantAnswer::Ask
    );
    assert_eq!(used_rows(&w), 2);
}

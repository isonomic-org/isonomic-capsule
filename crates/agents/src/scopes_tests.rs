// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::atomic::{AtomicI64, Ordering};

use broker::TokenKey;
use isonomic_proto::{Capabilities, Manifest};
use registry::GrantStore;

use super::*;

#[derive(Default)]
struct Manual(AtomicI64);

impl Clock for Manual {
    fn now_unix(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }

    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.0.load(Ordering::SeqCst).max(0) as u64)
    }
}

fn manifest(id: &str) -> Manifest {
    Manifest {
        id: id.into(),
        name: "Chat".into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities::default(),
        schemas: vec![],
    }
}

fn session(id: &str) -> SessionId {
    serde_json::from_value(serde_json::json!(id)).unwrap()
}

fn approval(id: &str) -> ApprovalId {
    serde_json::from_value(serde_json::json!(id)).unwrap()
}

fn setup() -> (Arc<Apps>, Arc<Manual>, EngineScopes) {
    let apps = Arc::new(Apps::new(
        GrantStore::in_memory().unwrap(),
        TokenKey::fixed([9; 32]),
    ));
    let clock = Arc::new(Manual::default());
    let scopes = EngineScopes::new(Arc::clone(&apps), clock.clone());
    (apps, clock, scopes)
}

#[test]
fn a_token_resolves_to_its_first_party_app_and_a_forged_one_to_nothing() {
    let (apps, _, scopes) = setup();
    let token = apps.grant(&manifest("com.isonomic.chat")).unwrap();
    let caller = scopes
        .resolve(&CapabilityToken(token.as_str().to_string()))
        .unwrap();
    assert_eq!(
        caller,
        Caller::app("com.isonomic.chat", AppKind::FirstParty)
    );
    let forged = scopes.resolve(&CapabilityToken("tok-forged".into()));
    assert_eq!(forged, Err(HostError::Unauthorized));
}

#[test]
fn a_user_action_works_once_for_its_caller_and_approval_only() {
    let (_, _, scopes) = setup();
    let chat = Caller::app("com.isonomic.chat", AppKind::FirstParty);
    let notes = Caller::app("com.isonomic.notes", AppKind::FirstParty);
    let (a, b) = (approval("apr_1"), approval("apr_2"));
    let s1 = session("ses_1");

    let token = scopes
        .mint(&chat, &s1, Target::Approval(a.clone()))
        .unwrap();
    assert!(scopes.verify_user_action(&chat, &token, &s1, &a));
    assert!(
        !scopes.verify_user_action(&chat, &token, &s1, &a),
        "used twice"
    );

    let token = scopes
        .mint(&chat, &s1, Target::Approval(a.clone()))
        .unwrap();
    assert!(
        !scopes.verify_user_action(&chat, &token, &s1, &b),
        "another approval"
    );
    assert!(
        !scopes.verify_user_action(&chat, &token, &s1, &a),
        "spent by the wrong try"
    );

    let token = scopes
        .mint(&chat, &s1, Target::Approval(a.clone()))
        .unwrap();
    assert!(
        !scopes.verify_user_action(&notes, &token, &s1, &a),
        "another caller"
    );
    let shell = scopes
        .mint(&Caller::shell(), &s1, Target::Approval(a.clone()))
        .unwrap();
    assert!(scopes.verify_user_action(&Caller::shell(), &shell, &s1, &a));
    let forged = UserActionToken("0".repeat(64));
    assert!(!scopes.verify_user_action(&chat, &forged, &s1, &a));
}

#[test]
fn a_user_action_expires() {
    let (_, clock, scopes) = setup();
    let chat = Caller::app("com.isonomic.chat", AppKind::FirstParty);
    let a = approval("apr_1");
    let s1 = session("ses_1");
    let token = scopes
        .mint(&chat, &s1, Target::Approval(a.clone()))
        .unwrap();
    clock.0.store(USER_ACTION_TTL_SECS, Ordering::SeqCst);
    assert!(!scopes.verify_user_action(&chat, &token, &s1, &a));
    let fresh = scopes
        .mint(&chat, &s1, Target::Approval(a.clone()))
        .unwrap();
    clock
        .0
        .fetch_add(USER_ACTION_TTL_SECS - 1, Ordering::SeqCst);
    assert!(scopes.verify_user_action(&chat, &fresh, &s1, &a));
}

#[test]
fn a_user_action_is_bound_to_its_session() {
    let (_, _, scopes) = setup();
    let chat = Caller::app("com.isonomic.chat", AppKind::FirstParty);
    let a = approval("apv_0001");
    // The same approval id in two sessions: a token for one is no good
    // for the other.
    let token = scopes
        .mint(&chat, &session("ses_1"), Target::Approval(a.clone()))
        .unwrap();
    assert!(!scopes.verify_user_action(&chat, &token, &session("ses_2"), &a));
    let token = scopes
        .mint(&chat, &session("ses_1"), Target::Approval(a.clone()))
        .unwrap();
    assert!(scopes.verify_user_action(&chat, &token, &session("ses_1"), &a));
}

#[test]
fn a_token_for_one_kind_of_target_acts_on_no_other() {
    let (_, _, scopes) = setup();
    let chat = Caller::app("com.isonomic.chat", AppKind::FirstParty);
    let s1 = session("ses_1");
    let kinds = [
        Target::Approval(approval("x")),
        Target::Question("x".into()),
        Target::Result("x".into()),
        Target::Action("x".into()),
    ];
    for minted in &kinds {
        for other in &kinds {
            let token = scopes.mint(&chat, &s1, minted.clone()).unwrap();
            let good = scopes.verify_action(&chat, &token, &s1, other);
            assert_eq!(good, minted == other, "{minted:?} on {other:?}");
        }
    }
}

/// The host asks for an approval as its card showed it; the approval's own
/// token decides it, and decides no other approval.
#[test]
fn an_approval_token_decides_that_approval_as_shown() {
    let (_, _, scopes) = setup();
    let chat = Caller::app("com.isonomic.chat", AppKind::FirstParty);
    let s1 = session("ses_1");
    let shown = |id: &str| Target::Shown {
        approval: approval(id),
        digest: "d".into(),
    };
    let token = scopes
        .mint(&chat, &s1, Target::Approval(approval("x")))
        .unwrap();
    assert!(!scopes.verify_action(&chat, &token, &s1, &shown("y")));
    let token = scopes
        .mint(&chat, &s1, Target::Approval(approval("x")))
        .unwrap();
    assert!(scopes.verify_action(&chat, &token, &s1, &shown("x")));
}

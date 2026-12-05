// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The channel store: ids, message order, who is owed a delivery, final
//! states, the relay's one write, and what a reopen keeps.

use super::*;

fn s(id: &str) -> SessionId {
    SessionId::new(id)
}

fn person(text: &str) -> NewMessage<'_> {
    NewMessage {
        author: &Author::Person,
        text,
        hops: 0,
        reply_to: None,
        at: 100,
    }
}

fn owed_to(store: &ChannelStore, state: &str) -> Vec<(u64, String)> {
    store
        .owed(&[state])
        .unwrap()
        .into_iter()
        .map(|o| (o.message.seq, o.session.as_str().to_string()))
        .collect()
}

#[test]
fn channels_get_sequential_ids_and_messages_sequential_seqs() {
    let store = ChannelStore::in_memory().unwrap();
    let a = store.create("com.isonomic.chat", "Trip", 1).unwrap();
    let b = store.create("com.isonomic.notes", "Notes", 2).unwrap();
    assert_eq!(a.id.0, "chn_000001");
    assert_eq!(b.id.0, "chn_000002");
    assert_eq!(store.channel(&b.id).unwrap(), b);
    assert_eq!(
        store.channel(&ChannelId("chn_000009".into())),
        Err(ChannelError::NotFound)
    );
    for text in ["one", "two", "three"] {
        store.post(&a.id, &person(text)).unwrap();
    }
    store.post(&b.id, &person("elsewhere")).unwrap();
    let read = store.read(&a.id, 1, 10).unwrap();
    let seqs: Vec<_> = read.iter().map(|m| (m.seq, m.text.as_str())).collect();
    assert_eq!(seqs, [(2, "two"), (3, "three")]);
    assert_eq!(store.read(&a.id, 0, 1).unwrap().len(), 1);
    assert_eq!(store.message(&b.id, 1).unwrap().text, "elsewhere");
}

#[test]
fn every_member_but_the_author_is_owed_a_message() {
    let store = ChannelStore::in_memory().unwrap();
    let c = store.create("com.isonomic.chat", "Team", 1).unwrap().id;
    assert!(store.join(&c, &s("ses_a"), 4).unwrap());
    assert!(store.join(&c, &s("ses_b"), 0).unwrap());
    assert!(!store.join(&c, &s("ses_a"), 9).unwrap(), "joined twice");
    store.post(&c, &person("hello")).unwrap();
    assert_eq!(
        owed_to(&store, "pending"),
        [(1, "ses_a".into()), (1, "ses_b".into())]
    );
    let from_a = Author::Session(s("ses_a"));
    let answer = NewMessage {
        author: &from_a,
        text: "hi",
        hops: 1,
        reply_to: Some(1),
        at: 101,
    };
    store.relay(&c, &s("ses_a"), Some(&answer), 12).unwrap();
    let pending = owed_to(&store, "pending");
    assert_eq!(pending[2], (2, "ses_b".into()), "{pending:?}");
    assert_eq!(pending.len(), 3);
    let (_, _, _, cursor) = store
        .memberships()
        .unwrap()
        .into_iter()
        .find(|m| m.2 == s("ses_a"))
        .unwrap();
    assert_eq!(cursor, 12, "the first cursor was kept, then moved");
}

#[test]
fn an_agent_at_the_hop_limit_reaches_only_the_person() {
    let store = ChannelStore::in_memory().unwrap();
    let c = store.create("com.isonomic.chat", "Loop", 1).unwrap().id;
    store.join(&c, &s("ses_a"), 0).unwrap();
    store.join(&c, &s("ses_b"), 0).unwrap();
    let from_a = Author::Session(s("ses_a"));
    let at_limit = NewMessage {
        author: &from_a,
        text: "again",
        hops: MAX_HOPS,
        reply_to: None,
        at: 1,
    };
    let message = store.post(&c, &at_limit).unwrap();
    assert_eq!(store.read(&c, 0, 9).unwrap(), [message]);
    assert!(store.deliveries(&c, 1).unwrap().is_empty());
}

#[test]
fn delivered_and_failed_are_final() {
    let store = ChannelStore::in_memory().unwrap();
    let c = store.create("com.isonomic.chat", "T", 1).unwrap().id;
    store.join(&c, &s("ses_a"), 0).unwrap();
    store.post(&c, &person("x")).unwrap();
    let a = s("ses_a");
    let handed = DeliveryState::Handed;
    assert!(store.set_state(&c, 1, &a, &handed).unwrap());
    assert!(!store.set_state(&c, 1, &a, &handed).unwrap(), "no change");
    assert!(store
        .set_state(&c, 1, &a, &DeliveryState::Delivered)
        .unwrap());
    assert!(!store.set_state(&c, 1, &a, &handed).unwrap());
    assert!(!store
        .set_state(&c, 1, &a, &DeliveryState::Failed("x".into()))
        .unwrap());
    assert_eq!(
        store.deliveries(&c, 1).unwrap()[0].state,
        DeliveryState::Delivered
    );
}

#[test]
fn leaving_fails_what_was_owed_and_stops_answers() {
    let store = ChannelStore::in_memory().unwrap();
    let c = store.create("com.isonomic.chat", "T", 1).unwrap().id;
    let a = s("ses_a");
    store.join(&c, &a, 0).unwrap();
    store.post(&c, &person("x")).unwrap();
    assert!(store.leave(&c, &a).unwrap());
    assert!(!store.leave(&c, &a).unwrap());
    assert_eq!(
        store.deliveries(&c, 1).unwrap()[0].state,
        DeliveryState::Failed("left the channel".into())
    );
    let from_a = Author::Session(a.clone());
    let late = NewMessage {
        author: &from_a,
        text: "late",
        hops: 1,
        reply_to: Some(1),
        at: 2,
    };
    assert_eq!(store.relay(&c, &a, Some(&late), 5).unwrap(), None);
    assert_eq!(store.read(&c, 0, 9).unwrap().len(), 1);
    assert!(store.members(&c).unwrap().is_empty());
}

#[test]
fn a_reopened_store_keeps_everything() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("registry.db");
    let c = {
        let store = ChannelStore::open(&path).unwrap();
        let c = store.create("com.isonomic.chat", "Kept", 7).unwrap().id;
        store.join(&c, &s("ses_a"), 3).unwrap();
        store.post(&c, &person("still here")).unwrap();
        c
    };
    let store = ChannelStore::open(&path).unwrap();
    assert_eq!(store.channel(&c).unwrap().owner, "com.isonomic.chat");
    assert_eq!(store.read(&c, 0, 9).unwrap()[0].text, "still here");
    assert_eq!(owed_to(&store, "pending"), [(1, "ses_a".into())]);
    assert_eq!(store.memberships().unwrap()[0].3, 3);
    assert_eq!(
        store.create("com.isonomic.chat", "Next", 8).unwrap().id.0,
        "chn_000002"
    );
}

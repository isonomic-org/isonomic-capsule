// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Who reaches which memory through the engine's memory interface: the
//! shell every memory, an app its own and, with the person's grant, the
//! user's; another app's or an agent's memory is not there for it.

use std::sync::Arc;

use capsule_core::clock::ManualClock;
use memory::{
    errors, Caller, Change, Memories, MemoryOp, MemoryRecords, Next, Place, Resolved, Write,
};
use test_support::bound;

const CHAT: &str = "com.isonomic.chat";
const NOTES: &str = "com.isonomic.notes";

fn chat(user: bool) -> Caller {
    Caller::App {
        app: CHAT.into(),
        user,
    }
}

fn notes() -> Caller {
    Caller::App {
        app: NOTES.into(),
        user: true,
    }
}

fn setup() -> (Memories, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::at(1_700_000_000));
    let records = Arc::new(MemoryRecords::new(registry::Store::in_memory().unwrap()));
    (Memories::new(records, clock.clone()), clock)
}

async fn put(m: &Memories, caller: &Caller, place: Place, text: &str) -> memory::Memory {
    m.put(caller, place, text.into(), None)
        .await
        .unwrap()
        .memory
}

fn texts(found: &[memory::Memory]) -> Vec<&str> {
    found.iter().map(|m| m.text.as_str()).collect()
}

#[tokio::test]
async fn an_app_reaches_its_own_memory_and_the_users_only_with_the_grant() {
    let (m, _) = setup();
    put(&m, &Caller::Shell, Place::user(), "Is vegetarian.").await;
    put(
        &m,
        &chat(false),
        Place::app(CHAT, Some("trip")),
        "Plans a trip.",
    )
    .await;
    put(&m, &notes(), Place::app(NOTES, None), "Writes in pencil.").await;
    put(&m, &Caller::Shell, Place::agent("helper"), "Helps.").await;

    let page = m.list(&chat(true), None, None, 50).await.unwrap();
    assert_eq!(texts(&page.memories), ["Is vegetarian.", "Plans a trip."]);
    let page = m.list(&chat(false), None, None, 50).await.unwrap();
    assert_eq!(texts(&page.memories), ["Plans a trip."]);
    let page = m.list(&Caller::Shell, None, None, 50).await.unwrap();
    assert_eq!(page.memories.len(), 4);

    // Asking for a place it may not read gives nothing, not an error.
    let other = m
        .list(&chat(true), Some(Place::app(NOTES, None)), None, 50)
        .await;
    assert!(other.unwrap().memories.is_empty());
    let found = m.search(&chat(true), "in", 10).await.unwrap();
    assert!(texts(&found).is_empty(), "search reached another app");
    let found = m.search(&Caller::Shell, "pencil", 10).await.unwrap();
    assert_eq!(texts(&found), ["Writes in pencil."]);

    let refused = m
        .put(&chat(false), Place::user(), "Likes tea.".into(), None)
        .await;
    assert_eq!(refused.unwrap_err().code, errors::BAD_PLACE);
    let refused = m
        .put(&chat(true), Place::agent("helper"), "x".into(), None)
        .await;
    assert_eq!(refused.unwrap_err().code, errors::BAD_PLACE);
}

#[tokio::test]
async fn another_apps_memory_is_not_there() {
    let (m, _) = setup();
    let theirs = put(&m, &notes(), Place::app(NOTES, None), "Writes in pencil.").await;
    let id = &theirs.reference.id;

    let got = m.get(&chat(true), id).await;
    assert_eq!(got.unwrap_err().code, errors::NOT_FOUND);
    let gone = m.forget(&chat(true), id).await;
    assert_eq!(gone.unwrap_err().code, errors::NOT_FOUND);
    let resolved = m.resolve(&chat(true), &theirs.reference).await;
    assert_eq!(resolved.unwrap_err().code, errors::NOT_FOUND);
    // An edit of it into the app's own place does not reach it either.
    let edit = m
        .put(
            &chat(true),
            Place::app(CHAT, None),
            "Writes in ink.".into(),
            Some(id.clone()),
        )
        .await;
    assert_eq!(edit.unwrap_err().code, errors::NOT_FOUND);

    let kept = m.get(&notes(), id).await.unwrap();
    assert_eq!(texts(&kept), ["Writes in pencil."]);
    let text = m.resolve(&notes(), &theirs.reference).await.unwrap();
    assert_eq!(text, Resolved::Text("Writes in pencil.".into()));
}

#[tokio::test]
async fn the_person_edits_and_forgets_and_the_old_text_resolves_until_then() {
    let (m, clock) = setup();
    let first = put(&m, &Caller::Shell, Place::user(), "Lives in Lisbon.").await;
    assert_eq!(first.at, 1_700_000_000_000, "stamped by the engine's clock");
    clock.advance(60);
    let id = first.reference.id.clone();
    let edited = m
        .put(
            &Caller::Shell,
            Place::user(),
            "Lives in Porto.".into(),
            Some(id.clone()),
        )
        .await
        .unwrap();
    assert_eq!(edited.op, MemoryOp::Revised);
    assert_eq!(edited.memory.at, 1_700_000_060_000);
    let kept = m.get(&chat(true), &id).await.unwrap();
    assert_eq!(texts(&kept), ["Lives in Lisbon.", "Lives in Porto."]);

    let gone = m.forget(&chat(true), &id).await.unwrap();
    assert_eq!(gone, edited.memory.reference);
    let old = m.resolve(&Caller::Shell, &first.reference).await.unwrap();
    assert_eq!(old, Resolved::Deleted);
    let got = m.get(&Caller::Shell, &id).await;
    assert_eq!(got.unwrap_err().code, errors::NOT_FOUND);
}

#[tokio::test]
async fn a_list_goes_on_page_by_page() {
    let (m, _) = setup();
    for n in 0..5 {
        let place = Place::app(CHAT, Some(if n % 2 == 0 { "a" } else { "b" }));
        put(&m, &chat(true), place, &format!("Fact {n}.")).await;
        put(&m, &Caller::Shell, Place::user(), &format!("User {n}.")).await;
    }
    put(&m, &notes(), Place::app(NOTES, None), "Not chat's.").await;
    let mut seen = Vec::new();
    let mut after = None;
    loop {
        let page = m.list(&chat(true), None, after, 3).await.unwrap();
        assert!(page.memories.len() <= 3);
        seen.extend(page.memories.into_iter().map(|m| m.text));
        match page.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    let want: Vec<String> = (0..5)
        .flat_map(|n| [format!("Fact {n}."), format!("User {n}.")])
        .collect();
    assert_eq!(seen, want, "every memory once, oldest first");

    let b = m
        .list(&chat(false), Some(Place::app(CHAT, Some("b"))), None, 50)
        .await
        .unwrap();
    assert_eq!(texts(&b.memories), ["Fact 1.", "Fact 3."]);
    assert_eq!(b.next, None);
}

#[tokio::test]
async fn a_reset_deletes_one_place_whole_and_says_so_for_each() {
    let (m, _) = setup();
    let mut feed = m.subscribe(Caller::Shell);
    let a = put(&m, &chat(true), Place::app(CHAT, Some("a")), "One.").await;
    let b = put(&m, &chat(true), Place::app(CHAT, None), "Two.").await;
    let user = put(&m, &Caller::Shell, Place::user(), "Three.").await;
    for _ in 0..3 {
        let next = bound::within("a change", feed.next()).await;
        assert!(matches!(
            next,
            Next::Change(Change {
                op: MemoryOp::Created,
                ..
            })
        ));
    }

    let refused = m.reset(&notes(), Place::app(CHAT, None)).await;
    assert_eq!(refused.unwrap_err().code, errors::BAD_PLACE);
    let gone = m.reset(&chat(false), Place::app(CHAT, None)).await.unwrap();
    assert_eq!(gone, vec![a.reference.clone(), b.reference.clone()]);
    for reference in [a.reference, b.reference] {
        let next = bound::within("a delete", feed.next()).await;
        let Next::Change(change) = next else {
            panic!("{next:?}")
        };
        assert_eq!(
            (change.op, change.reference),
            (MemoryOp::Deleted, reference)
        );
    }
    let left = m.list(&Caller::Shell, None, None, 50).await.unwrap();
    assert_eq!(left.memories, vec![user]);
}

#[tokio::test]
async fn a_feed_shows_a_caller_only_the_changes_it_may_see() {
    let (m, _) = setup();
    let mut chats = m.subscribe(chat(false));
    let mut granted = m.subscribe(chat(true));
    put(&m, &notes(), Place::app(NOTES, None), "Not chat's.").await;
    let user = put(&m, &Caller::Shell, Place::user(), "The user's.").await;
    let own = put(&m, &chat(false), Place::app(CHAT, None), "Chat's.").await;

    let next = bound::within("granted", granted.next()).await;
    assert_eq!(next, Next::Change(created(&user)));
    let next = bound::within("granted", granted.next()).await;
    assert_eq!(next, Next::Change(created(&own)));
    let next = bound::within("own", chats.next()).await;
    assert_eq!(next, Next::Change(created(&own)));
}

fn created(m: &memory::Memory) -> Change {
    Change {
        op: MemoryOp::Created,
        reference: m.reference.clone(),
        place: m.place.clone(),
    }
}

#[tokio::test]
async fn a_model_write_through_the_store_reaches_the_persons_page() {
    // The harness host saves through the store; the shell's page and feed
    // see it like the person's own edits.
    let (m, _) = setup();
    let mut feed = m.subscribe(Caller::Shell);
    let saved = m
        .records()
        .save(Write {
            place: Place::user(),
            text: "Is vegetarian.".into(),
            replaces: None,
            at: 7,
        })
        .await
        .unwrap();
    let next = bound::within("the change", feed.next()).await;
    assert_eq!(next, Next::Change(created(&saved.memory)));
    let page = m.list(&Caller::Shell, None, None, 10).await.unwrap();
    assert_eq!(page.memories, vec![saved.memory]);
}

#[tokio::test]
async fn the_persons_edits_are_stamped_to_the_millisecond() {
    // A model write and the person's edit in the same second: the newer
    // one comes first in a search, whichever row was made first.
    let (m, clock) = setup();
    let second = 1_700_000_000_000u64;
    m.records()
        .save(Write {
            place: Place::user(),
            text: "Likes green tea.".into(),
            replaces: None,
            at: second + 500,
        })
        .await
        .unwrap();
    clock.advance_millis(800);
    let edit = put(&m, &Caller::Shell, Place::user(), "Likes black tea.").await;
    assert_eq!(edit.at, second + 800);
    let found = m.search(&Caller::Shell, "tea", 10).await.unwrap();
    assert_eq!(texts(&found), ["Likes black tea.", "Likes green tea."]);
}

#[tokio::test]
async fn a_store_failure_is_not_taken_for_a_missing_memory() {
    let db = registry::Store::in_memory().unwrap();
    let records = Arc::new(MemoryRecords::new(db.clone()));
    let m = Memories::new(records, Arc::new(ManualClock::at(1_700_000_000)));
    let saved = put(&m, &Caller::Shell, Place::user(), "Is vegetarian.").await;
    let id = saved.reference.id;
    db.write_blocking(|c| c.execute_batch("DROP TABLE memory_revisions"))
        .unwrap();

    let got = m.get(&Caller::Shell, &id).await.unwrap_err();
    assert_eq!(got.code, errors::BACKEND, "{got:?}");
    let forgot = m.forget(&Caller::Shell, &id).await.unwrap_err();
    assert_eq!(forgot.code, errors::BACKEND, "{forgot:?}");
    let edit = m
        .put(&Caller::Shell, Place::user(), "Eats fish.".into(), Some(id))
        .await
        .unwrap_err();
    assert_eq!(edit.code, errors::BACKEND, "{edit:?}");
}

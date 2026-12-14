// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The memory store's contract, row for row the one the harness holds
//! every memory store to: run in memory, in a registry file on disk, and
//! on a multi-thread runtime, where the store awaits the registry instead
//! of waiting for it. Each check runs on a new, empty store.

use std::sync::atomic::{AtomicUsize, Ordering};

use memory::{
    errors, salted_hash, Memory, MemoryId, MemoryOp, MemoryRecords, MemoryRef, Place, Resolved,
    Saved, Write, MAX_CHARS, MAX_PER_SCOPE,
};

type Outcome = Result<(), String>;

fn expect(ok: bool, why: impl FnOnce() -> String) -> Outcome {
    if ok {
        Ok(())
    } else {
        Err(why())
    }
}

fn write(place: &Place, text: &str, at: u64) -> Write {
    Write {
        place: place.clone(),
        text: text.to_owned(),
        replaces: None,
        at,
    }
}

fn revising(place: &Place, text: &str, at: u64, id: &MemoryId) -> Write {
    Write {
        replaces: Some(id.clone()),
        ..write(place, text, at)
    }
}

async fn save(s: &MemoryRecords, w: Write) -> Result<Saved, String> {
    s.save(w)
        .await
        .map_err(|e| format!("a write was refused: {e}"))
}

async fn code(s: &MemoryRecords, w: Write) -> Option<&'static str> {
    s.save(w).await.err().map(|e| e.code)
}

async fn resolves(s: &MemoryRecords, r: &MemoryRef) -> Result<Resolved, String> {
    s.resolve(r)
        .await
        .map_err(|e| format!("resolve failed: {e}"))
}

fn texts(found: &[Memory]) -> Vec<&str> {
    found.iter().map(|m| m.text.as_str()).collect()
}

async fn created(s: &MemoryRecords) -> Outcome {
    let saved = save(s, write(&Place::user(), "Prefers tea in the morning.", 1)).await?;
    let r = &saved.memory.reference;
    expect(saved.op == MemoryOp::Created && r.revision == 1, || {
        format!("{:?} revision {}", saved.op, r.revision)
    })?;
    expect(
        r.hash.len() == 64 && r.hash.bytes().all(|b| b.is_ascii_hexdigit()),
        || format!("the hash {:?} is not SHA-256 in hex", r.hash),
    )?;
    let text = Resolved::Text("Prefers tea in the morning.".into());
    expect(resolves(s, r).await? == text, || "another text".into())?;
    let got = s.get(r).await.map(|m| m.text);
    expect(
        got.as_deref() == Some("Prefers tea in the morning."),
        || format!("get gave {got:?}"),
    )
}

async fn revised(s: &MemoryRecords) -> Outcome {
    let first = save(s, write(&Place::user(), "Lives in Lisbon.", 1))
        .await?
        .memory;
    let id = &first.reference.id;
    let second = save(s, revising(&Place::user(), "Lives in Porto.", 2, id)).await?;
    let r = &second.memory.reference;
    expect(second.op == MemoryOp::Revised, || {
        format!("{:?}", second.op)
    })?;
    expect(r.id == *id && r.revision == 2, || {
        format!("{} revision {}", r.id, r.revision)
    })?;
    expect(r.hash != first.reference.hash, || "the same hash".into())?;
    let old = resolves(s, &first.reference).await?;
    expect(old == Resolved::Text("Lives in Lisbon.".into()), || {
        format!("revision 1 resolved to {old:?}")
    })?;
    let all = s.revisions(id).await.len();
    expect(all == 2, || format!("{all} revisions kept"))
}

async fn dedup(s: &MemoryRecords) -> Outcome {
    let app = Place::app("chat", None);
    let first = save(s, write(&app, "Likes short answers.", 1))
        .await?
        .memory;
    let again = save(s, write(&app, "  likes SHORT   answers. ", 2)).await?;
    expect(again.op == MemoryOp::Revised, || format!("{:?}", again.op))?;
    expect(again.memory.reference.id == first.reference.id, || {
        "a matching text made a new memory".into()
    })?;
    // The same text anywhere else is a memory of its own.
    let mut ids = vec![first.reference.id];
    let rooms = [
        Place::user(),
        Place::app("docs", None),
        Place::app("chat", Some("x")),
    ];
    for (n, room) in rooms.iter().enumerate() {
        let made = save(s, write(room, "Likes short answers.", 3 + n as u64)).await?;
        let id = made.memory.reference.id;
        expect(made.op == MemoryOp::Created && !ids.contains(&id), || {
            format!("a matching text in {room:?} revised a memory")
        })?;
        ids.push(id);
    }
    Ok(())
}

async fn revision_cap(s: &MemoryRecords) -> Outcome {
    let first = save(s, write(&Place::user(), "Note 1.", 1)).await?.memory;
    let id = first.reference.id.clone();
    let mut refs = vec![first.reference];
    for n in 2..=12 {
        let w = revising(&Place::user(), &format!("Note {n}."), n, &id);
        refs.push(save(s, w).await?.memory.reference);
    }
    let kept: Vec<u32> = s
        .revisions(&id)
        .await
        .iter()
        .map(|m| m.reference.revision)
        .collect();
    expect(kept == (3..=12).collect::<Vec<u32>>(), || {
        format!("kept revisions {kept:?}")
    })?;
    for old in &refs[..2] {
        expect(s.get(old).await.is_none(), || {
            format!("revision {} is still given", old.revision)
        })?;
        let r = resolves(s, old).await?;
        expect(r == Resolved::Deleted, || {
            format!("revision {} resolved to {r:?}", old.revision)
        })?;
    }
    let last = resolves(s, &refs[11]).await?;
    expect(last == Resolved::Text("Note 12.".into()), || {
        format!("{last:?}")
    })
}

async fn deleted(s: &MemoryRecords) -> Outcome {
    let first = save(s, write(&Place::user(), "Has a cat called Miso.", 1)).await?;
    let id = first.memory.reference.id.clone();
    let second = save(s, revising(&Place::user(), "Has two cats.", 2, &id)).await?;
    let gone = s.delete(&id).await.map_err(|e| format!("delete: {e}"))?;
    expect(gone == second.memory.reference, || {
        format!("delete gave {gone:?}")
    })?;
    for r in [&first.memory.reference, &second.memory.reference] {
        let resolved = resolves(s, r).await?;
        expect(resolved == Resolved::Deleted, || {
            format!("revision {} resolved to {resolved:?}", r.revision)
        })?;
        expect(s.get(r).await.is_none(), || {
            format!("revision {} is given after the delete", r.revision)
        })?;
    }
    expect(s.revisions(&id).await.is_empty(), || {
        "revisions left".into()
    })?;
    let found = s.search("cats", &[Place::user()], 10).await;
    expect(found.is_empty(), || "search finds it".into())?;
    expect(s.list(&Place::user()).await.is_empty(), || {
        "list has it".into()
    })?;
    let again = s.delete(&id).await.err().map(|e| e.code);
    expect(again == Some(errors::NOT_FOUND), || {
        format!("a second delete: {again:?}")
    })
}

async fn hash_mismatch(s: &MemoryRecords) -> Outcome {
    let saved = save(s, write(&Place::user(), "Takes the train.", 1)).await?;
    let forged = MemoryRef {
        hash: "0".repeat(64),
        ..saved.memory.reference
    };
    let got = s.resolve(&forged).await;
    let code = got.as_ref().err().map(|e| e.code);
    expect(code == Some(errors::HASH_MISMATCH), || {
        format!("resolve gave {got:?}")
    })?;
    expect(s.get(&forged).await.is_none(), || {
        "get gave the text".into()
    })
}

async fn salted(s: &MemoryRecords) -> Outcome {
    let text = "Takes the train to work.";
    let one = save(s, write(&Place::user(), text, 1)).await?.memory;
    let two = save(s, write(&Place::app("chat", None), text, 2))
        .await?
        .memory;
    expect(one.reference.id != two.reference.id, || "one memory".into())?;
    expect(one.reference.hash != two.reference.hash, || {
        "the same text in two memories has the same hash".into()
    })?;
    let plain = salted_hash(b"", text);
    expect(
        one.reference.hash != plain && two.reference.hash != plain,
        || "a hash is the plain SHA-256 of the text".into(),
    )
}

async fn limits(s: &MemoryRecords) -> Outcome {
    let longest = "é".repeat(MAX_CHARS);
    save(s, write(&Place::user(), &longest, 1)).await?;
    let refused = s
        .save(write(&Place::user(), &format!("{longest}x"), 2))
        .await;
    let err = refused.err().ok_or("a text over the limit was saved")?;
    expect(err.code == errors::TOO_LONG, || err.code.to_owned())?;
    expect(!err.message.contains("éé"), || {
        "the refusal quotes it".into()
    })?;
    let blank = code(s, write(&Place::user(), " \n ", 3)).await;
    expect(blank == Some(errors::EMPTY), || format!("blank: {blank:?}"))
}

async fn scope_full(s: &MemoryRecords) -> Outcome {
    let mut last = None;
    for n in 0..MAX_PER_SCOPE {
        let room = Place::app("chat", Some(if n % 2 == 0 { "a" } else { "b" }));
        last = Some(save(s, write(&room, &format!("Fact {n}."), n as u64)).await?);
    }
    let full = code(s, write(&Place::app("chat", None), "One more.", 0)).await;
    expect(full == Some(errors::SCOPE_FULL), || {
        format!("next: {full:?}")
    })?;
    save(s, write(&Place::app("docs", None), "One more.", 0)).await?;
    save(s, write(&Place::user(), "One more.", 0)).await?;
    // A revision is not a new memory.
    let again = save(s, write(&Place::app("chat", Some("a")), "fact 0.", 0)).await?;
    expect(again.op == MemoryOp::Revised, || format!("{:?}", again.op))?;
    // A delete makes room for one memory.
    let last = last.ok_or("the scope holds nothing")?.memory.reference.id;
    s.delete(&last).await.map_err(|e| format!("delete: {e}"))?;
    let room = save(s, write(&Place::app("chat", None), "One more.", 0)).await?;
    expect(room.op == MemoryOp::Created, || format!("{:?}", room.op))?;
    let full = code(s, write(&Place::app("chat", None), "And another.", 0)).await;
    expect(full == Some(errors::SCOPE_FULL), || {
        format!("after: {full:?}")
    })
}

async fn other_place(s: &MemoryRecords) -> Outcome {
    let saved = save(s, write(&Place::user(), "Speaks Dutch.", 1))
        .await?
        .memory;
    let id = &saved.reference.id;
    let w = revising(&Place::app("chat", None), "Speaks Dutch and French.", 2, id);
    let moved = code(s, w).await;
    expect(moved == Some(errors::OTHER_PLACE), || format!("{moved:?}"))?;
    let w = revising(
        &Place::user(),
        "Speaks French.",
        3,
        &MemoryId::from("mem_none"),
    );
    let unknown = code(s, w).await;
    expect(unknown == Some(errors::NOT_FOUND), || {
        format!("{unknown:?}")
    })
}

async fn bad_place(s: &MemoryRecords) -> Outcome {
    let mut user_of = Place::user();
    user_of.owner = "chat".into();
    let nobodys = Place::app("", None);
    let mut agent_in = Place::agent("helper");
    agent_in.container = Some("x".into());
    for place in [user_of, nobodys, agent_in] {
        let got = code(s, write(&place, "Somewhere.", 1)).await;
        expect(got == Some(errors::BAD_PLACE), || {
            format!("{place:?}: {got:?}")
        })?;
    }
    Ok(())
}

async fn search(s: &MemoryRecords) -> Outcome {
    let chat = Place::app("chat", Some("work"));
    save(s, write(&Place::user(), "Drinks green tea.", 1)).await?;
    save(s, write(&chat, "The team drinks tea at four.", 2)).await?;
    save(
        s,
        write(&Place::app("docs", None), "Tea is in the kitchen.", 3),
    )
    .await?;
    let first = save(s, write(&Place::user(), "Drinks coffee.", 4))
        .await?
        .memory;
    let w = revising(
        &Place::user(),
        "Drinks black tea now.",
        5,
        &first.reference.id,
    );
    save(s, w).await?;
    let mine = [Place::user(), Place::app("chat", None)];
    let found = s.search("TEA drinks", &mine, 10).await;
    let want = [
        "Drinks black tea now.",
        "The team drinks tea at four.",
        "Drinks green tea.",
    ];
    expect(texts(&found) == want, || {
        format!("found {:?}", texts(&found))
    })?;
    let one = s.search("tea", &mine, 1).await;
    expect(one.len() == 1, || format!("limit 1 gave {}", one.len()))?;
    let none = s
        .search("tea", &[Place::app("chat", Some("home"))], 10)
        .await;
    expect(none.is_empty(), || {
        format!("other container: {:?}", texts(&none))
    })?;
    let blank = s.search("  ", &mine, 10).await;
    expect(blank.is_empty(), || "a blank query found something".into())?;
    let old = s.search("coffee", &mine, 10).await;
    expect(old.is_empty(), || "search found an earlier revision".into())
}

async fn list(s: &MemoryRecords) -> Outcome {
    save(s, write(&Place::app("chat", Some("a")), "One.", 1)).await?;
    save(s, write(&Place::app("chat", None), "Two.", 2)).await?;
    save(s, write(&Place::app("chat", Some("b")), "Three.", 3)).await?;
    save(s, write(&Place::agent("helper"), "Four.", 4)).await?;
    let all = s.list(&Place::app("chat", None)).await;
    expect(texts(&all) == ["One.", "Two.", "Three."], || {
        format!("the scope: {:?}", texts(&all))
    })?;
    let b = s.list(&Place::app("chat", Some("b"))).await;
    expect(texts(&b) == ["Three."], || {
        format!("a container: {:?}", texts(&b))
    })?;
    let agent = s.list(&Place::agent("helper")).await;
    expect(texts(&agent) == ["Four."], || {
        format!("an agent: {:?}", texts(&agent))
    })
}

/// Every check on a new store from `make`; panics naming those that failed.
async fn suite(make: impl Fn() -> MemoryRecords) {
    let mut failed = Vec::new();
    macro_rules! check {
        ($($name:literal => $f:ident),+ $(,)?) => {
            $(if let Err(why) = $f(&make()).await {
                failed.push(format!("{}: {why}", $name));
            })+
        };
    }
    check!(
        "a write is created and resolves" => created,
        "a revision leaves the earlier one as it was" => revised,
        "a matching text is a new revision" => dedup,
        "only the latest revisions are kept" => revision_cap,
        "a delete takes every revision" => deleted,
        "a reference with another hash is refused" => hash_mismatch,
        "every hash is salted" => salted,
        "the size limits" => limits,
        "the scope limit" => scope_full,
        "a revision stays where its memory is" => other_place,
        "a memory lives in a place that can hold it" => bad_place,
        "search is within the places asked" => search,
        "a list is of a scope or a container" => list,
    );
    assert!(
        failed.is_empty(),
        "the memory contract failed:\n{}",
        failed.join("\n")
    );
}

fn in_memory() -> MemoryRecords {
    MemoryRecords::new(registry::Store::in_memory().expect("a registry in memory"))
}

#[tokio::test]
async fn the_store_in_memory_keeps_the_contract() {
    suite(in_memory).await;
}

#[tokio::test]
async fn the_store_on_disk_keeps_the_contract() {
    let dir = tempfile::tempdir().unwrap();
    let made = AtomicUsize::new(0);
    suite(|| {
        let n = made.fetch_add(1, Ordering::SeqCst);
        MemoryRecords::open(&dir.path().join(format!("registry-{n}.db"))).expect("a registry")
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_store_keeps_the_contract_on_a_multi_thread_runtime() {
    let run = tokio::spawn(suite(in_memory));
    test_support::bound::within("the contract", run)
        .await
        .unwrap();
}

// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::{Arc, Mutex};

use crate::{
    Desk, Focus, InsertMethod, Paster, Put, SenseError, TextOut, Typist, RESTORE_AFTER_MS,
};

/// A stand-in computer. Cloned handles share it.
#[derive(Clone)]
struct Fake(Arc<Mutex<World>>);

struct World {
    now: u64,
    focus: Focus,
    allowed: bool,
    clipboard: Vec<String>,
    count: i64,
    unreadable: bool,
    put_fails: bool,
    press_fails: bool,
    shortcut: Option<char>,
    /// Runs each time the clipboard is read, after it is.
    while_reading: Option<fn(&mut World)>,
    /// Runs once, right after our text goes on the clipboard.
    after_put: Option<fn(&mut World)>,
    /// What each app got, and in what order things happened.
    pasted: Vec<(String, String)>,
    kept: Vec<Put>,
}

fn place(app_id: &str, id: &str) -> Focus {
    Focus {
        app_id: app_id.into(),
        app_name: "Notes".into(),
        field: None,
        secure: false,
        id: id.into(),
    }
}

impl Fake {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(World {
            now: 1_000,
            focus: place("com.isonomic.notes", "1/1/1"),
            allowed: true,
            clipboard: vec!["a picture".into(), "its name".into()],
            count: 40,
            unreadable: false,
            put_fails: false,
            press_fails: false,
            shortcut: Some('v'),
            while_reading: None,
            after_put: None,
            pasted: Vec::new(),
            kept: Vec::new(),
        })))
    }

    fn with<T>(&self, change: impl FnOnce(&mut World) -> T) -> T {
        change(&mut self.0.lock().unwrap())
    }

    fn paster(&self) -> Paster<Fake> {
        let clock = self.clone();
        Paster::new(self.clone(), move || clock.with(|world| world.now))
    }

    fn clipboard(&self) -> Vec<String> {
        self.with(|world| world.clipboard.clone())
    }

    fn pasted(&self) -> Vec<String> {
        self.with(|world| world.pasted.iter().map(|(_, text)| text.clone()).collect())
    }

    /// The person copies something.
    fn person_copies(&self, text: &str) {
        self.with(|world| world.set(vec![text.into()]));
    }

    fn pass(&self, ms: u64) {
        self.with(|world| world.now += ms);
    }
}

impl World {
    fn set(&mut self, items: Vec<String>) {
        self.clipboard = items;
        self.count += 1;
    }
}

impl Desk for Fake {
    type Saved = Vec<String>;
    type Shortcut = char;

    fn focus(&self) -> Result<Focus, SenseError> {
        Ok(self.with(|world| world.focus.clone()))
    }
    fn may_type(&self) -> bool {
        self.with(|world| world.allowed)
    }
    fn change_count(&self) -> i64 {
        self.with(|world| world.count)
    }
    fn save(&self) -> Result<Vec<String>, SenseError> {
        self.with(|world| {
            if world.unreadable {
                return Err(SenseError::ClipboardNotAllowed);
            }
            let saved = world.clipboard.clone();
            if let Some(then) = world.while_reading {
                then(world);
            }
            Ok(saved)
        })
    }
    fn put(&self, text: &str, how: Put) -> (i64, Result<(), SenseError>) {
        self.with(|world| {
            if world.put_fails {
                world.set(Vec::new());
                let ours = world.count;
                if let Some(then) = world.after_put.take() {
                    then(world);
                }
                return (ours, Err(SenseError::TypingFailed("no".into())));
            }
            world.set(vec![text.into()]);
            world.kept.push(how);
            let ours = world.count;
            if let Some(then) = world.after_put.take() {
                then(world);
            }
            (ours, Ok(()))
        })
    }
    fn restore(&self, saved: &Vec<String>) {
        self.with(|world| world.set(saved.clone()));
    }
    fn shortcut(&self) -> Result<char, SenseError> {
        self.with(|world| {
            world
                .shortcut
                .ok_or(SenseError::TypingFailed("no key".into()))
        })
    }
    fn press(&self, shortcut: &char, at: &Focus) -> Result<(), SenseError> {
        assert_eq!(*shortcut, 'v');
        self.with(|world| {
            if world.press_fails {
                return Err(SenseError::TypingFailed("no".into()));
            }
            let text = world.clipboard.concat();
            world.pasted.push((at.app_id.clone(), text));
            Ok(())
        })
    }
}

fn original() -> Vec<String> {
    vec!["a picture".into(), "its name".into()]
}

#[test]
fn text_arrives_exactly_and_the_clipboard_comes_back() {
    let fake = Fake::new();
    let mut paster = fake.paster();
    let at = paster.focus().unwrap();
    let text = "Grüße 👋\tمرحبا\n".repeat(400);
    assert_eq!(paster.insert(&text, &at), Ok(InsertMethod::Paste));
    assert_eq!(fake.pasted(), std::slice::from_ref(&text));

    fake.pass(RESTORE_AFTER_MS - 1);
    paster.tick();
    assert_eq!(fake.clipboard(), [text], "the app may still be reading");
    fake.pass(1);
    paster.tick();
    assert_eq!(fake.clipboard(), original());
    assert_eq!(paster.due(), None);
    assert_eq!(fake.with(|world| world.kept.clone()), [Put::Passing]);
}

#[test]
fn two_dictations_in_a_row_give_back_the_first_clipboard() {
    let fake = Fake::new();
    let mut paster = fake.paster();
    let at = paster.focus().unwrap();
    paster.insert("one ", &at).unwrap();
    fake.pass(300);
    paster.insert("two ", &at).unwrap();
    fake.pass(300);
    paster.tick();
    assert_eq!(fake.clipboard(), ["two "], "the second is still being read");
    fake.pass(200);
    paster.tick();
    assert_eq!(fake.clipboard(), original());
    assert_eq!(fake.pasted(), ["one ", "two "]);
}

#[test]
fn what_the_person_copied_since_is_left_alone() {
    let fake = Fake::new();
    let mut paster = fake.paster();
    let at = paster.focus().unwrap();
    paster.insert("one ", &at).unwrap();
    fake.person_copies("mine");
    fake.pass(RESTORE_AFTER_MS);
    paster.tick();
    assert_eq!(fake.clipboard(), ["mine"]);

    // And between two dictations, it is what comes back.
    paster.insert("two ", &at).unwrap();
    fake.person_copies("newer");
    paster.insert("three ", &at).unwrap();
    fake.pass(RESTORE_AFTER_MS);
    paster.tick();
    assert_eq!(fake.clipboard(), ["newer"]);
}

/// Every refusal: the reason, nothing typed, the clipboard as it was.
#[test]
fn a_refusal_types_nothing_and_leaves_the_clipboard() {
    type Change = fn(&mut World);
    let elsewhere: Change = |world| world.focus = place("com.isonomic.mail", "2/1/1");
    let other_field: Change = |world| world.focus.id = "1/1/2".into();
    let password: Change = |world| world.focus.secure = true;
    let cases: [(&str, Change, SenseError); 11] = [
        ("moved to another app", elsewhere, SenseError::Moved),
        ("moved to another field", other_field, SenseError::Moved),
        ("became a password field", password, SenseError::SecureField),
        (
            "not allowed",
            |world| world.allowed = false,
            SenseError::TypingNotAllowed,
        ),
        (
            "unreadable",
            |world| world.unreadable = true,
            SenseError::ClipboardNotAllowed,
        ),
        (
            "cannot write",
            |world| world.put_fails = true,
            SenseError::TypingFailed("no".into()),
        ),
        (
            "cannot press",
            |world| world.press_fails = true,
            SenseError::TypingFailed("no".into()),
        ),
        (
            "no key for it",
            |world| world.shortcut = None,
            SenseError::TypingFailed("no key".into()),
        ),
        (
            "moved at the last moment",
            |world| world.after_put = Some(|world| world.focus.id = "1/2/1".into()),
            SenseError::Moved,
        ),
        (
            "another app at the last moment",
            |world| {
                world.after_put = Some(|world| world.focus = place("com.isonomic.mail", "2/1/1"))
            },
            SenseError::Moved,
        ),
        (
            "a password field at the last moment",
            |world| world.after_put = Some(|world| world.focus.secure = true),
            SenseError::SecureField,
        ),
    ];
    for (name, change, why) in cases {
        let fake = Fake::new();
        let mut paster = fake.paster();
        let at = paster.focus().unwrap();
        fake.with(change);
        assert_eq!(paster.insert("secret plan", &at), Err(why), "{name}");
        assert_eq!(fake.pasted(), [""; 0], "{name}");
        assert_eq!(fake.clipboard(), original(), "{name}");
        assert_eq!(paster.due(), None, "{name}");
    }
}

#[test]
fn password_fields_and_protected_apps_are_refused_before_anything_is_touched() {
    let fake = Fake::new();
    let mut paster = fake.paster();
    let mut at = paster.focus().unwrap();
    at.secure = true;
    assert_eq!(paster.insert("x", &at), Err(SenseError::SecureField));
    let settings = place("com.apple.systempreferences", "9/1/1");
    fake.with(|world| world.focus = settings.clone());
    assert_eq!(paster.insert("x", &settings), Err(SenseError::ProtectedApp));
    assert_eq!(fake.with(|world| world.count), 40);
}

#[test]
fn copied_text_stays() {
    let fake = Fake::new();
    let mut paster = fake.paster();
    let at = paster.focus().unwrap();
    paster.insert("one ", &at).unwrap();
    paster.copy("two").unwrap();
    fake.pass(RESTORE_AFTER_MS);
    paster.tick();
    paster.give_back();
    assert_eq!(fake.clipboard(), ["two"]);
    assert_eq!(
        fake.with(|world| world.kept.clone()),
        [Put::Passing, Put::Kept]
    );
}

#[test]
fn empty_text_touches_nothing() {
    let fake = Fake::new();
    let mut paster = fake.paster();
    let at = paster.focus().unwrap();
    paster.insert("", &at).unwrap();
    assert_eq!(fake.with(|world| world.count), 40);
}

#[test]
fn the_typist_gives_the_clipboard_back_by_itself() {
    let fake = Fake::new();
    // Each look at the clock is half a second later than the one before, so
    // the keeper finds the time has come without waiting for it.
    let clock = fake.clone();
    let typist = Typist::new(Paster::new(fake.clone(), move || {
        clock.pass(RESTORE_AFTER_MS);
        clock.with(|world| world.now)
    }))
    .unwrap();
    let at = typist.focus().unwrap();
    typist.insert("hello ", &at).unwrap();
    drop(typist);
    assert_eq!(fake.pasted(), ["hello "]);
    assert_eq!(fake.clipboard(), original());
}

#[test]
fn what_is_copied_while_the_clipboard_is_read_comes_back() {
    let fake = Fake::new();
    let mut paster = fake.paster();
    let at = paster.focus().unwrap();
    fake.with(|world| {
        world.while_reading = Some(|world| {
            world.while_reading = None;
            world.set(vec!["just copied".into()]);
        })
    });
    paster.insert("one ", &at).unwrap();
    paster.give_back();
    assert_eq!(fake.clipboard(), ["just copied"]);

    // One that never holds still is left alone.
    fake.with(|world| world.while_reading = Some(|world| world.set(vec!["busy".into()])));
    assert!(paster.insert("two ", &at).is_err());
    assert_eq!(fake.clipboard(), ["busy"]);
    assert_eq!(fake.pasted(), ["one "]);
}

#[test]
fn a_failed_write_does_not_undo_what_someone_else_wrote() {
    let fake = Fake::new();
    let mut paster = fake.paster();
    let at = paster.focus().unwrap();
    fake.with(|world| {
        world.put_fails = true;
        world.after_put = Some(|world| world.set(vec!["theirs".into()]));
    });
    assert!(paster.insert("one ", &at).is_err());
    assert_eq!(fake.clipboard(), ["theirs"]);
}

#[test]
fn a_place_the_app_does_not_name_is_refused() {
    let fake = Fake::new();
    let mut paster = fake.paster();
    fake.with(|world| world.focus.id.clear());
    let at = paster.focus().unwrap();
    assert_eq!(paster.insert("x", &at), Err(SenseError::UnknownPlace));
    assert_eq!(fake.with(|world| world.count), 40);
}

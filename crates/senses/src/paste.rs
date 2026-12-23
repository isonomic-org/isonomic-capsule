// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::{is_protected, Focus, InsertMethod, SenseError};

/// How long an app gets to read the clipboard after it is told to paste,
/// before the person's own clipboard comes back.
pub const RESTORE_AFTER_MS: u64 = 500;
/// How often to read a clipboard that changes while it is read.
const MOST_READS: usize = 3;

/// The parts of the computer that pasting needs.
pub trait Desk {
    /// Everything that was on the clipboard.
    type Saved;
    /// The key press that pastes, on the person's keyboard.
    type Shortcut;

    fn focus(&self) -> Result<Focus, SenseError>;
    /// Whether the person allowed this program to type into other apps.
    fn may_type(&self) -> bool;
    /// A number that grows each time anyone changes the clipboard.
    fn change_count(&self) -> i64;
    /// Reads everything on the clipboard.
    fn save(&self) -> Result<Self::Saved, SenseError>;
    /// Replaces the clipboard with `text`. Gives the change count this made,
    /// also when it failed: the clipboard may be empty then.
    fn put(&self, text: &str, how: Put) -> (i64, Result<(), SenseError>);
    fn restore(&self, saved: &Self::Saved);
    /// Finds the shortcut. This may take a while; [`Desk::press`] must not.
    fn shortcut(&self) -> Result<Self::Shortcut, SenseError>;
    /// Tells the app at `at`, and no other, to paste.
    fn press(&self, shortcut: &Self::Shortcut, at: &Focus) -> Result<(), SenseError>;
}

/// How long text on the clipboard is meant to stay there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Put {
    /// For a moment, on the way to another app: marked so that clipboard
    /// managers skip it, and kept off the person's other devices.
    Passing,
    /// For the person to paste themselves.
    Kept,
}

/// Puts text into another app through the clipboard, then gives the person's
/// clipboard back.
///
/// Whoever holds it calls [`Paster::tick`] when [`Paster::due`] comes, and
/// [`Paster::give_back`] before it goes away.
pub struct Paster<D: Desk> {
    desk: D,
    clock: Box<dyn Fn() -> u64 + Send>,
    lent: Option<Lent<D::Saved>>,
}

/// The person's clipboard while our text is on it.
struct Lent<S> {
    original: S,
    /// The change count when our text went on: any other number means that
    /// someone else has used the clipboard since.
    ours: i64,
    due_ms: u64,
}

impl<D: Desk> Paster<D> {
    /// `clock` gives milliseconds that never go back.
    pub fn new(desk: D, clock: impl Fn() -> u64 + Send + 'static) -> Self {
        Self {
            desk,
            clock: Box::new(clock),
            lent: None,
        }
    }

    pub fn focus(&self) -> Result<Focus, SenseError> {
        self.desk.focus()
    }

    /// Pastes `text` at `at`. On any refusal nothing was typed and the
    /// person's clipboard is as it was. Empty text does nothing.
    pub fn insert(&mut self, text: &str, at: &Focus) -> Result<InsertMethod, SenseError> {
        if at.secure {
            return Err(SenseError::SecureField);
        }
        if is_protected(&at.app_id) {
            return Err(SenseError::ProtectedApp);
        }
        if !self.desk.may_type() {
            return Err(SenseError::TypingNotAllowed);
        }
        self.still_at(at)?;
        if text.is_empty() {
            return Ok(InsertMethod::Paste);
        }
        let shortcut = self.desk.shortcut()?;

        // Our own text from the dictation before may still be there. The
        // clipboard to give back is then the one from before that.
        let original = match self.lent.take() {
            Some(lent) if lent.ours == self.desk.change_count() => lent.original,
            _ => self.save()?,
        };
        let (ours, put) = self.desk.put(text, Put::Passing);
        // Saving and writing took time, so look again. Nothing slow may come
        // between this look and the key press.
        let pressed = put
            .and_then(|()| self.still_at(at))
            .and_then(|()| self.desk.press(&shortcut, at));
        // Counted from the key press: that is when the app starts to read.
        self.lent = Some(Lent {
            original,
            ours,
            due_ms: (self.clock)() + RESTORE_AFTER_MS,
        });
        if let Err(error) = pressed {
            self.give_back();
            return Err(error);
        }
        Ok(InsertMethod::Paste)
    }

    /// Leaves `text` on the clipboard for the person.
    pub fn copy(&mut self, text: &str) -> Result<(), SenseError> {
        // Whether or not this works, what was there is being replaced on
        // purpose, so nothing is given back later.
        self.lent = None;
        self.desk.put(text, Put::Kept).1
    }

    /// When the clipboard is to be given back, if it is lent.
    pub fn due(&self) -> Option<u64> {
        self.lent.as_ref().map(|lent| lent.due_ms)
    }

    /// Gives the clipboard back if it is time.
    pub fn tick(&mut self) {
        if self.due().is_some_and(|due| (self.clock)() >= due) {
            self.give_back();
        }
    }

    /// Gives the clipboard back now, unless someone else has changed it since
    /// our text went on.
    pub fn give_back(&mut self) {
        if let Some(lent) = self.lent.take() {
            if lent.ours == self.desk.change_count() {
                self.desk.restore(&lent.original);
            }
        }
    }

    pub(crate) fn now(&self) -> u64 {
        (self.clock)()
    }

    /// Reads the clipboard. Reading can be slow, and what the person copies
    /// meanwhile is what they want back.
    fn save(&self) -> Result<D::Saved, SenseError> {
        for _ in 0..MOST_READS {
            let before = self.desk.change_count();
            let saved = self.desk.save()?;
            if self.desk.change_count() == before {
                return Ok(saved);
            }
        }
        Err(SenseError::TypingFailed(
            "the clipboard keeps changing".into(),
        ))
    }

    fn still_at(&self, at: &Focus) -> Result<(), SenseError> {
        if at.id.is_empty() {
            return Err(SenseError::UnknownPlace);
        }
        let now = self.desk.focus()?;
        if now.app_id != at.app_id || now.id != at.id {
            return Err(SenseError::Moved);
        }
        // The same field can turn into a password field.
        if now.secure {
            return Err(SenseError::SecureField);
        }
        Ok(())
    }
}

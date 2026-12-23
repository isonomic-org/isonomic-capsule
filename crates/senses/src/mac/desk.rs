// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use objc2::rc::autoreleasepool;
use objc2_core_graphics::{CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID};

use super::clipboard::{Clipboard, Saved};
use super::focus::{pid_of, Places};
use super::{layout, permission};
use crate::{Desk, Focus, Put, SenseError};

/// The Mac's clipboard, the place of the cursor, and Command V.
pub struct MacDesk {
    clipboard: Clipboard,
    places: Places,
}

impl MacDesk {
    pub fn new() -> Self {
        Self {
            clipboard: Clipboard::general(),
            places: Places::new(),
        }
    }
}

impl Default for MacDesk {
    fn default() -> Self {
        Self::new()
    }
}

impl Desk for MacDesk {
    type Saved = Saved;
    type Shortcut = u16;

    fn focus(&self) -> Result<Focus, SenseError> {
        autoreleasepool(|_| self.places.focus())
    }

    fn may_type(&self) -> bool {
        autoreleasepool(|_| permission::typing())
    }

    fn change_count(&self) -> i64 {
        self.clipboard.change_count()
    }

    fn save(&self) -> Result<Saved, SenseError> {
        self.clipboard.save()
    }

    fn put(&self, text: &str, how: Put) -> (i64, Result<(), SenseError>) {
        self.clipboard.put(text, how)
    }

    fn restore(&self, saved: &Saved) {
        self.clipboard.restore(saved);
    }

    fn shortcut(&self) -> Result<u16, SenseError> {
        layout::paste_key().ok_or_else(|| SenseError::TypingFailed("no key types \"v\"".into()))
    }

    fn press(&self, &key: &u16, at: &Focus) -> Result<(), SenseError> {
        let failed = || SenseError::TypingFailed("the key press could not be made".into());
        let pid = pid_of(at).ok_or_else(failed)?;
        // Apart from the real keyboard, so a key the person still holds does
        // not join in.
        let source = CGEventSource::new(CGEventSourceStateID::Private);
        let press = |down| CGEvent::new_keyboard_event(source.as_deref(), key, down);
        let (down, up) = (
            press(true).ok_or_else(failed)?,
            press(false).ok_or_else(failed)?,
        );
        for event in [&down, &up] {
            CGEvent::set_flags(Some(event), CGEventFlags::MaskCommand);
            // To that process, so no other app can get it.
            CGEvent::post_to_pid(pid, Some(event));
        }
        Ok(())
    }
}

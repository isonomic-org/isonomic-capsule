// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashSet;
use std::sync::mpsc::Receiver;
use std::sync::{LazyLock, Mutex, Once, PoisonError};

use global_hotkey::hotkey::{HotKey, Modifiers};
use global_hotkey::{Error, GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use objc2::MainThreadMarker;

use super::now_ms;
use crate::{Key, KeyEvent, KeyRouter, SenseError};

/// The system reports every key of the program to one handler.
static ROUTER: LazyLock<KeyRouter> = LazyLock::new(KeyRouter::default);

/// Keys that work in every app, registered with the system. This needs no
/// permission, and the app in front does not see the key. Dropping it gives
/// the keys up.
pub struct MacKey {
    manager: GlobalHotKeyManager,
    registered: Mutex<HashSet<u32>>,
    /// Also keeps it on the main thread, where the system wants it.
    _main: MainThreadMarker,
}

impl MacKey {
    /// On the main thread only.
    pub fn new() -> Result<Self, SenseError> {
        let main = MainThreadMarker::new().ok_or(SenseError::NotMainThread)?;
        static HANDLER: Once = Once::new();
        HANDLER.call_once(|| {
            GlobalHotKeyEvent::set_event_handler(Some(|event: GlobalHotKeyEvent| {
                ROUTER.route(event.id, event.state == HotKeyState::Pressed, now_ms());
            }));
        });
        let manager = GlobalHotKeyManager::new()
            .map_err(|error| SenseError::BadChord(String::new(), error.to_string()))?;
        Ok(Self {
            manager,
            registered: Mutex::default(),
            _main: main,
        })
    }
}

impl Key for MacKey {
    fn listen(&self, chord: &str) -> Result<Receiver<KeyEvent>, SenseError> {
        let bad = |why: String| SenseError::BadChord(chord.into(), why);
        let key: HotKey = chord
            .parse()
            .map_err(|error: global_hotkey::hotkey::HotKeyParseError| bad(error.to_string()))?;
        if !key
            .mods
            .intersects(Modifiers::ALT | Modifiers::CONTROL | Modifiers::META)
        {
            // Alone or with shift it is a letter, taken away from every app.
            return Err(bad("it needs alt, control or command".into()));
        }
        let mut registered = self
            .registered
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !registered.contains(&key.id()) {
            self.manager.register(key).map_err(|error| match error {
                Error::AlreadyRegistered(_) => SenseError::KeyTaken(chord.into()),
                error => bad(error.to_string()),
            })?;
            registered.insert(key.id());
        }
        Ok(ROUTER.listen(key.id()))
    }
}

impl Drop for MacKey {
    fn drop(&mut self) {
        // The manager gives the keys back to the system by itself.
        let registered = self
            .registered
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        for id in registered.drain() {
            ROUTER.forget(id);
        }
    }
}

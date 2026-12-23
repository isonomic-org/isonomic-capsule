// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, PoisonError};

use crate::KeyEvent;

/// Sends each key's presses to whoever listens for it. The system reports
/// all keys to one place, by number.
#[derive(Default)]
pub struct KeyRouter {
    listeners: Mutex<HashMap<u32, Listener>>,
}

struct Listener {
    events: Sender<KeyEvent>,
    down: bool,
}

impl KeyRouter {
    /// Listens for the key `id`. An earlier receiver for the same key ends.
    /// If the key is held right now, its release is not reported: this
    /// listener never saw it go down.
    pub fn listen(&self, id: u32) -> Receiver<KeyEvent> {
        let (events, receiver) = channel();
        let listener = Listener {
            events,
            down: false,
        };
        self.locked().insert(id, listener);
        receiver
    }

    pub fn forget(&self, id: u32) {
        self.locked().remove(&id);
    }

    /// The system says the key `id` went down or came up. A second press
    /// without a release between them, or a release alone, is not passed on.
    pub fn route(&self, id: u32, pressed: bool, at_ms: u64) {
        let mut listeners = self.locked();
        let Some(listener) = listeners.get_mut(&id) else {
            return;
        };
        if listener.down == pressed {
            return;
        }
        listener.down = pressed;
        let event = if pressed {
            KeyEvent::Down { at_ms }
        } else {
            KeyEvent::Up { at_ms }
        };
        // A listener that went away hears nothing; that is no failure.
        let _ = listener.events.send(event);
    }

    fn locked(&self) -> std::sync::MutexGuard<'_, HashMap<u32, Listener>> {
        self.listeners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(events: &Receiver<KeyEvent>) -> Vec<KeyEvent> {
        events.try_iter().collect()
    }

    #[test]
    fn a_held_key_is_one_press_and_one_release() {
        let router = KeyRouter::default();
        let events = router.listen(7);
        router.route(7, true, 10);
        router.route(7, true, 40);
        router.route(7, false, 900);
        router.route(7, false, 901);
        assert_eq!(
            all(&events),
            [KeyEvent::Down { at_ms: 10 }, KeyEvent::Up { at_ms: 900 }]
        );
    }

    #[test]
    fn each_listener_hears_only_its_own_key() {
        let router = KeyRouter::default();
        let (one, two) = (router.listen(1), router.listen(2));
        router.route(2, true, 5);
        router.route(3, true, 6);
        assert_eq!(all(&one), []);
        assert_eq!(all(&two), [KeyEvent::Down { at_ms: 5 }]);
    }

    #[test]
    fn listening_again_ends_the_earlier_receiver_and_starts_clean() {
        let router = KeyRouter::default();
        let first = router.listen(1);
        router.route(1, true, 1);
        let second = router.listen(1);
        router.route(1, false, 2);
        router.route(1, true, 3);
        assert_eq!(all(&first), [KeyEvent::Down { at_ms: 1 }]);
        assert!(first.recv().is_err(), "the earlier receiver has ended");
        assert_eq!(all(&second), [KeyEvent::Down { at_ms: 3 }]);
    }

    #[test]
    fn a_dropped_or_forgotten_listener_does_no_harm() {
        let router = KeyRouter::default();
        drop(router.listen(1));
        router.route(1, true, 1);
        let events = router.listen(2);
        router.forget(2);
        router.route(2, true, 1);
        assert!(events.recv().is_err());
    }
}

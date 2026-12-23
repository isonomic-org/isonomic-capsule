// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::{Desk, Focus, InsertMethod, Paster, SenseError, TextOut};

/// A [`Paster`] with the thread that gives the clipboard back on time, so
/// that [`TextOut::insert`] returns as soon as the text is on its way.
///
/// Dropping it waits for a clipboard that is still lent, at most half a
/// second, and gives it back.
pub struct Typist<D: Desk> {
    shared: Arc<Shared<D>>,
    keeper: Option<JoinHandle<()>>,
}

struct Shared<D: Desk> {
    state: Mutex<State<D>>,
    changed: Condvar,
}

struct State<D: Desk> {
    paster: Paster<D>,
    closing: bool,
}

impl<D> Typist<D>
where
    D: Desk + Send + 'static,
    D::Saved: Send,
{
    pub fn new(paster: Paster<D>) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                paster,
                closing: false,
            }),
            changed: Condvar::new(),
        });
        let keeper = std::thread::Builder::new()
            .name("clipboard-keeper".into())
            .spawn({
                let shared = shared.clone();
                move || shared.keep()
            })?;
        Ok(Self {
            shared,
            keeper: Some(keeper),
        })
    }
}

impl<D: Desk> Typist<D> {
    /// Gives a lent clipboard back now. Call it before the program ends in a
    /// way that drops nothing, such as `std::process::exit`. An app that has
    /// not read the text yet gets the person's clipboard instead.
    pub fn give_back(&self) {
        self.shared.locked().paster.give_back();
    }
}

impl<D: Desk> TextOut for Typist<D> {
    fn focus(&self) -> Result<Focus, SenseError> {
        self.shared.locked().paster.focus()
    }

    fn insert(&self, text: &str, at: &Focus) -> Result<InsertMethod, SenseError> {
        let result = self.shared.locked().paster.insert(text, at);
        self.shared.changed.notify_one();
        result
    }

    fn copy(&self, text: &str) -> Result<(), SenseError> {
        self.shared.locked().paster.copy(text)
    }
}

impl<D: Desk> Drop for Typist<D> {
    fn drop(&mut self) {
        self.shared.locked().closing = true;
        self.shared.changed.notify_one();
        if let Some(keeper) = self.keeper.take() {
            let _ = keeper.join();
        }
    }
}

impl<D: Desk> Shared<D> {
    fn keep(&self) {
        let mut state = self.locked();
        loop {
            state.paster.tick();
            state = match state.paster.due() {
                Some(due) => {
                    let left = due.saturating_sub(state.paster.now());
                    self.changed
                        .wait_timeout(state, Duration::from_millis(left))
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None if state.closing => return,
                None => self
                    .changed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
            };
        }
    }

    fn locked(&self) -> MutexGuard<'_, State<D>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

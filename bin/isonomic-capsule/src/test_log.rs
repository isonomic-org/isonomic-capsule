// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The lines a test's own thread logged. The shared ring holds only the
//! last few lines of every test running at once, so a test that looks for
//! its own lines there can miss them.

use std::cell::RefCell;

thread_local! {
    static LOGGED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Keep one line this thread logged.
pub fn keep(line: &str) {
    LOGGED.with(|lines| lines.borrow_mut().push(line.to_string()));
}

/// The lines this thread has logged so far.
pub fn logged() -> Vec<String> {
    LOGGED.with(|lines| lines.borrow().clone())
}

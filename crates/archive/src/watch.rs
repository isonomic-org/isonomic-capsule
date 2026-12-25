// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Following a save or a fetch while it runs, and stopping a fetch.

/// Told how far a save or a fetch has come. Called from the thread that
/// runs it, after each pack: keep it quick.
pub trait Watch: Sync {
    /// Bytes sent or read so far, and in all once that is known. A save
    /// knows its total only at the end; a fetch knows it from the start.
    fn moved(&self, _done: u64, _total: Option<u64>) {}

    /// Whether the person asked to stop. A fetch looks before each pack
    /// and ends with [`crate::Error::Stopped`], leaving what it wrote so a
    /// later fetch goes on. A save never stops part-way.
    fn stopped(&self) -> bool {
        false
    }
}

/// Nobody watches.
pub struct Unwatched;

impl Watch for Unwatched {}

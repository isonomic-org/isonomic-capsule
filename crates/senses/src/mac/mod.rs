// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The three jobs on macOS.
//!
//! The program's main thread must run the system's event loop
//! ([`run_app`]): keys arrive there, and the keyboard layout can only be read
//! there. The microphone and typing work from any other thread.

mod clipboard;
mod desk;
mod focus;
mod key;
mod layout;
mod mic;
pub mod permission;

use std::sync::LazyLock;
use std::time::Instant;

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

pub use desk::MacDesk;
pub use key::MacKey;
pub use mic::MacMic;

use crate::{Paster, SenseError, Typist};

/// The clock behind every [`crate::KeyEvent`], in milliseconds.
pub fn now_ms() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_millis() as u64
}

/// Typing into other apps, ready to use.
pub fn text_out() -> Result<Typist<MacDesk>, SenseError> {
    Typist::new(Paster::new(MacDesk::new(), now_ms))
        .map_err(|error| SenseError::TypingFailed(error.to_string()))
}

/// Runs the system's event loop on the main thread, with no icon in the Dock.
/// It does not come back: end the program with `std::process::exit`, after
/// [`Typist::give_back`].
pub fn run_app() -> Result<(), SenseError> {
    let main = MainThreadMarker::new().ok_or(SenseError::NotMainThread)?;
    let app = NSApplication::sharedApplication(main);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.run();
    Ok(())
}

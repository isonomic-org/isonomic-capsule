// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The helper's three jobs on the person's computer: the key that starts
//! dictation ([`Key`]), the microphone ([`Mic`]) and typing into the app in
//! front ([`TextOut`]).
//!
//! - **The rules are apart from the system.** What a press means
//!   ([`KeyRouter`]), how sound becomes frames ([`Framer`], [`FrameQueue`])
//!   and how text reaches another app without losing the person's clipboard
//!   ([`Paster`], [`Typist`]) know nothing of the system, and are tested with
//!   stand-ins on every platform. The module `mac` joins them to macOS.
//! - **Nothing listens by itself.** The microphone is open from
//!   [`Mic::open`] until its stream is dropped, and at no other time. Sound
//!   is only ever in memory.
//! - **Never the wrong window.** Text goes to the place the person was in
//!   when they let go of the key, or nowhere. Return is never sent.

mod error;
mod frames;
mod keys;
mod paste;
mod protected;
mod queue;
mod typist;

#[cfg(target_os = "macos")]
pub mod mac;

#[cfg(test)]
mod frames_tests;
#[cfg(test)]
mod paste_tests;

use std::sync::mpsc::Receiver;

pub use error::SenseError;
pub use frames::{Framer, FRAME_MS, FRAME_SAMPLES, SAMPLE_RATE};
pub use keys::KeyRouter;
pub use paste::{Desk, Paster, Put, RESTORE_AFTER_MS};
pub use protected::is_protected;
pub use queue::{End, FrameQueue, Popped};
pub use typist::Typist;

/// The key went down or came up. Times are milliseconds on one clock that
/// never goes back; only differences between them mean anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEvent {
    Down { at_ms: u64 },
    Up { at_ms: u64 },
}

/// The key that works in every app.
pub trait Key {
    /// Listens for `chord`, such as `alt+space`. Every press gives one
    /// [`KeyEvent::Down`] and then one [`KeyEvent::Up`], however long it is
    /// held. Listening again for the same chord ends the earlier receiver.
    fn listen(&self, chord: &str) -> Result<Receiver<KeyEvent>, SenseError>;
}

/// 20 ms of sound: 320 samples, 16 kHz, one channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub samples: [i16; FRAME_SAMPLES],
}

/// The microphone the person chose in the system's settings.
pub trait Mic {
    /// Opens the microphone. It stays open until the stream is dropped, so
    /// drop it as soon as the person lets go: holding a wireless headset's
    /// microphone open lowers the quality of what they hear.
    fn open(&self) -> Result<Box<dyn MicStream>, SenseError>;
}

/// An open microphone.
pub trait MicStream: Send {
    /// The next frame, waiting for it. `None` when the microphone has
    /// stopped; [`MicStream::error`] says why.
    fn next(&mut self) -> Option<Frame>;
    /// A frame that is already here, without waiting: for the last of the
    /// sound once the person has let go.
    fn ready(&mut self) -> Option<Frame>;
    /// How loud the newest sound is, from 0 to 100.
    fn level(&self) -> u8;
    /// Why the microphone stopped, once [`MicStream::next`] gave `None`.
    fn error(&self) -> Option<SenseError>;
    /// How many frames were dropped because nobody took them in time.
    fn lost(&self) -> u64;
}

/// Where the person's cursor is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Focus {
    /// The app's identifier.
    pub app_id: String,
    /// The app's name, as the person sees it.
    pub app_name: String,
    /// What kind of field has the cursor, when the app says.
    pub field: Option<String>,
    /// A password field.
    pub secure: bool,
    /// This place: the same as long as the cursor stays in the same field of
    /// the same window. An app that names only its window gives the same for
    /// every field in it; one that names neither gives nothing here, and text
    /// is never put there.
    pub id: String,
}

/// How text reached the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertMethod {
    /// Set on the field itself. Not used yet.
    Element,
    /// Through the clipboard, which was given back.
    Paste,
    /// As key presses. Not used yet.
    Keys,
}

/// Typing into the app in front.
pub trait TextOut {
    /// Where the cursor is now. Read it when the person lets go of the key.
    fn focus(&self) -> Result<Focus, SenseError>;
    /// Puts `text` at `at`, or refuses and leaves the clipboard as it was.
    fn insert(&self, text: &str, at: &Focus) -> Result<InsertMethod, SenseError>;
    /// Leaves `text` on the clipboard for the person to paste themselves:
    /// what to do when [`TextOut::insert`] refused.
    fn copy(&self, text: &str) -> Result<(), SenseError>;
}

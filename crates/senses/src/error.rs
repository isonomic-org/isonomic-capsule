// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

/// Why the key, the microphone or typing did not work. [`SenseError::code`]
/// is what other programs match on; the text is for a log.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SenseError {
    #[error("the key {0:?} cannot be used: {1}")]
    BadChord(String, String),
    #[error("another app already has the key {0:?}")]
    KeyTaken(String),
    #[error("this must be set up on the program's main thread")]
    NotMainThread,

    #[error("the person has not been asked about the microphone yet")]
    MicNotAsked,
    #[error("the person has not allowed the microphone")]
    MicNotAllowed,
    #[error("there is no microphone")]
    NoMic,
    #[error("the microphone is in use and cannot be shared")]
    MicBusy,
    #[error("the microphone went away")]
    MicLost,
    #[error("the microphone sends nothing")]
    MicSilent,
    #[error("the microphone failed: {0}")]
    MicFailed(String),

    #[error("the cursor is in a password field")]
    SecureField,
    #[error("text is never typed into this app")]
    ProtectedApp,
    #[error("the cursor moved to another place")]
    Moved,
    #[error("the app does not say where the cursor is")]
    UnknownPlace,
    #[error("the person has not allowed typing into other apps")]
    TypingNotAllowed,
    #[error("no app is in front")]
    NoFocus,
    #[error("the clipboard cannot be read, so it could not be given back")]
    ClipboardNotAllowed,
    #[error("typing failed: {0}")]
    TypingFailed(String),
}

impl SenseError {
    /// A short name that stays the same between versions.
    pub fn code(&self) -> &'static str {
        match self {
            Self::BadChord(..) => "key.bad_chord",
            Self::KeyTaken(_) => "key.taken",
            Self::NotMainThread => "senses.not_main_thread",
            Self::MicNotAsked => "mic.not_asked",
            Self::MicNotAllowed => "mic.not_allowed",
            Self::NoMic => "mic.none",
            Self::MicBusy => "mic.busy",
            Self::MicLost => "mic.lost",
            Self::MicSilent => "mic.silent",
            Self::MicFailed(_) => "mic.failed",
            Self::SecureField => "typing.secure_field",
            Self::ProtectedApp => "typing.protected_app",
            Self::Moved => "typing.moved",
            Self::UnknownPlace => "typing.unknown_place",
            Self::TypingNotAllowed => "typing.not_allowed",
            Self::NoFocus => "typing.no_focus",
            Self::ClipboardNotAllowed => "typing.clipboard_not_allowed",
            Self::TypingFailed(_) => "typing.failed",
        }
    }
}

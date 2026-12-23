// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One dictation: from the key going down to text at the cursor.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};

use senses::{Frame, KeyEvent, Mic, MicStream, SenseError, TextOut};

/// Letting go sooner than this was a slip.
const SHORTEST_MS: u64 = 300;

/// Turns sound into words, while the person speaks.
pub trait Ears: Send {
    /// More sound: 16 kHz, one channel, from -1.0 to 1.0. It may take its
    /// time; the microphone does not wait for it.
    fn feed(&mut self, sound: &[f32]) -> Result<(), String>;
    /// The person let go: all the words since the last finish or forget.
    fn finish(&mut self) -> Result<String, String>;
    /// The sound so far is not wanted.
    fn forget(&mut self);
}

/// Everything a dictation needs.
pub struct Parts<'a> {
    pub mic: &'a dyn Mic,
    pub out: &'a (dyn TextOut + Sync),
    pub ears: &'a mut dyn Ears,
    /// Cleans the words by rules.
    pub tidy: &'a dyn Fn(&str) -> String,
    /// Hears of each state as it begins.
    pub show: &'a dyn Fn(&State),
    pub now_ms: &'a dyn Fn() -> u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Listening,
    /// The microphone stopped by itself. What was heard is still used.
    MicStopped(SenseError),
    Transcribing,
    /// `after_ms` is the time from letting go to the text being on its way.
    Typed {
        app: String,
        after_ms: u64,
    },
    /// It could not be typed, so it is on the clipboard.
    Copied(SenseError),
    /// It could not be typed and was not copied. The words are here so they
    /// are not lost.
    NotTyped(SenseError, String),
    TooShort,
    NothingHeard,
    /// The key was used again before this dictation was done, and that use
    /// was not recorded.
    Missed,
    MicFailed(SenseError),
    SpeechFailed(String),
}

enum Sound {
    Heard(Vec<f32>),
    Forget,
}

/// Runs one dictation. The key went down at `down_ms`; `keys` tells when it
/// comes up.
pub fn dictate(parts: Parts<'_>, down_ms: u64, keys: &mut Receiver<KeyEvent>) -> State {
    let show = parts.show;
    let end = run(parts, down_ms, keys);
    show(&end);
    if missed(keys) {
        show(&State::Missed);
    }
    end
}

fn run(parts: Parts<'_>, down_ms: u64, keys: &mut Receiver<KeyEvent>) -> State {
    let Parts {
        mic,
        out,
        ears,
        tidy,
        show,
        now_ms,
    } = parts;
    // Two threads besides this one. The first does nothing but wait for the
    // key to come up and read the place of the cursor at that moment: the
    // microphone can be slow to open or to answer, and the person may be in
    // another window by then. The second finds the words.
    let up = AtomicBool::new(false);
    let (recorded, (up_ms, at)) = std::thread::scope(|scope| {
        let released = scope.spawn(|| {
            let up_ms = wait_for_up(keys);
            up.store(true, Ordering::Release);
            (up_ms, out.focus())
        });
        let recorded = mic.open().map(|mut mic| {
            show(&State::Listening);
            let (sound, heard) = channel();
            let ears = scope.spawn(move || listen(ears, &heard));
            record(&mut *mic, &up, &sound, show);
            drop(mic);
            (sound, ears)
        });
        let released = released.join().unwrap_or((None, Err(SenseError::NoFocus)));
        let up_ms = released.0.unwrap_or_else(now_ms);
        let words = recorded.map(|(sound, ears)| {
            if up_ms.saturating_sub(down_ms) < SHORTEST_MS {
                let _ = sound.send(Sound::Forget);
            } else {
                show(&State::Transcribing);
            }
            drop(sound);
            ears.join()
                .unwrap_or_else(|_| Err("the speech part stopped".into()))
        });
        (words, (up_ms, released.1))
    });

    let words = match recorded {
        Ok(words) => words,
        Err(error) => return State::MicFailed(error),
    };
    let words = match words {
        Ok(Some(words)) => words,
        Ok(None) => return State::TooShort,
        Err(error) => return State::SpeechFailed(error),
    };
    let text = tidy(&words);
    // A line break alone was asked for, and is typed.
    if text.is_empty() {
        return State::NothingHeard;
    }
    let typed = at.and_then(|at| out.insert(&text, &at).map(|_| at.app_name));
    match typed {
        Ok(app) => State::Typed {
            app,
            after_ms: now_ms().saturating_sub(up_ms),
        },
        // What was said at a password may be the password; and a clipboard
        // that cannot be read must not be written over.
        Err(
            error @ (SenseError::SecureField
            | SenseError::ProtectedApp
            | SenseError::ClipboardNotAllowed),
        ) => State::NotTyped(error, text),
        Err(error) => match out.copy(&text) {
            Ok(()) => State::Copied(error),
            Err(_) => State::NotTyped(error, text),
        },
    }
}

/// When the key came up, or nothing if the key itself went away.
fn wait_for_up(keys: &mut Receiver<KeyEvent>) -> Option<u64> {
    keys.iter().find_map(|event| match event {
        KeyEvent::Up { at_ms } => Some(at_ms),
        KeyEvent::Down { .. } => None,
    })
}

/// Drops presses made while a dictation was being finished, and says whether
/// there were any. Their sound was not recorded, so they must not run later
/// as if it had been.
fn missed(keys: &Receiver<KeyEvent>) -> bool {
    // Every one of them, so nothing that stops at the first.
    keys.try_iter()
        .filter(|event| matches!(event, KeyEvent::Down { .. }))
        .count()
        > 0
}

/// Passes sound on until the key is up, or the microphone stops.
fn record(mic: &mut dyn MicStream, up: &AtomicBool, sound: &Sender<Sound>, show: &dyn Fn(&State)) {
    // Nobody listens any more once the speech part has failed; the person
    // hears of it when they let go.
    let pass = |frame: Frame| {
        let samples = frame.samples.iter().map(|&s| f32::from(s) / 32_768.0);
        let _ = sound.send(Sound::Heard(samples.collect()));
    };
    while !up.load(Ordering::Acquire) {
        match mic.next() {
            Some(frame) => pass(frame),
            None => {
                let error = mic.error().unwrap_or(SenseError::MicLost);
                return show(&State::MicStopped(error));
            }
        }
    }
    // The end of the last word may still be waiting. No more than was there
    // can come, because it is taken far faster than it is made.
    while let Some(frame) = mic.ready() {
        pass(frame);
    }
}

/// Feeds the ears until the sound ends. Nothing if it was not wanted.
fn listen(ears: &mut dyn Ears, heard: &Receiver<Sound>) -> Result<Option<String>, String> {
    for sound in heard {
        let fed = match sound {
            Sound::Heard(samples) => ears.feed(&samples),
            Sound::Forget => {
                ears.forget();
                return Ok(None);
            }
        };
        if let Err(error) = fed {
            ears.forget();
            return Err(error);
        }
    }
    ears.finish().map(Some)
}

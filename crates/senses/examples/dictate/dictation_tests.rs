// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::cell::RefCell;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Condvar, Mutex};

use senses::{
    Focus, Frame, InsertMethod, KeyEvent, Mic, MicStream, SenseError, TextOut, FRAME_SAMPLES,
};

use crate::dictation::{dictate, Ears, Parts, State};

/// A microphone with this many frames in it. When they are used up the
/// person lets go, and goes to another window once the cursor was read. Only
/// then does the microphone answer again, or it goes away.
struct FakeMic {
    frames: usize,
    lost: bool,
    up_ms: u64,
    keys: Mutex<Option<Sender<KeyEvent>>>,
    read: Arc<Read>,
}

/// Whether the place of the cursor was read.
#[derive(Default)]
struct Read(Mutex<bool>, Condvar);

struct FakeStream {
    left: usize,
    lost: bool,
    up_ms: u64,
    keys: Sender<KeyEvent>,
    read: Arc<Read>,
}

impl Mic for FakeMic {
    fn open(&self) -> Result<Box<dyn MicStream>, SenseError> {
        let keys = self.keys.lock().unwrap().take();
        Ok(Box::new(FakeStream {
            left: self.frames,
            lost: self.lost,
            up_ms: self.up_ms,
            keys: keys.ok_or(SenseError::MicNotAllowed)?,
            read: self.read.clone(),
        }))
    }
}

impl MicStream for FakeStream {
    fn next(&mut self) -> Option<Frame> {
        // The key is up, but the recording has not noticed: silence.
        if self.left == 0 {
            return Some(Frame {
                samples: [0; FRAME_SAMPLES],
            });
        }
        self.left -= 1;
        if self.left == 0 {
            let _ = self.keys.send(KeyEvent::Up { at_ms: self.up_ms });
            let read = self.read.0.lock().unwrap();
            drop(self.read.1.wait_while(read, |read| !*read).unwrap());
            if self.lost {
                return None;
            }
        }
        Some(Frame {
            samples: [16_384; FRAME_SAMPLES],
        })
    }
    fn ready(&mut self) -> Option<Frame> {
        None
    }
    fn level(&self) -> u8 {
        0
    }
    fn error(&self) -> Option<SenseError> {
        Some(SenseError::MicLost)
    }
    fn lost(&self) -> u64 {
        0
    }
}

#[derive(Default)]
struct FakeOut {
    refuses: Option<SenseError>,
    typed: Mutex<Vec<String>>,
    copied: Mutex<Vec<String>>,
    read: Arc<Read>,
}

impl TextOut for FakeOut {
    fn focus(&self) -> Result<Focus, SenseError> {
        *self.read.0.lock().unwrap() = true;
        self.read.1.notify_all();
        Ok(Focus {
            app_id: "com.isonomic.notes".into(),
            app_name: "Notes".into(),
            field: None,
            secure: false,
            id: "1/1/1".into(),
        })
    }
    fn insert(&self, text: &str, _: &Focus) -> Result<InsertMethod, SenseError> {
        if let Some(error) = &self.refuses {
            return Err(error.clone());
        }
        self.typed.lock().unwrap().push(text.into());
        Ok(InsertMethod::Paste)
    }
    fn copy(&self, text: &str) -> Result<(), SenseError> {
        self.copied.lock().unwrap().push(text.into());
        Ok(())
    }
}

/// Answers with how much it heard.
#[derive(Default)]
struct FakeEars {
    samples: usize,
    silent: bool,
    broken: bool,
}

impl Ears for FakeEars {
    fn feed(&mut self, sound: &[f32]) -> Result<(), String> {
        self.samples += sound.iter().filter(|&&sample| sample == 0.5).count();
        match self.broken {
            true => Err("no model".into()),
            false => Ok(()),
        }
    }
    fn finish(&mut self) -> Result<String, String> {
        let heard = std::mem::take(&mut self.samples);
        Ok(match self.silent {
            true => String::new(),
            false => format!("{heard} samples"),
        })
    }
    fn forget(&mut self) {
        self.samples = 0;
    }
}

struct Case {
    mic: FakeMic,
    out: FakeOut,
    ears: FakeEars,
}

impl Case {
    /// The key goes down at 1000 ms and comes up at 3000 ms; it is 3400 ms
    /// when the text is typed.
    fn new() -> Self {
        let read = Arc::new(Read::default());
        Self {
            mic: FakeMic {
                frames: 100,
                lost: false,
                up_ms: 3_000,
                keys: Mutex::new(None),
                read: read.clone(),
            },
            out: FakeOut {
                read,
                ..FakeOut::default()
            },
            ears: FakeEars::default(),
        }
    }

    fn run(&mut self) -> Vec<State> {
        let (keys, mut events) = channel();
        *self.mic.keys.get_mut().unwrap() = Some(keys);
        let states = RefCell::new(Vec::new());
        let parts = Parts {
            mic: &self.mic,
            out: &self.out,
            ears: &mut self.ears,
            tidy: &|words| match words.is_empty() {
                true => String::new(),
                false => format!("{words}. "),
            },
            show: &|state| states.borrow_mut().push(state.clone()),
            now_ms: &|| 3_400,
        };
        let end = dictate(parts, 1_000, &mut events);
        let states = states.into_inner();
        assert_eq!(states.last(), Some(&end));
        states
    }
}

#[test]
fn all_that_was_said_is_typed() {
    let mut case = Case::new();
    let typed = State::Typed {
        app: "Notes".into(),
        after_ms: 400,
    };
    assert_eq!(case.run(), [State::Listening, State::Transcribing, typed]);
    assert_eq!(*case.out.typed.lock().unwrap(), ["32000 samples. "]);
}

#[test]
fn a_slip_of_the_key_types_nothing_and_is_forgotten() {
    let mut case = Case::new();
    case.mic.up_ms = 1_299;
    assert_eq!(case.run(), [State::Listening, State::TooShort]);
    assert_eq!(case.ears.samples, 0);
    assert!(case.out.typed.lock().unwrap().is_empty());
}

#[test]
fn silence_types_nothing() {
    let mut case = Case::new();
    case.ears.silent = true;
    assert_eq!(case.run().last(), Some(&State::NothingHeard));
    assert!(case.out.typed.lock().unwrap().is_empty());
}

#[test]
fn what_was_heard_before_the_microphone_went_away_is_typed() {
    let mut case = Case::new();
    case.mic.lost = true;
    let states = case.run();
    assert_eq!(states[1], State::MicStopped(SenseError::MicLost));
    assert_eq!(*case.out.typed.lock().unwrap(), ["31680 samples. "]);
}

#[test]
fn text_that_cannot_be_typed_is_copied() {
    let mut case = Case::new();
    case.out.refuses = Some(SenseError::Moved);
    assert_eq!(case.run().last(), Some(&State::Copied(SenseError::Moved)));
    assert_eq!(*case.out.copied.lock().unwrap(), ["32000 samples. "]);
}

#[test]
fn text_for_a_password_field_is_not_left_on_the_clipboard() {
    let mut case = Case::new();
    case.out.refuses = Some(SenseError::SecureField);
    let words = "32000 samples. ".to_string();
    assert_eq!(
        case.run().last(),
        Some(&State::NotTyped(SenseError::SecureField, words))
    );
    assert!(case.out.copied.lock().unwrap().is_empty());
}

#[test]
fn a_broken_speech_part_or_microphone_is_told() {
    let mut case = Case::new();
    case.ears.broken = true;
    assert_eq!(
        case.run().last(),
        Some(&State::SpeechFailed("no model".into()))
    );
    assert_eq!(case.ears.samples, 0);

    let (keys, mut events) = channel();
    keys.send(KeyEvent::Up { at_ms: 900 }).unwrap();
    let case = &mut Case::new();
    let parts = Parts {
        mic: &case.mic,
        out: &case.out,
        ears: &mut case.ears,
        tidy: &str::to_string,
        show: &|_| {},
        now_ms: &|| 0,
    };
    assert_eq!(
        dictate(parts, 0, &mut events),
        State::MicFailed(SenseError::MicNotAllowed)
    );
}

/// Pressing again while the words are still being found must not start a
/// dictation later, with none of the sound.
#[test]
fn a_press_that_came_too_early_is_told_and_dropped() {
    let case = &mut Case::new();
    let (keys, mut events) = channel();
    *case.mic.keys.get_mut().unwrap() = Some(keys.clone());
    let states = RefCell::new(Vec::new());
    let parts = Parts {
        mic: &case.mic,
        out: &case.out,
        ears: &mut case.ears,
        tidy: &|words| {
            keys.send(KeyEvent::Down { at_ms: 3_100 }).unwrap();
            keys.send(KeyEvent::Up { at_ms: 3_300 }).unwrap();
            words.to_string()
        },
        show: &|state| states.borrow_mut().push(state.clone()),
        now_ms: &|| 3_400,
    };
    dictate(parts, 1_000, &mut events);
    assert_eq!(states.borrow().last(), Some(&State::Missed));
    assert!(events.try_recv().is_err());
    assert_eq!(*case.out.typed.lock().unwrap(), ["32000 samples"]);
}

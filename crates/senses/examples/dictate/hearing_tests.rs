// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use harness_senses::dictate::{polish, Style};
use isonomic_speech::{SpeechError, SpeechModels};

use crate::asked::{Asked, Ear};
use crate::dictation::Ears;
use crate::hearing::{Hearing, Models, Piece, Runner};

/// Cuts a piece at every silent sample. A piece's words are looked up by
/// its first sample.
#[derive(Default)]
struct Fake {
    words: Vec<&'static str>,
    at: u64,
    open: Vec<f32>,
    asked: usize,
}

impl Fake {
    fn close(&mut self) -> Option<Piece> {
        let sound = std::mem::take(&mut self.open);
        (!sound.is_empty()).then(|| Piece {
            start_ms: self.at - sound.len() as u64 * 1000,
            end_ms: self.at,
            sound,
        })
    }
}

impl Runner for Fake {
    fn cut(&mut self, sound: &[f32]) -> Result<Vec<Piece>, String> {
        let mut pieces = Vec::new();
        for &sample in sound {
            if sample == 0.0 {
                pieces.extend(self.close());
            } else {
                self.open.push(sample);
            }
            // Each sample stands for a second.
            self.at += 1000;
        }
        Ok(pieces)
    }

    fn end(&mut self) -> Vec<Piece> {
        let last = self.close();
        self.at = 0;
        last.into_iter().collect()
    }

    fn words(&mut self, sound: &[f32]) -> Result<String, String> {
        self.asked += 1;
        let words = self.words.get(sound[0] as usize - 1);
        words.map(|w| (*w).into()).ok_or("broken".into())
    }
}

fn hearing(words: &[&'static str]) -> Hearing<Fake> {
    let words = words.to_vec();
    Hearing::new(
        Fake {
            words,
            ..Fake::default()
        },
        "en",
    )
}

#[test]
fn pieces_become_words_while_the_person_still_speaks() {
    let mut ears = hearing(&["um, hello there", "new paragraph", "i am here"]);
    ears.feed(&[1.0, 1.0, 0.0, 2.0]).unwrap();
    ears.feed(&[2.0, 0.0, 3.0]).unwrap();
    assert_eq!(ears.runner().asked, 2);
    let said = ears.finish().unwrap();
    assert_eq!(said, "um, hello there\nnew paragraph\ni am here");
    let typed = polish(&said, Style::Sentences, "en");
    assert_eq!(typed, "Hello there\n\nI am here. ");
    // Nothing said can press Return in a terminal.
    assert!(!polish(&said, Style::Literal, "en").contains('\n'));
}

#[test]
fn each_dictation_starts_with_nothing() {
    let mut ears = hearing(&["one", "two"]);
    ears.feed(&[1.0, 1.0, 0.0, 1.0]).unwrap();
    ears.forget();
    ears.feed(&[2.0, 2.0]).unwrap();
    assert_eq!(ears.finish().unwrap(), "two");
    // The same words again are a new dictation, not an echo of the last.
    ears.feed(&[2.0, 2.0]).unwrap();
    assert_eq!(ears.finish().unwrap(), "two");
    assert_eq!(ears.finish().unwrap(), "");
}

#[test]
fn a_piece_that_fails_fails_the_dictation_and_not_the_next() {
    let mut ears = hearing(&["one"]);
    ears.feed(&[1.0, 0.0, 9.0]).unwrap();
    assert_eq!(ears.finish(), Err("broken".into()));
    ears.feed(&[1.0]).unwrap();
    assert_eq!(ears.finish().unwrap(), "one");
}

#[test]
fn the_command_line_is_read_or_refused() {
    let read = |line: &str| Asked::read(line.split(' ').map(String::from));
    let models = read("--model a --detection b --language ar --style literal").unwrap();
    assert_eq!(
        models,
        Asked {
            ear: Ear::Models {
                text: "a".into(),
                detection: "b".into()
            },
            language: "ar".into(),
            style: Style::Literal,
        }
    );
    let told = read("--words hi").unwrap();
    assert_eq!(told.ear, Ear::Told("hi".into()));
    assert_eq!(
        (told.language.as_str(), told.style),
        ("en", Style::Sentences)
    );
    for bad in [
        "",
        "--model a",
        "--words",
        "--words a --model b",
        "--words a --style x",
    ] {
        assert!(read(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_model_that_is_not_there_is_told_at_once() {
    let files = SpeechModels::new("/no/text.gguf").with_detection("/no/detection.gguf");
    let error = Models::load(&files, "en").err();
    assert!(matches!(error, Some(SpeechError::Model(_))), "{error:?}");
}

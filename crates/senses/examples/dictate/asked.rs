// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the program was asked for on its command line.

use std::path::PathBuf;

use harness_senses::dictate::Style;

const USAGE: &str = "usage: dictate --model <text.gguf> --detection <speech-or-silence.gguf> \
[--language en] [--style sentences|chat|literal]
   or: dictate --words \"some text\" [--language en] [--style ...]
Use --style literal in terminals and code editors: it never types a new line.";

#[derive(Debug, PartialEq)]
pub enum Ear {
    Models {
        text: PathBuf,
        detection: PathBuf,
    },
    /// Hears nothing, and says this.
    Told(String),
}

#[derive(Debug, PartialEq)]
pub struct Asked {
    pub ear: Ear,
    pub language: String,
    pub style: Style,
}

impl Asked {
    /// The error says how to ask.
    pub fn read(args: impl IntoIterator<Item = String>) -> Result<Self, &'static str> {
        let (mut text, mut detection, mut words) = (None, None, None);
        let (mut language, mut style) = ("en".to_string(), Style::Sentences);
        let mut args = args.into_iter();
        while let Some(name) = args.next() {
            let value = args.next().ok_or(USAGE)?;
            match name.as_str() {
                "--model" => text = Some(value.into()),
                "--detection" => detection = Some(value.into()),
                "--words" => words = Some(value),
                "--language" => language = value,
                "--style" => {
                    style = match value.as_str() {
                        "sentences" => Style::Sentences,
                        "chat" => Style::Chat,
                        "literal" => Style::Literal,
                        _ => return Err(USAGE),
                    }
                }
                _ => return Err(USAGE),
            }
        }
        let ear = match (text, detection, words) {
            (Some(text), Some(detection), None) => Ear::Models { text, detection },
            (None, None, Some(words)) => Ear::Told(words),
            _ => return Err(USAGE),
        };
        Ok(Self {
            ear,
            language,
            style,
        })
    }
}

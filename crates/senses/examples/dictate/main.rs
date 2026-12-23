// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Dictation in one process, on a Mac: hold Option and Space in any app,
//! speak, let go, and the text appears at the cursor. States are printed.
//!
//! The speech runner and the rules that clean the text are not joined yet.
//! Until they are, `--words "some text"` types that text in place of what was
//! said, with the real key, microphone and typing:
//!
//! `cargo run -p senses --example dictate -- --words "some text"`

#[cfg(any(target_os = "macos", test))]
mod dictation;
#[cfg(test)]
mod dictation_tests;

#[cfg(target_os = "macos")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;

    use dictation::{dictate, Ears, Parts};
    use senses::mac::{now_ms, permission, run_app, text_out, MacKey, MacMic};
    use senses::{Key, KeyEvent};

    /// Hears nothing, and says what it was told to.
    struct Told {
        words: String,
        samples: usize,
    }

    impl Ears for Told {
        fn feed(&mut self, sound: &[f32]) -> Result<(), String> {
            self.samples += sound.len();
            Ok(())
        }
        fn finish(&mut self) -> Result<String, String> {
            println!("  {} ms of sound, not listened to", self.samples / 16);
            self.samples = 0;
            Ok(self.words.clone())
        }
        fn forget(&mut self) {
            self.samples = 0;
        }
    }

    let mut args = std::env::args().skip(1);
    let words = match (args.next().as_deref(), args.next()) {
        (Some("--words"), Some(words)) => words,
        _ => {
            return Err(
                "no speech model is joined yet; try --words \"some text\" to type that".into(),
            )
        }
    };
    let mut ears = Told { words, samples: 0 };

    permission::ask_microphone(|_| {});
    if !permission::typing() {
        permission::ask_typing();
        println!("Typing is not allowed yet, so text will be copied instead.");
    }
    let key = MacKey::new()?;
    let mut keys = key.listen("alt+space")?;
    let out = Arc::new(text_out()?);
    println!("Hold Option and Space, speak, let go. Press Return here to end.");

    let last = out.clone();
    std::thread::spawn(move || {
        // Nothing read means there is no terminal to press Return in.
        if matches!(std::io::stdin().read_line(&mut String::new()), Ok(1..)) {
            last.give_back();
            std::process::exit(0);
        }
    });
    std::thread::spawn(move || {
        while let Ok(event) = keys.recv() {
            let KeyEvent::Down { at_ms } = event else {
                continue;
            };
            let parts = Parts {
                mic: &MacMic,
                out: &*out,
                ears: &mut ears,
                tidy: &|words| format!("{} ", words.trim()),
                show: &|state| println!("{state:?}"),
                now_ms: &now_ms,
            };
            dictate(parts, at_ms, &mut keys);
        }
    });
    run_app()?;
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("This needs a Mac.");
}

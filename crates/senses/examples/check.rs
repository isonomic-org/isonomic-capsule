// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tries the three jobs on a real Mac, with no speech model: hold Option and
//! Space in any app and let go. It shows how loud the microphone was, then
//! types "hello" at the cursor.
//!
//! `cargo run -p senses --example check`. The terminal it runs in is the
//! program that needs the microphone and typing to be allowed.

#[cfg(target_os = "macos")]
fn main() -> Result<(), senses::SenseError> {
    use senses::mac::{permission, run_app, text_out, MacKey, MacMic};
    use senses::{Key, KeyEvent, Mic, TextOut};

    permission::ask_microphone(|allowed| println!("microphone allowed: {allowed}"));
    if !permission::typing() {
        permission::ask_typing();
    }
    let key = MacKey::new()?;
    let events = key.listen("alt+space")?;
    let out = text_out()?;
    println!("Hold Option and Space, then let go. Control C ends this.");

    std::thread::spawn(move || {
        while let Ok(event) = events.recv() {
            let KeyEvent::Down { at_ms: down } = event else {
                continue;
            };
            let mut mic = match MacMic.open() {
                Ok(mic) => Some(mic),
                Err(error) => {
                    println!("microphone: {} ({error})", error.code());
                    None
                }
            };
            let (mut frames, mut loudest, mut first) = (0u32, 0, None);
            let up = loop {
                if let Ok(KeyEvent::Up { at_ms }) = events.try_recv() {
                    break at_ms;
                }
                match mic
                    .as_mut()
                    .map(|mic| mic.next().ok_or_else(|| mic.error()))
                {
                    Some(Ok(_)) => {
                        first.get_or_insert_with(senses::mac::now_ms);
                        frames += 1;
                        loudest = loudest.max(mic.as_ref().map_or(0, |mic| mic.level()));
                    }
                    Some(Err(error)) => {
                        println!("microphone stopped: {error:?}");
                        mic = None;
                    }
                    None => std::thread::sleep(std::time::Duration::from_millis(10)),
                }
            };
            drop(mic);
            println!(
                "held {} ms; {frames} frames, first after {:?} ms, loudest {loudest}",
                up - down,
                first.map(|first| first - down)
            );
            match out.focus() {
                Ok(at) => {
                    println!("cursor: {} in {} ({at:?})", at.app_name, at.id);
                    let started = senses::mac::now_ms();
                    let result = out.insert("hello ", &at);
                    println!("{result:?} in {} ms", senses::mac::now_ms() - started);
                }
                Err(error) => println!("cursor: {error}"),
            }
        }
    });
    run_app()
}

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("This needs a Mac.");
}

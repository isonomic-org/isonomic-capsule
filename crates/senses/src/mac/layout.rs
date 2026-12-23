// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which key types "v" on the person's keyboard. Command V is a letter, not
//! a place: on some layouts it is another key.

use std::ffi::c_void;
use std::sync::mpsc::channel;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_core_foundation::{CFData, CFRetained, CFString, CFType};

/// Where "v" is on most keyboards.
const USUAL: u16 = 9;
/// How long to wait for a busy main thread before taking the last answer.
const ANSWER_WITHIN: Duration = Duration::from_millis(200);

/// The key pressed, not yet released.
const KEY_DOWN: u16 = 0;
/// The Command key, as the layout tables want it.
const COMMAND: u32 = 1;
/// Give letters at once, with no waiting accents.
const NO_DEAD_KEYS: u32 = 1;

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    static kTISPropertyUnicodeKeyLayoutData: &'static CFString;
    fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> *mut CFType;
    fn TISGetInputSourceProperty(source: *const CFType, key: &CFString) -> *const CFData;
    fn LMGetKbdType() -> u8;
}

#[link(name = "CoreServices", kind = "framework")]
extern "C" {
    fn UCKeyTranslate(
        layout: *const c_void,
        key: u16,
        action: u16,
        modifiers: u32,
        keyboard: u32,
        options: u32,
        dead_keys: *mut u32,
        most: usize,
        length: *mut usize,
        letters: *mut u16,
    ) -> i32;
}

/// The key that types "v" with Command held, now. If the main thread is too
/// busy to say, the last key found; never a guess, which could be any other
/// command.
pub fn paste_key() -> Option<u16> {
    static LAST: Mutex<Option<u16>> = Mutex::new(None);
    // The system answers this on the main thread only.
    let found = if MainThreadMarker::new().is_some() {
        find()
    } else {
        let (answer, answered) = channel();
        DispatchQueue::main().exec_async(move || {
            let _ = answer.send(find());
        });
        match answered.recv_timeout(ANSWER_WITHIN) {
            Ok(found) => found,
            Err(_) => return *LAST.lock().unwrap_or_else(PoisonError::into_inner),
        }
    };
    *LAST.lock().unwrap_or_else(PoisonError::into_inner) = found;
    found
}

fn find() -> Option<u16> {
    // SAFETY: on the main thread. The input source is ours to release, and
    // its layout data lives as long as it; each pointer given lives until its
    // call returns.
    unsafe {
        let source = TISCopyCurrentASCIICapableKeyboardLayoutInputSource();
        let source = CFRetained::from_raw(std::ptr::NonNull::new(source)?);
        let data = TISGetInputSourceProperty(&*source, kTISPropertyUnicodeKeyLayoutData);
        let layout = data.as_ref()?.byte_ptr().cast::<c_void>();
        let keyboard = u32::from(LMGetKbdType());
        let types_v = |key: &u16| {
            let (mut dead, mut length, mut letters) = (0, 0, [0u16; 4]);
            let result = UCKeyTranslate(
                layout,
                *key,
                KEY_DOWN,
                COMMAND,
                keyboard,
                NO_DEAD_KEYS,
                &mut dead,
                letters.len(),
                &mut length,
                letters.as_mut_ptr(),
            );
            result == 0 && length == 1 && matches!(letters[0], 0x56 | 0x76)
        };
        std::iter::once(USUAL).chain(0..128).find(types_v)
    }
}

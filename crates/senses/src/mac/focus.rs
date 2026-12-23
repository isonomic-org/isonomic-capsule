// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ptr::NonNull;
use std::sync::{Mutex, PoisonError};

use objc2::rc::Retained;
use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_application_services::{AXError, AXUIElement};
use objc2_core_foundation::{CFRetained, CFString, CFType};

use crate::{Focus, SenseError};

/// How long an app may take to answer one question about itself, in seconds.
const ANSWER_WITHIN: f32 = 0.25;
/// How many windows and fields to remember.
const REMEMBERED: usize = 16;

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    /// Whether some app is taking keys as for a password.
    fn IsSecureEventInputEnabled() -> u8;
}

/// Finds the place of the cursor through the system's accessibility
/// interface. Without that permission it still knows the app in front.
pub struct Places {
    seen: Mutex<Seen>,
}

/// Windows and fields already met, each with a number of its own. The system
/// has no lasting name for them, but can tell whether two are the same.
#[derive(Default)]
struct Seen {
    elements: Vec<(Element, u64)>,
    last: u64,
}

struct Element(CFRetained<AXUIElement>);

// SAFETY: an element is an immutable reference to something in another
// process. It is counted atomically, and any thread may compare or ask it.
unsafe impl Send for Element {}

impl Places {
    pub fn new() -> Self {
        // SAFETY: the timeout of the system-wide element holds for every
        // element of this process.
        unsafe {
            AXUIElement::new_system_wide().set_messaging_timeout(ANSWER_WITHIN);
        }
        Self {
            seen: Mutex::default(),
        }
    }

    pub fn focus(&self) -> Result<Focus, SenseError> {
        let app = app_in_front().ok_or(SenseError::NoFocus)?;
        let pid = app.processIdentifier();
        // SAFETY: any process number is allowed; a wrong one gives errors.
        let element = unsafe { AXUIElement::new_application(pid) };
        let window = child(&element, "AXFocusedWindow");
        let field = child(&element, "AXFocusedUIElement");
        let unanswered = window.is_err() || field.is_err();
        let (window, field) = (window.ok().flatten(), field.ok().flatten());

        let ask = |name| field.as_deref().map(|field| text(field, name));
        let role = ask("AXRole").and_then(Result::ok).flatten();
        let subrole = ask("AXSubrole");
        // A text field that answered is taken at its word. Anything else may
        // hold a password field it does not name, so go by whether any app
        // takes keys as for a password.
        let answered = matches!(subrole, Some(Ok(_)))
            && matches!(
                role.as_deref(),
                Some("AXTextField" | "AXTextArea" | "AXComboBox")
            );
        let subrole = subrole.and_then(Result::ok).flatten();
        let secure = subrole.as_deref() == Some("AXSecureTextField")
            // SAFETY: takes nothing and only reads.
            || (!answered && unsafe { IsSecureEventInputEnabled() != 0 });

        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        // 0 where the app has none. With neither, or when it did not answer,
        // two places could not be told apart, so there is no place.
        let id = if unanswered || (window.is_none() && field.is_none()) {
            String::new()
        } else {
            let window = window.map_or(0, |window| seen.number(window));
            let field = field.map_or(0, |field| seen.number(field));
            format!("{pid}/{window}/{field}")
        };
        Ok(Focus {
            app_id: app
                .bundleIdentifier()
                .map(|id| id.to_string())
                .unwrap_or_default(),
            app_name: app
                .localizedName()
                .map(|name| name.to_string())
                .unwrap_or_default(),
            field: subrole.or(role),
            secure,
            id,
        })
    }
}

/// The process in a [`Focus::id`].
pub fn pid_of(focus: &Focus) -> Option<i32> {
    focus.id.split('/').next()?.parse().ok()
}

impl Seen {
    fn number(&mut self, element: CFRetained<AXUIElement>) -> u64 {
        if let Some(at) = self.elements.iter().position(|(known, _)| {
            let (known, new): (&CFType, &CFType) = (&known.0, &element);
            known == new
        }) {
            // To the end: the ones not met for longest go first.
            let known = self.elements.remove(at);
            let number = known.1;
            self.elements.push(known);
            return number;
        }
        if self.elements.len() == REMEMBERED {
            self.elements.remove(0);
        }
        self.last += 1;
        self.elements.push((Element(element), self.last));
        self.last
    }
}

/// The app that has the keyboard. The accessibility interface also knows of
/// panels that take the keyboard while another app stays in front.
fn app_in_front() -> Option<Retained<NSRunningApplication>> {
    // SAFETY: takes nothing.
    let system = unsafe { AXUIElement::new_system_wide() };
    child(&system, "AXFocusedApplication")
        .ok()
        .flatten()
        .and_then(|app| {
            let mut pid = 0;
            // SAFETY: `pid` lives until the call returns.
            let result = unsafe { app.pid(NonNull::from(&mut pid)) };
            (result == AXError::Success).then_some(pid)
        })
        .and_then(NSRunningApplication::runningApplicationWithProcessIdentifier)
        .or_else(|| NSWorkspace::sharedWorkspace().frontmostApplication())
}

fn child(
    element: &AXUIElement,
    name: &'static str,
) -> Result<Option<CFRetained<AXUIElement>>, AXError> {
    Ok(attribute(element, name)?.and_then(|value| value.downcast().ok()))
}

fn text(element: &AXUIElement, name: &'static str) -> Result<Option<String>, AXError> {
    let value = attribute(element, name)?;
    Ok(value
        .and_then(|value| value.downcast::<CFString>().ok())
        .map(|value| value.to_string()))
}

/// What `element` says about itself: nothing if it has no such attribute, an
/// error if it could not be asked.
fn attribute(
    element: &AXUIElement,
    name: &'static str,
) -> Result<Option<CFRetained<CFType>>, AXError> {
    let mut value: *const CFType = std::ptr::null();
    // SAFETY: `value` lives until the call returns. On success it holds an
    // object that is now ours to release, or nothing.
    unsafe {
        let name = CFString::from_static_str(name);
        let result = element.copy_attribute_value(&name, NonNull::from(&mut value));
        match result {
            AXError::Success => {
                Ok(NonNull::new(value.cast_mut()).map(|value| CFRetained::from_raw(value)))
            }
            AXError::NoValue | AXError::AttributeUnsupported | AXError::NotImplemented => Ok(None),
            error => Err(error),
        }
    }
}

// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::sel;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardAccessBehavior, NSPasteboardContentsOptions, NSPasteboardItem,
    NSPasteboardTypeString, NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSData, NSString};

use crate::{Put, SenseError};

/// What clipboard managers look for to skip text that is only passing
/// through, or that is private.
const MARKERS: [&str; 2] = [
    "org.nspasteboard.TransientType",
    "org.nspasteboard.ConcealedType",
];

/// Everything on a clipboard: for each item, each form it is offered in.
pub struct Saved(Vec<Vec<(String, Vec<u8>)>>);

/// The clipboard. The tests use one of their own, not the person's.
pub struct Clipboard {
    /// `None` is the person's clipboard.
    name: Option<String>,
}

impl Clipboard {
    pub fn general() -> Self {
        Self { name: None }
    }

    fn board(&self) -> Retained<NSPasteboard> {
        match &self.name {
            None => NSPasteboard::generalPasteboard(),
            Some(name) => NSPasteboard::pasteboardWithName(&NSString::from_str(name)),
        }
    }

    pub fn change_count(&self) -> i64 {
        autoreleasepool(|_| self.board().changeCount() as i64)
    }

    pub fn save(&self) -> Result<Saved, SenseError> {
        autoreleasepool(|_| {
            let board = self.board();
            // Older systems have no such setting, and let everyone read.
            if board.respondsToSelector(sel!(accessBehavior))
                && board.accessBehavior() == NSPasteboardAccessBehavior::AlwaysDeny
            {
                return Err(SenseError::ClipboardNotAllowed);
            }
            let Some(items) = board.pasteboardItems() else {
                return Err(SenseError::ClipboardNotAllowed);
            };
            let mut saved = Vec::new();
            for item in &items {
                let forms: Vec<_> = item
                    .types()
                    .iter()
                    // A form with no data is a promise (a file still to be
                    // made, say) that only its own app can keep.
                    .filter_map(|form| Some((form.to_string(), item.dataForType(&form)?.to_vec())))
                    .collect();
                if !forms.is_empty() {
                    saved.push(forms);
                }
            }
            // Something is there, and none of it could be read.
            if saved.is_empty() && !items.is_empty() {
                return Err(SenseError::ClipboardNotAllowed);
            }
            Ok(Saved(saved))
        })
    }

    pub fn put(&self, text: &str, how: Put) -> (i64, Result<(), SenseError>) {
        autoreleasepool(|_| {
            let item = NSPasteboardItem::new();
            // SAFETY: a constant of the framework.
            let plain = unsafe { NSPasteboardTypeString };
            let mut whole = item.setString_forType(&NSString::from_str(text), plain);
            if how == Put::Passing {
                for marker in MARKERS {
                    let marker = NSString::from_str(marker);
                    whole &= item.setString_forType(&NSString::new(), &marker);
                }
            }
            let board = self.board();
            let ours = match how {
                Put::Passing => board
                    .prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly),
                Put::Kept => board.clearContents(),
            };
            let result = if whole && write(&board, vec![item]) {
                Ok(())
            } else {
                Err(SenseError::TypingFailed(
                    "the clipboard took no text".into(),
                ))
            };
            (ours as i64, result)
        })
    }

    /// Kept on this computer: what was there may have been, and nobody can
    /// tell any more.
    pub fn restore(&self, saved: &Saved) {
        autoreleasepool(|_| {
            let items = saved
                .0
                .iter()
                .map(|forms| {
                    let item = NSPasteboardItem::new();
                    for (form, data) in forms {
                        item.setData_forType(&NSData::with_bytes(data), &NSString::from_str(form));
                    }
                    item
                })
                .collect();
            let board = self.board();
            board.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
            write(&board, items);
        });
    }
}

fn write(board: &NSPasteboard, items: Vec<Retained<NSPasteboardItem>>) -> bool {
    if items.is_empty() {
        return true;
    }
    let items: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = items
        .into_iter()
        .map(ProtocolObject::from_retained)
        .collect();
    board.writeObjects(&NSArray::from_retained_slice(&items))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clipboard of the test's own, given back to the system at the end.
    struct Own(Clipboard);

    impl Own {
        fn new() -> Self {
            let name = NSPasteboard::pasteboardWithUniqueName().name().to_string();
            Self(Clipboard { name: Some(name) })
        }
    }

    impl Drop for Own {
        fn drop(&mut self) {
            self.0.board().clearContents();
        }
    }

    fn form(name: &str, data: &[u8]) -> (String, Vec<u8>) {
        (name.into(), data.to_vec())
    }

    #[test]
    fn every_item_and_form_comes_back() {
        let own = Own::new();
        let clipboard = &own.0;
        let before = vec![
            vec![
                form("public.utf8-plain-text", "مرحبا 👋".as_bytes()),
                form("com.isonomic.test", &[0, 1, 2, 255]),
            ],
            vec![form("public.utf8-plain-text", b"second")],
        ];
        clipboard.restore(&Saved(before.clone()));
        let saved = clipboard.save().unwrap();
        let (ours, put) = clipboard.put("dictated", Put::Passing);
        put.unwrap();
        assert_eq!(clipboard.change_count(), ours);
        clipboard.restore(&saved);
        assert_ne!(clipboard.change_count(), ours);
        let after = clipboard.save().unwrap().0;
        assert_eq!(after.len(), before.len());
        for (after, before) in after.iter().zip(&before) {
            for form in before {
                assert!(after.contains(form), "{} is missing", form.0);
            }
        }
    }

    #[test]
    fn passing_text_is_marked_and_kept_text_is_not() {
        let own = Own::new();
        let clipboard = &own.0;
        for (how, marked) in [(Put::Passing, true), (Put::Kept, false)] {
            clipboard.put("two\nlines", how).1.unwrap();
            let forms = clipboard.save().unwrap().0.remove(0);
            assert!(forms.contains(&form("public.utf8-plain-text", b"two\nlines")));
            for marker in MARKERS {
                let has = forms.iter().any(|(name, _)| name == marker);
                assert_eq!(has, marked, "{marker}");
            }
        }
    }

    #[test]
    fn an_empty_clipboard_comes_back_empty() {
        let own = Own::new();
        let clipboard = &own.0;
        clipboard.board().clearContents();
        let saved = clipboard.save().unwrap();
        clipboard.put("x", Put::Passing).1.unwrap();
        clipboard.restore(&saved);
        assert!(clipboard.save().unwrap().0.is_empty());
    }
}

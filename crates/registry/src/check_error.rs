// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Why a check of `registry.db` did not finish, and what a person can do.

use std::io::ErrorKind;
use std::path::PathBuf;

/// Why [`crate::check::check_or_set_aside`] did not finish.
#[derive(Debug)]
pub enum CheckError {
    /// `registry.db` could not be checked: busy, or not openable. Nothing
    /// was moved, and the engine may open it.
    NotChecked(std::io::Error),
    /// `registry.db` was checked and found damaged (`why`), but setting it
    /// aside into `folder` could not begin: no mark was written and nothing
    /// was moved. The registry must not be opened: it is known damaged.
    NotBegun {
        why: String,
        folder: PathBuf,
        error: std::io::Error,
    },
    /// A set-aside as `copy` began and did not finish; its mark is still
    /// there. The registry must not be opened until a later start finishes
    /// it.
    Unfinished {
        copy: PathBuf,
        error: std::io::Error,
    },
}

impl CheckError {
    /// What stays the same each time this failure happens again: the case,
    /// the folder and the error's kind and text, with every set-aside stamp
    /// and copy number taken out. A start that stops on the same failure a
    /// second later has the same key, whatever its message says.
    pub fn key(&self) -> String {
        match self {
            // The kind only: the text of an error opening or reading the
            // registry may carry a moving detail (a page, a count), and
            // the kind is what a person would act on.
            Self::NotChecked(e) => format!("not checked ({:?})", e.kind()),
            Self::NotBegun { why, folder, error } => format!(
                "not begun: {why} in {} ({:?}): {}",
                folder.display(),
                error.kind(),
                unstamped(&error.to_string())
            ),
            Self::Unfinished { copy, error } => format!(
                "unfinished: {} ({:?}): {}",
                unstamped(&copy.display().to_string()),
                error.kind(),
                unstamped(&error.to_string())
            ),
        }
    }

    /// What a person can do about it, for a set-aside that did not begin
    /// or did not finish.
    pub fn next_step(&self) -> Option<String> {
        let (folder, error, copy) = match self {
            Self::NotChecked(_) => return None,
            Self::NotBegun { folder, error, .. } => (folder.as_path(), error, None),
            Self::Unfinished { copy, error } => (copy.parent().unwrap_or(copy), error, Some(copy)),
        };
        let does = match copy {
            Some(_) => "finishes",
            None => "sets",
        };
        if error.kind() == ErrorKind::StorageFull {
            return Some(format!(
                "The disk is full: free some space on it, and the next start {does} \
                 the registry aside in {}.",
                folder.display()
            ));
        }
        let mut text = format!(
            "If this happens again, check the permissions and free space of {}",
            folder.display()
        );
        if let Some(copy) = copy {
            text.push_str(&format!(", or move {}* out of the way", copy.display()));
        }
        text.push('.');
        Some(text)
    }
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotChecked(e) => write!(f, "the registry could not be checked: {e}"),
            Self::NotBegun { why, error, .. } => write!(
                f,
                "the registry is damaged ({why}) but setting it aside could not begin: {error}"
            ),
            Self::Unfinished { copy, error } => write!(
                f,
                "setting the registry aside as {} did not finish: {error}",
                copy.display()
            ),
        }
    }
}

impl std::error::Error for CheckError {}

/// `error`, saying what was being done when it happened; its kind is kept.
pub(crate) fn doing(what: impl std::fmt::Display, error: std::io::Error) -> std::io::Error {
    std::io::Error::new(error.kind(), format!("{what}: {error}"))
}

/// `text` with each stamp (`20261208T120000Z`), and the copy number a
/// second set-aside in the same second adds after one (`-1`), replaced by
/// `<stamp>`.
fn unstamped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if is_stamp(rest.as_bytes()) {
            out.push_str("<stamp>");
            rest = &rest[STAMP_LEN..];
            let digits = rest
                .strip_prefix('-')
                .map(|r| r.bytes().take_while(u8::is_ascii_digit).count())
                .unwrap_or(0);
            if digits > 0 {
                rest = &rest[1 + digits..];
            }
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// `yyyymmddThhmmssZ`, as `check::stamp` writes it.
const STAMP_LEN: usize = 16;

fn is_stamp(b: &[u8]) -> bool {
    b.len() >= STAMP_LEN
        && b[..8].iter().all(u8::is_ascii_digit)
        && b[8] == b'T'
        && b[9..15].iter().all(u8::is_ascii_digit)
        && b[15] == b'Z'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_has_no_stamp_or_copy_number_and_keeps_the_case_folder_and_kind() {
        let denied = |text: String| std::io::Error::new(ErrorKind::PermissionDenied, text);
        let not_begun = |stamp: &str| CheckError::NotBegun {
            why: "file is not a database".into(),
            folder: "/c/unreadable".into(),
            error: denied(format!(
                "writing /c/unreadable/registry-{stamp}.db.salvaging: denied"
            )),
        };
        let key = not_begun("20261208T120000Z").key();
        assert_eq!(key, not_begun("20261208T120001Z").key());
        assert_eq!(
            key,
            "not begun: file is not a database in /c/unreadable (PermissionDenied): \
             writing /c/unreadable/registry-<stamp>.db.salvaging: denied"
        );
        let no_name = |stamp: &str| CheckError::NotBegun {
            why: "file is not a database".into(),
            folder: "/c/unreadable".into(),
            error: std::io::Error::other(format!(
                "no free name in /c/unreadable for a registry set aside at {stamp}"
            )),
        };
        assert_eq!(
            no_name("20261208T120000Z").key(),
            no_name("20261209T000000Z").key()
        );
        assert_ne!(no_name("20261208T120000Z").key(), key, "another step");
        let unfinished = |copy: &str| CheckError::Unfinished {
            copy: format!("/c/unreadable/registry-{copy}.db").into(),
            error: denied(format!(
                "moving /c/registry.db to /c/unreadable/registry-{copy}.db: denied"
            )),
        };
        let key = unfinished("20261208T120000Z").key();
        assert_eq!(key, unfinished("20261208T120005Z-3").key());
        assert!(!key.contains("2026"), "{key}");
        let full = CheckError::Unfinished {
            copy: "/c/unreadable/registry-20261208T120000Z.db".into(),
            error: std::io::Error::new(
                ErrorKind::StorageFull,
                "moving /c/registry.db to \
                /c/unreadable/registry-20261208T120000Z.db: denied",
            ),
        };
        assert_ne!(full.key(), key, "another kind");
        assert_eq!(
            unstamped("registry-x-1.db at 2026 é"),
            "registry-x-1.db at 2026 é"
        );
    }
}

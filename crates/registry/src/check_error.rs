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

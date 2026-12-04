// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Projects, their files and memory notes, and the limits every change is
//! checked against (`docs/plans/projects.md`).

use harness_core::AppId;
use serde::{Deserialize, Serialize};

/// The longest project name, in characters, once trimmed.
pub const MAX_NAME_CHARS: usize = 120;
/// The longest instructions, in bytes.
pub const MAX_INSTRUCTIONS_BYTES: usize = 16 * 1024;
/// The largest file, in bytes of text.
pub const MAX_FILE_BYTES: usize = 64 * 1024;
/// The most files in one project.
pub const MAX_FILES: usize = 32;
/// The longest file name, in characters.
pub const MAX_FILE_NAME_CHARS: usize = 200;
/// The longest memory key, in characters.
pub const MAX_KEY_CHARS: usize = 64;
/// The longest memory note, in bytes.
pub const MAX_NOTE_BYTES: usize = 2 * 1024;
/// The most notes in one project's memory.
pub const MAX_NOTES: usize = 64;

/// What a change was refused for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectError {
    /// A field outside its limits (`bad_request`).
    Invalid(String),
    /// Over a size or count limit (`too_large`).
    TooLarge(String),
    /// No such project, file or note in the caller's scope (`not_found`).
    NotFound(String),
    /// The database failed (`internal`).
    Store(String),
}

impl std::fmt::Display for ProjectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(m) | Self::TooLarge(m) | Self::NotFound(m) | Self::Store(m) => {
                f.write_str(m)
            }
        }
    }
}

impl std::error::Error for ProjectError {}

impl From<rusqlite::Error> for ProjectError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Store(e.to_string())
    }
}

/// A project as stored and listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    /// `project-<n>`; also the id of its preset.
    pub id: String,
    pub app: AppId,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instructions: String,
    /// Up by one on every change to the project, its files or its memory;
    /// the version of its preset.
    pub revision: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
    /// Unix seconds.
    pub created_at: i64,
    pub updated_at: i64,
}

/// A file as listed: everything but its text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSummary {
    pub name: String,
    pub bytes: u64,
    pub added_at: i64,
}

/// A file with its text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectFile {
    pub name: String,
    pub text: String,
    pub added_at: i64,
}

/// Who wrote a memory note last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Author {
    Person,
    Model,
}

impl Author {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Model => "model",
        }
    }

    pub(crate) fn parse(text: &str) -> Self {
        match text {
            "model" => Self::Model,
            _ => Self::Person,
        }
    }
}

/// One memory note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryNote {
    pub key: String,
    pub text: String,
    pub by: Author,
    pub updated_at: i64,
}

/// A project with its files and memory, for its preset and `projects.get`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detail {
    pub project: Project,
    pub files: Vec<ProjectFile>,
    pub memory: Vec<MemoryNote>,
}

fn invalid(m: impl Into<String>) -> ProjectError {
    ProjectError::Invalid(m.into())
}

fn too_large(m: impl Into<String>) -> ProjectError {
    ProjectError::TooLarge(m.into())
}

/// A project name, trimmed.
pub fn name(text: &str) -> Result<String, ProjectError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(invalid("the project name is blank"));
    }
    if text.chars().count() > MAX_NAME_CHARS {
        return Err(invalid("the project name is too long"));
    }
    if text.chars().any(char::is_control) {
        return Err(invalid("the project name holds a control character"));
    }
    Ok(text.to_string())
}

/// Instructions, trimmed at the end.
pub fn instructions(text: &str) -> Result<String, ProjectError> {
    let text = text.trim_end();
    if text.len() > MAX_INSTRUCTIONS_BYTES {
        return Err(too_large("the instructions are over 16 KiB"));
    }
    Ok(text.to_string())
}

/// A file name: one line, no path separators.
pub fn file_name(text: &str) -> Result<String, ProjectError> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > MAX_FILE_NAME_CHARS {
        return Err(invalid("a file name is 1 to 200 characters"));
    }
    if text
        .chars()
        .any(|c| c.is_control() || c == '/' || c == '\\')
    {
        return Err(invalid(
            "a file name holds no control character or separator",
        ));
    }
    Ok(text.to_string())
}

/// A file's text.
pub fn file_text(text: &str) -> Result<(), ProjectError> {
    if text.len() > MAX_FILE_BYTES {
        return Err(too_large("a file is at most 64 KiB of text"));
    }
    Ok(())
}

/// A memory key: lowercase letters, digits, `_` and `-`.
pub fn key(text: &str) -> Result<String, ProjectError> {
    let text = text.trim();
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-';
    if text.is_empty() || text.len() > MAX_KEY_CHARS || !text.chars().all(allowed) {
        return Err(invalid(
            "a memory key is 1 to 64 of lowercase letters, digits, _ and -",
        ));
    }
    Ok(text.to_string())
}

/// A memory note's text, trimmed.
pub fn note(text: &str) -> Result<String, ProjectError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(invalid("a memory note is blank"));
    }
    if text.len() > MAX_NOTE_BYTES {
        return Err(too_large("a memory note is at most 2 KiB"));
    }
    Ok(text.to_string())
}

/// Whether `id` has the shape of a project id, so a session's preset can
/// be told apart from the built-ins and the app's own presets.
pub fn is_project_id(id: &str) -> bool {
    id.strip_prefix("project-")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_hold() {
        assert_eq!(name("  Trip  ").unwrap(), "Trip");
        assert!(name(" ").is_err());
        assert!(name(&"x".repeat(121)).is_err());
        assert!(name("a\nb").is_err());
        assert!(matches!(
            instructions(&"x".repeat(MAX_INSTRUCTIONS_BYTES + 1)),
            Err(ProjectError::TooLarge(_))
        ));
        assert!(file_name("notes/a.txt").is_err());
        assert_eq!(file_name(" plan.md ").unwrap(), "plan.md");
        assert!(file_text(&"x".repeat(MAX_FILE_BYTES + 1)).is_err());
        assert_eq!(key("diet").unwrap(), "diet");
        assert!(key("Diet").is_err());
        assert!(key("a b").is_err());
        assert!(note("  ").is_err());
        assert!(note(&"x".repeat(MAX_NOTE_BYTES + 1)).is_err());
    }

    #[test]
    fn project_ids_are_told_apart() {
        assert!(is_project_id("project-12"));
        assert!(!is_project_id("project-"));
        assert!(!is_project_id("project-1a"));
        assert!(!is_project_id("chat"));
    }
}

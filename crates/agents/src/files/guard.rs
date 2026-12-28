// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The protected places, for changes: the harness's list
//! (`harness_toolkit::files::protect`), so the two never differ.
//! Version-control metadata and settings and key folders at any depth,
//! and the instruction file, the shell's start-up files and the connector
//! list wherever they are. A name is compared in every spelling a file
//! system may treat as the same: without case, all of Unicode, and with
//! the letters that fold to plain ones (a long s, a dotless i, a Kelvin
//! sign) folded. What was opened is compared too: a name that reaches the
//! same file as one of the protected names beside it is protected,
//! whatever its spelling.

use std::io;

use cap_std::fs::Dir;
use harness_toolkit::files::protect;

use super::sys::{id_at, Id};
use super::walk::open_dir;

/// Folders protected at any depth: version-control metadata, settings
/// and keys.
fn folders() -> impl Iterator<Item = &'static str> {
    protect::VCS.iter().chain(protect::SETTINGS).copied()
}

/// Files protected wherever they are.
fn files() -> impl Iterator<Item = &'static str> {
    protect::FILES.iter().copied()
}

/// The most entries a folder that is moved or trashed may hold, for the
/// check that it holds no protected place.
pub const MAX_HELD: usize = 100_000;

/// `name` as a file system without case may compare it.
pub fn fold(name: &str) -> String {
    name.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            '\u{17F}' => 's',
            '\u{131}' => 'i',
            '\u{212A}' => 'k',
            '\u{212B}' => 'å',
            c => c,
        })
        .collect()
}

fn spelled<'a>(name: &str, mut names: impl Iterator<Item = &'a str>) -> bool {
    let folded = fold(name);
    names.any(|p| fold(p) == folded)
}

/// Whether `name` is spelled as a protected folder.
fn folder_named(name: &str) -> bool {
    spelled(name, folders())
}

/// Whether `name` is spelled as a protected name.
pub fn named(name: &str) -> bool {
    folder_named(name) || spelled(name, files())
}

/// Whether `path` is protected by its spelling: a protected folder at any
/// step, or a protected file as its last.
pub fn path_named(path: &str) -> bool {
    let mut steps = path.split('/').filter(|s| !s.is_empty()).peekable();
    while let Some(step) = steps.next() {
        if folder_named(step) || (steps.peek().is_none() && spelled(step, files())) {
            return true;
        }
    }
    false
}

/// Whether `opened`, found in `dir`, is a protected place beside it under
/// another name: an entry beside it spelled as a protected name, in any
/// spelling, that is the same file.
pub fn same_as_protected(dir: &Dir, opened: &Id) -> bool {
    let Ok(entries) = dir.entries() else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = super::walk::shown(&entry.file_name());
        named(&name) && matches!(id_at(dir, &name), Ok(Some(id)) if id.same(opened))
    })
}

/// Why a folder may not be moved or trashed.
pub enum Held {
    /// It holds a protected place.
    Protected,
    /// It holds more than [`MAX_HELD`] entries.
    TooMany,
}

/// Whether the folder `dir` holds a protected place, at any depth. Links
/// are not followed: a link is only a name here.
pub fn holds_protected(dir: &Dir) -> Result<(), Held> {
    let mut todo = vec![dir.try_clone().map_err(|_| Held::TooMany)?];
    let mut seen = 0usize;
    while let Some(here) = todo.pop() {
        let entries = here.entries().map_err(|_| Held::TooMany)?;
        for entry in entries {
            let entry = entry.map_err(|_| Held::TooMany)?;
            seen += 1;
            if seen > MAX_HELD {
                return Err(Held::TooMany);
            }
            let name = super::walk::shown(&entry.file_name());
            if named(&name) {
                return Err(Held::Protected);
            }
            let kind = entry.file_type().map_err(|_| Held::TooMany)?;
            if kind.is_dir() {
                match open_dir(&here, &name) {
                    Ok(sub) => todo.push(sub),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(_) => return Err(Held::TooMany),
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spelling_is_protected() {
        for name in [
            "AGENTS.md",
            "agents.md",
            "Agents.MD",
            "AGENTS.OVERRIDE.MD",
            "AGENT\u{17F}.md",
            "agents.override.md",
            ".git",
            ".GIT",
            ".G\u{131}t",
            ".Hg",
            ".SVN",
            ".jJ",
            ".Bzr",
            ".ssh",
            ".VSCode",
            ".bashrc",
            ".ZSHRC",
            "Connectors.json",
        ] {
            assert!(named(name), "{name}");
        }
        for name in [
            "AGENTS.mdx",
            "AGENTS",
            "agents.md.bak",
            "gitignore",
            ".gitignore",
        ] {
            assert!(!named(name), "{name}");
        }
        assert!(path_named("a/b/.Git/x"));
        assert!(path_named("sub/agents.md"));
        assert!(!path_named("sub/agents/x.md"));
        assert!(!path_named("AGENTS.md/x.md"));
        assert!(path_named("a/.idea/workspace.xml"));
        assert!(path_named("home/.profile"));
        assert!(!path_named(".profile/x.md"));
    }

    /// Everything the harness protects is protected here too.
    #[test]
    fn the_harness_names_are_all_here() {
        use harness_core::AppId;
        use harness_toolkit::files::Place;
        for name in folders().chain(files()) {
            let at = Place {
                app: AppId::from("a"),
                folder: "f".into(),
                label: "F".into(),
                read_only: false,
                path: name.to_owned(),
            };
            assert!(at.protected(), "{name}");
        }
    }
}

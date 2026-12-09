// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Step-by-step resolving inside a linked folder. A path is walked one
//! name at a time from the folder's own handle: each step is opened
//! relative to the folder before it, without following a link, and the
//! next step is taken from that handle. So the walk never looks a path up
//! as a whole, and a step swapped for a link after it was looked at is
//! refused by the open itself, not by an earlier look.
//!
//! A link on the way is read, never followed by the system: its target is
//! walked again from where the link stands (or from the folder's root, for
//! a full path that names a place inside the folder). A target that steps
//! above the folder's root, or a full path outside it, leads out and is
//! refused. Full paths are compared by whole names, so a folder `/a/b`
//! never covers `/a/bc`.
//!
//! What was opened is checked for version-control metadata twice: by the
//! names walked (the harness's `Place::in_vcs`, without case) and by what
//! the step opened, against the metadata folders beside it, which also
//! covers spellings a file system treats as the same name.

use std::collections::VecDeque;
use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

use cap_std::fs::Dir;
use harness_core::kits::files_errors as code;
use harness_toolkit::files::{FsError, FsResult, Place};

/// The most links one path may pass through.
pub const MAX_LINKS: usize = 40;
/// The most times one step is tried again when it changed under the walk.
pub const MAX_RETRIES: usize = 8;

/// Version-control metadata folders, by the names a step is compared to
/// by what it opened. Every one is `Place::in_vcs` (a test holds it).
pub const VCS_NAMES: &[&str] = &[".git", ".hg", ".svn", ".jj"];

/// Where a path led.
pub enum Spot {
    /// A folder, held open.
    Dir(Dir),
    /// A regular file, held open.
    File(File),
    /// Something that is neither (a device, a pipe, a socket).
    Other,
    /// Nothing is there.
    Missing,
}

/// The walk's result: where it led, and the path inside the folder it
/// really names (links resolved), `/`-separated. For a path that leads
/// to nothing, `real` names the first step that is missing and `rest` the
/// steps after it, not walked.
pub struct Walked {
    pub spot: Spot,
    pub real: String,
    pub rest: Vec<String>,
}

fn outside(at: &Place) -> FsError {
    FsError::new(
        code::OUTSIDE_FOLDER,
        format!("{} leads out of {}.", at.logical(), at.label),
    )
}

fn protected() -> FsError {
    FsError::new(
        code::PROTECTED,
        "Version-control metadata is not read or changed by these tools.",
    )
}

fn failed(at: &Place, e: &io::Error) -> FsError {
    FsError::new(
        code::NOT_FOUND,
        format!("{} could not be opened: {e}.", at.logical()),
    )
}

/// The names of a `/`-separated path, without empty steps. A `.` step,
/// and a `/` at the end, are kept as a step: what comes before must be a
/// folder, as the system has it.
fn steps(path: &str) -> Vec<String> {
    let mut out: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if path.ends_with('/') && !out.is_empty() {
        out.push(".".to_owned());
    }
    out
}

/// Open `name` in `dir` with `flags`, never following a final link.
fn open_at(dir: &Dir, name: &str, flags: libc::c_int) -> io::Result<File> {
    let name = CString::new(name).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NOCTTY;
    // SAFETY: `dir` is an open folder and `name` one name, NUL-terminated;
    // the descriptor returned is owned here alone.
    let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` was just opened and is not owned anywhere else.
    Ok(File::from(unsafe { OwnedFd::from_raw_fd(fd) }))
}

/// Open the folder `name` in `dir`, not through a link.
pub fn open_dir(dir: &Dir, name: &str) -> io::Result<Dir> {
    let file = open_at(dir, name, libc::O_RDONLY | libc::O_DIRECTORY)?;
    Ok(Dir::from_std_file(file))
}

/// Open the regular file `name` in `dir`, not through a link. The open
/// does not wait on a pipe; the file is kept only if it is regular.
pub fn open_file(dir: &Dir, name: &str) -> io::Result<Option<File>> {
    let file = open_at(dir, name, libc::O_RDONLY | libc::O_NONBLOCK)?;
    Ok(file.metadata()?.is_file().then_some(file))
}

/// Whether `opened`, found in `dir`, is one of the version-control
/// metadata folders beside it, whatever name reached it.
pub fn is_vcs(dir: &Dir, (dev, ino): (u64, u64)) -> bool {
    use cap_std::fs::MetadataExt as _;
    VCS_NAMES.iter().any(|name| {
        dir.symlink_metadata(name)
            .is_ok_and(|m| m.dev() == dev && m.ino() == ino)
    })
}

/// A folder handle's own device and file numbers.
pub fn dir_id(dir: &Dir) -> io::Result<(u64, u64)> {
    use cap_std::fs::MetadataExt as _;
    let m = dir.dir_metadata()?;
    Ok((m.dev(), m.ino()))
}

/// A link's target, as the steps to walk next: from where the link stands,
/// or (`true`) from the folder's root for a full path inside the folder.
/// A full path must name the folder's root by whole names first (`/a/b`
/// is no prefix of `/a/bc`); one that steps up on the way is refused.
fn target(root_path: &Path, link: &Path) -> Option<(bool, Vec<String>)> {
    let text = link.to_str()?;
    let parts = steps(text);
    if !text.starts_with('/') {
        return Some((false, parts));
    }
    let root: Vec<&str> = root_path
        .components()
        .filter_map(|c| match c {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect();
    let mut matched = 0;
    let mut rest = Vec::new();
    for part in parts {
        if matched < root.len() {
            match part.as_str() {
                "." => continue,
                name if name == root[matched] => matched += 1,
                _ => return None,
            }
        } else {
            rest.push(part);
        }
    }
    (matched == root.len()).then_some((true, rest))
}

fn is_swap(e: &io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::ELOOP) | Some(libc::ENOTDIR) | Some(libc::EMLINK)
    ) || e.kind() == io::ErrorKind::NotFound
}

/// Walk `at.path` from `root`, the folder linked at `root_path`.
/// `between` is called with each step's name after it was looked at and
/// before it is opened, and again after an open that found the step
/// changed (tests swap a step there).
pub fn walk(root: &Dir, root_path: &Path, at: &Place, between: &dyn Fn(&str)) -> FsResult<Walked> {
    let mut todo: VecDeque<String> = steps(&at.path).into();
    // The folders opened below the root, with the names that reached them.
    let mut stack: Vec<(String, Dir)> = Vec::new();
    let (mut links, mut retries) = (0, 0);
    let real = |stack: &[(String, Dir)], last: Option<&str>| {
        let mut names: Vec<&str> = stack.iter().map(|(n, _)| n.as_str()).collect();
        names.extend(last);
        names.join("/")
    };
    let done = |spot: Spot, real: String| -> FsResult<Walked> {
        let named = Place {
            path: real.clone(),
            ..at.clone()
        };
        if named.in_vcs() {
            return Err(protected());
        }
        Ok(Walked {
            spot,
            real,
            rest: Vec::new(),
        })
    };
    while let Some(name) = todo.pop_front() {
        // Only a folder's handle is ever on the stack.
        if name == "." {
            continue;
        }
        if name == ".." {
            if stack.pop().is_none() {
                return Err(outside(at));
            }
            continue;
        }
        // A metadata name is closed before anything is looked up, also
        // when the name is a link to a folder somewhere else.
        let named = Place {
            path: name.clone(),
            ..at.clone()
        };
        if named.in_vcs() {
            return Err(protected());
        }
        let here = stack.last().map_or(root, |(_, d)| d);
        let last = todo.is_empty();
        let meta = match here.symlink_metadata(&name) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let mut walked = done(Spot::Missing, real(&stack, Some(&name)))?;
                walked.rest = todo.into();
                return Ok(walked);
            }
            Err(e) => return Err(failed(at, &e)),
        };
        let kind = meta.file_type();
        between(&name);
        let again = |todo: &mut VecDeque<String>, retries: &mut usize, e: &io::Error| {
            between(&name);
            *retries += 1;
            if *retries > MAX_RETRIES || !is_swap(e) {
                return Err(failed(at, e));
            }
            todo.push_front(name.clone());
            Ok(())
        };
        if kind.is_symlink() {
            links += 1;
            if links > MAX_LINKS {
                return Err(outside(at));
            }
            let link = here.read_link_contents(&name).map_err(|e| failed(at, &e))?;
            if link.as_os_str().is_empty() {
                return Err(FsError::new(
                    code::NOT_FOUND,
                    format!("{} is a link to nothing.", real(&stack, Some(&name))),
                ));
            }
            let (from_root, next) = target(root_path, &link).ok_or_else(|| outside(at))?;
            if from_root {
                stack.clear();
            }
            for step in next.into_iter().rev() {
                todo.push_front(step);
            }
            continue;
        }
        if kind.is_dir() {
            match open_dir(here, &name) {
                Ok(dir) => {
                    let opened = dir_id(&dir).map_err(|e| failed(at, &e))?;
                    if is_vcs(here, opened) {
                        return Err(protected());
                    }
                    stack.push((name, dir));
                }
                Err(e) => again(&mut todo, &mut retries, &e)?,
            }
            continue;
        }
        if !last {
            return Err(FsError::new(
                code::NOT_FOUND,
                format!(
                    "{} in {} is a file, not a folder.",
                    real(&stack, Some(&name)),
                    at.label
                ),
            ));
        }
        if !kind.is_file() {
            return done(Spot::Other, real(&stack, Some(&name)));
        }
        match open_file(here, &name) {
            Ok(Some(file)) => {
                let opened = file.metadata().map_err(|e| failed(at, &e))?;
                if is_vcs(here, (opened.dev(), opened.ino())) {
                    return Err(protected());
                }
                return done(Spot::File(file), real(&stack, Some(&name)));
            }
            Ok(None) => return done(Spot::Other, real(&stack, Some(&name))),
            Err(e) => again(&mut todo, &mut retries, &e)?,
        }
    }
    let path = real(&stack, None);
    let dir = match stack.pop() {
        Some((_, dir)) => dir,
        None => root.try_clone().map_err(|e| failed(at, &e))?,
    };
    done(Spot::Dir(dir), path)
}

/// A name as text, for names that are not: their lossy form.
pub fn shown(name: &OsStr) -> String {
    String::from_utf8_lossy(name.as_bytes()).into_owned()
}

// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a local tool server reads besides the system's own folders: the
//! folder its program belongs to (a package, a project, an environment),
//! found from its command as named and as linked to and from the files
//! named on its command line; the files the system's name lookup reads
//! where a link takes them out of the system's folders; and, on Linux,
//! the system-wide entries of `/proc` (its own entry is opened by the
//! child itself, see `sandbox_linux`).

use std::path::{Path, PathBuf};

/// Files that mark the top of a program's own folder.
const MARKERS: &[&str] = &[
    "package.json",
    "deno.json",
    "pyproject.toml",
    "setup.py",
    "pyvenv.cfg",
    "Cargo.toml",
    "go.mod",
    "Gemfile",
    "composer.json",
];

/// Folders that mark an interpreter's own installation.
const INSTALLED: &[&str] = &["conda-meta"];

/// How many folders up from where it starts a program's folder is looked
/// for.
const UP: usize = 4;

/// The files the system's name lookup and clock read. On many systems
/// some are links into folders a server is not given (`/etc/resolv.conf`
/// into `/run`, for one); the file linked to is read then.
#[cfg(not(target_os = "macos"))]
pub(crate) const LOOKUP: &[&str] = &[
    "/etc/resolv.conf",
    "/etc/hosts",
    "/etc/nsswitch.conf",
    "/etc/host.conf",
    "/etc/gai.conf",
    "/etc/localtime",
];
#[cfg(target_os = "macos")]
pub(crate) const LOOKUP: &[&str] = &[];

/// The entries of `/proc` about the whole system, read by every server.
/// The rest of `/proc` (other processes' command lines and environments
/// among them) is closed to it.
#[cfg(target_os = "linux")]
pub(crate) const PROC: &[&str] = &[
    "/proc/cpuinfo",
    "/proc/meminfo",
    "/proc/stat",
    "/proc/loadavg",
    "/proc/uptime",
    "/proc/version",
    "/proc/filesystems",
    "/proc/sys",
];
#[cfg(not(target_os = "linux"))]
pub(crate) const PROC: &[&str] = &[];

/// Where people's home folders and their drives usually are. Neither one
/// of these nor a folder directly in one is ever given whole, whoever's
/// it is and whatever the engine's own `HOME` says.
const PEOPLE: &[&str] = &[
    "/home",
    "/home/users",
    "/var/home",
    "/export/home",
    "/Users",
    "/media",
    "/run/media",
    "/Volumes",
];

/// What is never given whole: the root, a top folder such as `/home` or
/// `/run`, anyone's home folder, and a folder above the person's.
#[derive(Clone, Debug, Default)]
pub(crate) struct Bounds {
    home: Option<PathBuf>,
}

impl Bounds {
    /// The engine's: the home folder it was started with, read here only
    /// to keep it out of what a server is given (never passed on).
    pub(crate) fn engine() -> Self {
        Self::with_home(std::env::var_os("HOME").map(PathBuf::from))
    }

    /// With `home` as the person's home folder. One that is not a full
    /// path, or is the root, says nothing: none is known then, and no
    /// folder two levels down is given either.
    pub(crate) fn with_home(home: Option<PathBuf>) -> Self {
        let home = home
            .filter(|h| h.is_absolute())
            .map(|h| std::fs::canonicalize(&h).unwrap_or(h))
            .filter(|h| h.parent().is_some());
        Self { home }
    }

    /// Whether `folder` may be given whole.
    pub(crate) fn grantable(&self, folder: &Path) -> bool {
        let depth = folder.components().count();
        if PEOPLE.iter().any(|p| folder == Path::new(p)) || self.is_home(folder) {
            return false;
        }
        match &self.home {
            Some(home) => depth > 2 && !home.starts_with(folder),
            None => depth > 3,
        }
    }

    /// Whether `folder` is the person's home folder, or looks like
    /// someone's.
    fn is_home(&self, folder: &Path) -> bool {
        self.home.as_deref() == Some(folder)
            || folder
                .parent()
                .is_some_and(|above| PEOPLE.iter().any(|p| above == Path::new(p)))
    }

    /// Whether `folder` is directly in a home folder (`~/.local`).
    fn top_of_home(&self, folder: &Path) -> bool {
        folder.parent().is_some_and(|above| self.is_home(above))
    }

    /// Whether `folder` is a hidden one directly in a home folder
    /// (`~/.ssh`, `~/.config`): where programs keep keys and settings.
    fn hidden_in_home(&self, folder: &Path) -> bool {
        self.top_of_home(folder)
            && folder
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with('.'))
    }
}

fn has_marker(folder: &Path) -> bool {
    MARKERS.iter().any(|m| folder.join(m).is_file())
}

/// The folder `start` (a folder) belongs to: the nearest one at most
/// [`UP`] folders up that holds one of [`MARKERS`] and may be given
/// whole; `start` itself otherwise.
pub(crate) fn program_folder(start: &Path, bounds: &Bounds) -> PathBuf {
    let mut at = Some(start);
    for _ in 0..=UP {
        let Some(folder) = at else { break };
        if !bounds.grantable(folder) {
            break;
        }
        if has_marker(folder) {
            return folder.to_path_buf();
        }
        at = folder.parent();
    }
    start.to_path_buf()
}

/// The file `command` names, as found (on the `PATH` of `env` when it has
/// no `/`) and with its links followed; `None` when there is none, or the
/// command is a relative path (the server starts in its own home, where
/// it is not).
pub(crate) fn found(command: &str, env: &[(String, String)]) -> Option<(PathBuf, PathBuf)> {
    let named = if command.contains('/') {
        Some(PathBuf::from(command)).filter(|c| c.is_absolute())
    } else {
        let path = &env.iter().find(|(name, _)| name == "PATH")?.1;
        std::env::split_paths(path)
            .filter(|folder| folder.is_absolute())
            .map(|folder| folder.join(command))
            .find(|candidate| candidate.is_file())
    }?;
    let resolved = std::fs::canonicalize(&named).ok()?;
    // The folder it was found in, its own links followed, but not the
    // command's: a program run through a link (an environment's `bin`)
    // belongs to the folder of the link.
    let folder = named.parent().and_then(|f| std::fs::canonicalize(f).ok());
    let named = match (folder, named.file_name()) {
        (Some(folder), Some(name)) => folder.join(name),
        _ => resolved.clone(),
    };
    Some((named, resolved))
}

/// What a server running `command` with `args` reads: the program folder
/// of its command, as found and as linked to, and of every file or folder
/// named by an absolute argument; and, when the command links into a
/// `bin` folder, the installation that folder is in (a managed
/// interpreter's own library beside it). Only folders `bounds` allows: of
/// a file whose folder it does not, or whose folder is a hidden one in a
/// home folder, the file alone.
pub(crate) fn programs(
    command: &str,
    args: &[String],
    env: &[(String, String)],
    bounds: &Bounds,
) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |folder: PathBuf| {
        if bounds.grantable(&folder) && !out.contains(&folder) {
            out.push(folder);
        }
    };
    let mut files: Vec<PathBuf> = Vec::new();
    let add = |folder: &Path, push: &mut dyn FnMut(PathBuf)| {
        push(folder.to_path_buf());
        push(program_folder(folder, bounds));
    };
    let mut add_file = |file: &Path, push: &mut dyn FnMut(PathBuf)| {
        let Some(folder) = file.parent() else { return };
        let settings = bounds.hidden_in_home(folder) && !has_marker(folder);
        if bounds.grantable(folder) && !settings {
            add(folder, push);
        } else if file.is_file() {
            files.push(file.to_path_buf());
        }
    };
    if let Some((named, resolved)) = found(command, env) {
        for file in [&named, &resolved] {
            add_file(file, &mut push);
        }
        let installed = resolved.parent().filter(|f| f.ends_with("bin"));
        if let Some(prefix) = installed.and_then(Path::parent) {
            // One right in the home folder may be `~/.local`, with far
            // more than a program in it: only when it says it is an
            // interpreter's own.
            if !bounds.top_of_home(prefix) || INSTALLED.iter().any(|m| prefix.join(m).is_dir()) {
                push(prefix.to_path_buf());
            }
        }
    }
    for arg in args.iter().map(Path::new).filter(|a| a.is_absolute()) {
        let Ok(named) = std::fs::canonicalize(arg) else {
            continue;
        };
        match named.is_dir() {
            true => add(&named, &mut push),
            false => add_file(&named, &mut push),
        }
    }
    for file in files {
        if !out.iter().any(|given| file.starts_with(given)) {
            out.push(file);
        }
    }
    out
}

/// Where the files `files` link to, when that is not beneath one of
/// `read`: the folder of each (a resolver writes its file anew, by
/// rename, when the network changes), or the file alone where its folder
/// may not be given whole.
pub(crate) fn linked_out(files: &[&str], read: &[PathBuf], bounds: &Bounds) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let targets = files
        .iter()
        .map(Path::new)
        .filter(|file| file.is_symlink())
        .filter_map(|file| std::fs::canonicalize(file).ok())
        .filter(|target| target.is_file() && !read.iter().any(|r| target.starts_with(r)));
    for target in targets {
        let grant = match target.parent() {
            Some(folder) if bounds.grantable(folder) => folder.to_path_buf(),
            _ => target,
        };
        if !out.contains(&grant) {
            out.push(grant);
        }
    }
    out
}

#[cfg(test)]
#[path = "sandbox_reads_tests.rs"]
mod tests;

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

/// Whether `folder` is deep enough to be given whole: never the root, a
/// top folder such as `/home`, or a person's home folder itself.
fn deep_enough(folder: &Path) -> bool {
    folder.components().count() > 3
}

/// The folder `start` (a folder) belongs to: the nearest one at most
/// [`UP`] folders up that holds one of [`MARKERS`], when that one is deep
/// enough; `start` itself otherwise.
pub(crate) fn program_folder(start: &Path) -> PathBuf {
    let mut at = Some(start);
    for _ in 0..=UP {
        let Some(folder) = at else { break };
        if !deep_enough(folder) {
            break;
        }
        if MARKERS.iter().any(|m| folder.join(m).is_file()) {
            return folder.to_path_buf();
        }
        at = folder.parent();
    }
    start.to_path_buf()
}

/// The file `command` names, as found (on the `PATH` of `env` when it has
/// no `/`) and with its links followed; `None` when there is none.
pub(crate) fn found(command: &str, env: &[(String, String)]) -> Option<(PathBuf, PathBuf)> {
    let named = if command.contains('/') {
        Some(PathBuf::from(command))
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

/// The folders a server running `command` with `args` reads: the program
/// folder of its command, as found and as linked to, and of every file
/// or folder named by an absolute argument.
pub(crate) fn programs(command: &str, args: &[String], env: &[(String, String)]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut add = |folder: &Path| {
        for f in [folder.to_path_buf(), program_folder(folder)] {
            if !out.contains(&f) {
                out.push(f);
            }
        }
    };
    if let Some((named, resolved)) = found(command, env) {
        for file in [named, resolved] {
            if let Some(folder) = file.parent() {
                add(folder);
            }
        }
    }
    for arg in args.iter().map(Path::new).filter(|a| a.is_absolute()) {
        let Ok(named) = std::fs::canonicalize(arg) else {
            continue;
        };
        match named.is_dir() {
            true => add(&named),
            false => {
                if let Some(folder) = named.parent() {
                    add(folder);
                }
            }
        }
    }
    out
}

/// The files `files` link to that are not beneath one of `read`.
pub(crate) fn linked_out(files: &[&str], read: &[PathBuf]) -> Vec<PathBuf> {
    files
        .iter()
        .map(Path::new)
        .filter(|file| file.is_symlink())
        .filter_map(|file| std::fs::canonicalize(file).ok())
        .filter(|target| target.is_file() && !read.iter().any(|r| target.starts_with(r)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("work");
        std::fs::create_dir_all(root.join("server/build")).unwrap();
        std::fs::create_dir_all(root.join("server/node_modules/dep")).unwrap();
        std::fs::write(root.join("server/package.json"), "{}").unwrap();
        std::fs::write(root.join("server/build/index.js"), "").unwrap();
        std::fs::create_dir_all(root.join("env/bin")).unwrap();
        std::fs::write(root.join("env/pyvenv.cfg"), "home = /usr/bin").unwrap();
        std::fs::create_dir_all(root.join("loose/a")).unwrap();
        (dir, root)
    }

    #[test]
    fn a_programs_folder_is_the_nearest_one_with_a_marker() {
        let (_dir, root) = tree();
        assert_eq!(
            program_folder(&root.join("server/build")),
            root.join("server")
        );
        assert_eq!(program_folder(&root.join("env/bin")), root.join("env"));
        // No marker near: the folder itself.
        assert_eq!(program_folder(&root.join("loose/a")), root.join("loose/a"));
    }

    #[test]
    fn a_marker_too_high_up_gives_nothing_more() {
        assert_eq!(program_folder(Path::new("/")), PathBuf::from("/"));
        assert!(!deep_enough(Path::new("/home/ana")));
        assert!(!deep_enough(Path::new("/Users/ana")));
        assert!(deep_enough(Path::new("/home/ana/server")));
    }

    #[cfg(unix)]
    #[test]
    fn an_environments_program_belongs_to_the_environment_not_to_its_link() {
        let (_dir, root) = tree();
        let python = root.join("loose/python3");
        std::fs::write(&python, "").unwrap();
        std::os::unix::fs::symlink(&python, root.join("env/bin/python")).unwrap();
        let command = root.join("env/bin/python").display().to_string();
        let script = root.join("server/build/index.js").display().to_string();
        let read = programs(&command, &[script], &[]);
        for wanted in ["env/bin", "env", "loose", "server/build", "server"] {
            assert!(read.contains(&root.join(wanted)), "{wanted} in {read:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_lookup_file_linked_out_of_the_system_folders_is_read_where_it_leads() {
        let (_dir, root) = tree();
        let etc = root.join("etc");
        let run = root.join("run");
        std::fs::create_dir_all(&etc).unwrap();
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join("stub-resolv.conf"), "nameserver 127.0.0.53").unwrap();
        std::fs::write(etc.join("hosts"), "").unwrap();
        std::os::unix::fs::symlink(run.join("stub-resolv.conf"), etc.join("resolv.conf")).unwrap();
        std::os::unix::fs::symlink(etc.join("hosts"), etc.join("hosts.link")).unwrap();
        let files = [
            etc.join("resolv.conf").display().to_string(),
            etc.join("hosts.link").display().to_string(),
            etc.join("missing").display().to_string(),
        ];
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        // A link that stays inside what is read adds nothing.
        assert_eq!(
            linked_out(&files, std::slice::from_ref(&etc)),
            vec![run.join("stub-resolv.conf")]
        );
    }
}

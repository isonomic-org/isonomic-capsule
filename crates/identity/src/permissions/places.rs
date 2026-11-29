// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The places a person can never link (design, "Linked folders"): the
//! Capsule directory, key stores, other apps' data, system folders and the
//! home folder as a whole.
//!
//! A path is judged after the system resolved it, so a link to a refused
//! place is refused as that place. Names are compared without regard to
//! letter case: a file system that folds case must not let another
//! spelling through. A folder that holds a refused place (a parent of the
//! home folder or of the Capsule directory) is refused with it. When the
//! home folder is not known, nothing can be linked.

use std::path::{Component, Path, PathBuf};

/// Why the home folder is refused; the SDK's fixture carries this sentence.
pub const HOME: &str = "The home folder as a whole cannot be linked.";
pub const HOLDS_HOME: &str = "A folder that holds the home folder cannot be linked.";
pub const CAPSULE: &str = "Isonomic's own data folder cannot be linked.";
pub const HOLDS_CAPSULE: &str = "A folder that holds Isonomic's own data cannot be linked.";
pub const KEY_STORE: &str = "A folder that keeps keys or passwords cannot be linked.";
pub const APP_DATA: &str = "A folder that keeps other apps' data cannot be linked.";
pub const SYSTEM: &str = "A system folder cannot be linked.";
pub const NO_HOME: &str = "Isonomic does not know your home folder, so no folder can be linked.";

/// Folders under the home folder that keep keys or passwords.
const KEY_STORES: &[&str] = &[
    ".ssh",
    ".pki",
    ".password-store",
    ".local/share/keyrings",
    "library/keychains",
];

/// System folders: they and everything in them.
const SYSTEM_TREES: &[&str] = &[
    "/system",
    "/library",
    "/applications",
    "/bin",
    "/sbin",
    "/usr",
    "/etc",
    "/var",
    "/dev",
    "/proc",
    "/sys",
    "/boot",
    "/lib",
    "/lib32",
    "/lib64",
    "/opt",
    "/run",
    "/cores",
    "/private/etc",
    "/private/var",
];

/// Inside a system folder, yet a person's own scratch space.
const SCRATCH_TREES: &[&str] = &[
    "/var/tmp",
    "/var/folders",
    "/private/var/tmp",
    "/private/var/folders",
];

/// Refused as a whole; what lies inside is judged on its own.
const SYSTEM_ROOTS: &[&str] = &[
    "/",
    "/private",
    "/tmp",
    "/private/tmp",
    "/var/tmp",
    "/var/folders",
    "/private/var/tmp",
    "/private/var/folders",
    "/volumes",
    "/users",
    "/home",
    "/mnt",
    "/media",
];

/// The places that can never be linked, for one Capsule and one person.
#[derive(Debug, Clone)]
pub struct Places {
    capsule: Vec<String>,
    home: Option<Vec<String>>,
}

/// A path's steps in lower case; `None` unless it is absolute and plain.
fn steps(path: &Path) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir) {
        return None;
    }
    for part in parts {
        match part {
            Component::Normal(name) => out.push(name.to_string_lossy().to_lowercase()),
            _ => return None,
        }
    }
    Some(out)
}

fn listed(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn within(path: &[String], tree: &[String]) -> bool {
    path.len() >= tree.len() && path[..tree.len()] == *tree
}

fn any_within(path: &[String], trees: &[&str]) -> bool {
    trees.iter().any(|tree| within(path, &listed(tree)))
}

/// The path as the system resolves it, when it can.
fn resolved(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

impl Places {
    /// For the Capsule at `capsule` and the person whose home is `home`.
    /// Both are resolved here, as a linked path is before it is judged.
    pub fn new(capsule: &Path, home: Option<&Path>) -> Self {
        Self {
            capsule: steps(&resolved(capsule)).unwrap_or_default(),
            home: home.and_then(|home| steps(&resolved(home))),
        }
    }

    /// Why `path` can never be linked, or `None` when it can. `path` is
    /// the folder's resolved, absolute path.
    pub fn refused(&self, path: &Path) -> Option<&'static str> {
        let Some(path) = steps(path) else {
            return Some(SYSTEM);
        };
        // Without the home folder its private places cannot be told
        // apart, so nothing is linked at all.
        if self.home.is_none() {
            return Some(NO_HOME);
        }
        let capsule = !self.capsule.is_empty();
        if capsule && within(&path, &self.capsule) {
            return Some(CAPSULE);
        }
        let home = self.home.as_ref();
        if home == Some(&path) {
            return Some(HOME);
        }
        if home.is_some_and(|home| within(home, &path)) {
            return Some(HOLDS_HOME);
        }
        if capsule && within(&self.capsule, &path) {
            return Some(HOLDS_CAPSULE);
        }
        if let Some(home) = home.filter(|home| within(&path, home)) {
            return under_home(&path[home.len()..]);
        }
        let whole = SYSTEM_ROOTS.iter().any(|root| path == listed(root));
        let scratch = any_within(&path, SCRATCH_TREES);
        if whole || (any_within(&path, SYSTEM_TREES) && !scratch) {
            return Some(SYSTEM);
        }
        None
    }
}

/// A folder under the home folder, by its steps from there. Hidden folders
/// and the library folder keep apps' own data and keys.
fn under_home(rest: &[String]) -> Option<&'static str> {
    if KEY_STORES.iter().any(|store| within(rest, &listed(store))) {
        return Some(KEY_STORE);
    }
    let first = rest.first().map(String::as_str).unwrap_or_default();
    if first.starts_with('.') || first == "library" {
        return Some(APP_DATA);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places() -> Places {
        Places::new(
            Path::new("/Users/ana/Library/Application Support/Isonomic/capsule"),
            Some(Path::new("/Users/ana")),
        )
    }

    /// The hostile table: every row is refused, for the reason beside it.
    /// A row is never deleted, only added.
    #[test]
    fn every_never_linkable_place_is_refused() {
        let rows: &[(&str, &str)] = &[
            // The Capsule directory, what is in it, and what holds it.
            (
                "/Users/ana/Library/Application Support/Isonomic/capsule",
                CAPSULE,
            ),
            (
                "/Users/ana/Library/Application Support/Isonomic/capsule/identity",
                CAPSULE,
            ),
            (
                "/users/ana/library/application support/isonomic/CAPSULE/blobs",
                CAPSULE,
            ),
            (
                "/Users/ana/Library/Application Support/Isonomic",
                HOLDS_CAPSULE,
            ),
            // The home folder as a whole, and what holds it.
            ("/Users/ana", HOME),
            ("/USERS/ANA", HOME),
            ("/Users", HOLDS_HOME),
            ("/", HOLDS_HOME),
            // Key stores.
            ("/Users/ana/.ssh", KEY_STORE),
            ("/Users/ana/.ssh/keys", KEY_STORE),
            ("/Users/ana/.SSH", KEY_STORE),
            ("/Users/ana/.pki/nssdb", KEY_STORE),
            ("/Users/ana/.password-store", KEY_STORE),
            ("/Users/ana/.local/share/keyrings", KEY_STORE),
            ("/Users/ana/Library/Keychains", KEY_STORE),
            // Other apps' data.
            ("/Users/ana/Library", HOLDS_CAPSULE),
            ("/Users/ana/Library/Preferences", APP_DATA),
            ("/Users/ana/Library/Application Support/Notes", APP_DATA),
            ("/Users/ana/Library/Containers", APP_DATA),
            ("/Users/ana/.config", APP_DATA),
            ("/Users/ana/.local/share", APP_DATA),
            ("/Users/ana/.cache/thing", APP_DATA),
            // System folders.
            ("/System", SYSTEM),
            ("/System/Library/Fonts", SYSTEM),
            ("/Library", SYSTEM),
            ("/Applications", SYSTEM),
            ("/usr", SYSTEM),
            ("/usr/local/share", SYSTEM),
            ("/bin", SYSTEM),
            ("/sbin", SYSTEM),
            ("/etc", SYSTEM),
            ("/private/etc/ssh", SYSTEM),
            ("/var", SYSTEM),
            ("/var/db", SYSTEM),
            ("/private/var/db", SYSTEM),
            ("/dev", SYSTEM),
            ("/proc/1", SYSTEM),
            ("/sys", SYSTEM),
            ("/boot", SYSTEM),
            ("/lib", SYSTEM),
            ("/lib64", SYSTEM),
            ("/opt", SYSTEM),
            ("/run/user", SYSTEM),
            ("/cores", SYSTEM),
            // Roots that are refused as a whole.
            ("/private", SYSTEM),
            ("/tmp", SYSTEM),
            ("/private/tmp", SYSTEM),
            ("/var/folders", SYSTEM),
            ("/private/var/folders", SYSTEM),
            ("/Volumes", SYSTEM),
            ("/home", SYSTEM),
            ("/mnt", SYSTEM),
            ("/media", SYSTEM),
        ];
        let places = places();
        for (path, why) in rows {
            assert_eq!(places.refused(Path::new(path)), Some(*why), "{path}");
        }
    }

    /// The canary: a judge with the wrong Capsule and the wrong home
    /// folder must be caught by the same rows.
    #[test]
    fn the_table_catches_a_judge_that_forgot_the_capsule_and_the_home() {
        let broken = Places::new(
            Path::new("/nowhere/capsule"),
            Some(Path::new("/nowhere/home")),
        );
        let capsule = "/Users/ana/Library/Application Support/Isonomic/capsule";
        for path in [capsule, "/Users/ana", "/Users/ana/.ssh"] {
            assert_ne!(
                broken.refused(Path::new(path)),
                places().refused(Path::new(path))
            );
            assert_eq!(broken.refused(Path::new(path)), None, "{path}");
        }
    }

    #[test]
    fn a_path_that_is_not_absolute_and_plain_is_refused() {
        let places = places();
        for path in ["Design", "", "/Users/ana/../ana/Design", "./Design"] {
            assert!(places.refused(Path::new(path)).is_some(), "{path}");
        }
    }

    #[test]
    fn a_persons_own_folders_can_be_linked() {
        let places = places();
        for path in [
            "/Users/ana/Design",
            "/Users/ana/Documents/Work/2026",
            "/Users/ana/Desktop",
            "/Users/ana/sshkeys",
            "/Volumes/Drive/Photos",
            "/tmp/scratch",
            "/private/tmp/scratch",
            "/private/var/folders/ab/cd/T/scratch",
            "/var/tmp/scratch",
            "/mnt/data/projects",
            "/Users/Shared/Team",
        ] {
            assert_eq!(places.refused(Path::new(path)), None, "{path}");
        }
    }

    /// Without a known home folder nothing can be linked at all.
    #[test]
    fn without_a_home_every_folder_is_refused() {
        let places = Places::new(Path::new("/data/capsule"), None);
        for path in ["/data/capsule", "/etc", "/data/work", "/Users/ana/Design"] {
            assert_eq!(places.refused(Path::new(path)), Some(NO_HOME), "{path}");
        }
    }
}

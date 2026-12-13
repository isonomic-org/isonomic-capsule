// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A profile as the text the Mac's sandbox launcher takes. Everything is
//! allowed first, then the person's folders and other volumes are closed
//! to reading and every file to writing, then what the profile names is
//! opened again: a later rule wins over an earlier one.

use std::fmt::Write;
use std::path::Path;

use crate::sandbox::{Profile, DEVICES};

/// The system's sandbox launcher.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) const LAUNCHER: &str = "/usr/bin/sandbox-exec";

/// `path` as a string of the profile language.
fn quoted(path: &Path) -> String {
    let mut out = String::from("\"");
    for c in path.to_string_lossy().chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// The profile text for `profile`.
pub fn text(profile: &Profile) -> String {
    let mut out = String::from(
        "(version 1)\n\
         (allow default)\n\
         (deny file-read* file-write* (subpath \"/Users\") (subpath \"/Volumes\"))\n\
         (deny file-write*)\n",
    );
    for path in &profile.read {
        let _ = writeln!(out, "(allow file-read* (subpath {}))", quoted(path));
    }
    for path in std::iter::once(&profile.home).chain(&profile.write) {
        let _ = writeln!(
            out,
            "(allow file-read* file-write* (subpath {}))",
            quoted(path)
        );
    }
    for device in DEVICES {
        let _ = writeln!(
            out,
            "(allow file-read* file-write* (literal {}))",
            quoted(Path::new(device))
        );
    }
    if !profile.network {
        // Unix sockets are files, not the network: still allowed.
        out.push_str("(deny network-outbound (remote ip))\n(deny network-bind (local ip))\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn profile(network: bool) -> Profile {
        Profile {
            home: PathBuf::from("/private/capsule/local-servers/conn-1"),
            read: vec![PathBuf::from("/usr"), PathBuf::from("/Users/ana/to\"ol\\s")],
            write: vec![PathBuf::from("/Users/ana/notes")],
            network,
        }
    }

    #[test]
    fn the_text_closes_the_persons_folders_then_opens_what_the_profile_names() {
        assert_eq!(
            text(&profile(true)),
            r#"(version 1)
(allow default)
(deny file-read* file-write* (subpath "/Users") (subpath "/Volumes"))
(deny file-write*)
(allow file-read* (subpath "/usr"))
(allow file-read* (subpath "/Users/ana/to\"ol\\s"))
(allow file-read* file-write* (subpath "/private/capsule/local-servers/conn-1"))
(allow file-read* file-write* (subpath "/Users/ana/notes"))
(allow file-read* file-write* (literal "/dev/null"))
(allow file-read* file-write* (literal "/dev/zero"))
(allow file-read* file-write* (literal "/dev/full"))
(allow file-read* file-write* (literal "/dev/random"))
(allow file-read* file-write* (literal "/dev/urandom"))
"#
        );
    }

    #[test]
    fn with_the_network_off_the_text_refuses_it_last() {
        let off = text(&profile(false));
        assert!(
            off.ends_with(
                "(literal \"/dev/urandom\"))\n\
                 (deny network-outbound (remote ip))\n\
                 (deny network-bind (local ip))\n"
            ),
            "{off}"
        );
        assert!(!text(&profile(true)).contains("network"));
    }
}

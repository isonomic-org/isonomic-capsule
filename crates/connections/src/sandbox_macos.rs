// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A profile as the text the Mac's sandbox launcher takes. Everything is
//! allowed first; then closed: the person's folders, other volumes and
//! the shared temporary folders to reading, every file to writing, the
//! Unix sockets in those folders (the engine's own socket and the
//! person's agents among them) to connecting, the key store's, the
//! pasteboard's, the screen's, the privacy permissions' and the services
//! that open applications or send them events to looking up, and opening applications or sending them events;
//! then what the profile names is opened again: a later rule wins over an
//! earlier one.
//!
//! It is not the Linux profile. Linux opens only what it names; here the
//! rest of the system stays readable, and only the folders above are
//! closed.

use std::fmt::Write;
use std::path::Path;

use crate::sandbox::{Profile, DEVICES};

/// The folders closed to reading and writing, and to connecting to a
/// socket in them: the person's, other volumes', the shared temporary
/// folders (each user's own among them).
const CLOSED: [&str; 5] = [
    "/Users",
    "/Volumes",
    "/private/var/folders",
    "/private/tmp",
    "/private/var/tmp",
];

/// The services that reach the person's keychain, the pasteboard, other
/// applications (opening them, or sending them events), the screen and
/// its input, or what the person allowed the engine's application (the
/// privacy permissions a program it starts would share).
const SERVICES: [&str; 12] = [
    "com.apple.SecurityServer",
    "com.apple.securityd",
    "com.apple.secd",
    "com.apple.pasteboard.1",
    "com.apple.coreservices.launchservicesd",
    "com.apple.lsd.mapdb",
    "com.apple.lsd.modifydb",
    "com.apple.coreservices.appleevents",
    "com.apple.windowserver",
    "com.apple.windowserver.active",
    "com.apple.tccd",
    "com.apple.tccd.system",
];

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
    let closed: String = CLOSED
        .iter()
        .map(|c| format!(" (subpath {})", quoted(Path::new(c))))
        .collect();
    let services: String = SERVICES
        .iter()
        .map(|s| format!(" (global-name {})", quoted(Path::new(s))))
        .collect();
    let mut out = format!(
        "(version 1)\n\
         (allow default)\n\
         (deny file-read* file-write*{closed})\n\
         (deny file-write*)\n\
         (deny network-outbound{closed})\n\
         (deny mach-lookup{services})\n\
         (deny lsopen)\n\
         (deny appleevent-send)\n"
    );
    for path in &profile.read {
        let _ = writeln!(out, "(allow file-read* (subpath {}))", quoted(path));
    }
    for path in std::iter::once(&profile.home).chain(&profile.write) {
        let _ = writeln!(
            out,
            "(allow file-read* file-write* network-outbound (subpath {}))",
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
(deny file-read* file-write* (subpath "/Users") (subpath "/Volumes") (subpath "/private/var/folders") (subpath "/private/tmp") (subpath "/private/var/tmp"))
(deny file-write*)
(deny network-outbound (subpath "/Users") (subpath "/Volumes") (subpath "/private/var/folders") (subpath "/private/tmp") (subpath "/private/var/tmp"))
(deny mach-lookup (global-name "com.apple.SecurityServer") (global-name "com.apple.securityd") (global-name "com.apple.secd") (global-name "com.apple.pasteboard.1") (global-name "com.apple.coreservices.launchservicesd") (global-name "com.apple.lsd.mapdb") (global-name "com.apple.lsd.modifydb") (global-name "com.apple.coreservices.appleevents") (global-name "com.apple.windowserver") (global-name "com.apple.windowserver.active") (global-name "com.apple.tccd") (global-name "com.apple.tccd.system"))
(deny lsopen)
(deny appleevent-send)
(allow file-read* (subpath "/usr"))
(allow file-read* (subpath "/Users/ana/to\"ol\\s"))
(allow file-read* file-write* network-outbound (subpath "/private/capsule/local-servers/conn-1"))
(allow file-read* file-write* network-outbound (subpath "/Users/ana/notes"))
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
        let on = text(&profile(true));
        assert!(
            !on.contains("(remote ip)") && !on.contains("(local ip)"),
            "{on}"
        );
    }
}

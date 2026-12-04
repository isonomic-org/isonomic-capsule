// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Seatbelt profile for a policy. The profile text is fixed for a given
//! shape of policy; every path reaches it as a parameter (`-D R0=/usr`), so
//! no path is ever spliced into the profile and none can change its
//! meaning, whatever characters it holds.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::policy::Network;

/// A path the profile names, and whether it is a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub dir: bool,
}

impl Entry {
    pub fn of(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            dir: path.is_dir(),
        }
    }
}

/// The profile and its parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub text: String,
    pub params: Vec<(String, PathBuf)>,
}

impl Profile {
    /// The arguments to the system's sandbox launcher: the profile, each
    /// parameter, then the program and its arguments.
    pub fn launcher_args(&self, program: &Path, args: &[OsString]) -> Vec<OsString> {
        let mut out = vec![OsString::from("-p"), OsString::from(&self.text)];
        for (key, path) in &self.params {
            out.push(OsString::from("-D"));
            let mut pair = OsString::from(format!("{key}="));
            pair.push(path.as_os_str());
            out.push(pair);
        }
        out.push(program.as_os_str().to_owned());
        out.extend(args.iter().cloned());
        out
    }
}

/// What every command may do whatever its policy: run and fork, signal
/// its own sandbox, read system settings and file metadata (to walk to the
/// paths it may open), and use the null, zero and random devices.
const BASE: &str = r#"(version 1)
(deny default)
(allow process-exec process-fork)
(allow signal (target same-sandbox))
(allow sysctl-read)
(allow file-read-metadata)
(allow file-read* file-write-data file-ioctl
  (literal "/dev/null") (literal "/dev/zero") (literal "/dev/dtracehelper"))
(allow file-read* (literal "/dev/random") (literal "/dev/urandom"))
(allow mach-lookup
  (global-name "com.apple.system.logger")
  (global-name "com.apple.system.notification_center")
  (global-name "com.apple.system.opendirectoryd.libinfo"))
(allow ipc-posix-shm-read-data (ipc-posix-name "apple.shm.notification_center"))
"#;

/// With the network on: sockets of every kind, and the name resolver.
const NETWORK: &str = r#"(allow network-outbound network-inbound network-bind system-socket)
(allow mach-lookup
  (global-name "com.apple.dnssd.service")
  (global-name "com.apple.trustd.agent"))
"#;

/// Generate the profile.
pub fn profile(read: &[Entry], write: &[Entry], network: Network) -> Profile {
    let mut text = String::from(BASE);
    let mut params = Vec::new();
    let mut rule = |prefix: &str, entries: &[Entry], rights: &str, text: &mut String| {
        if entries.is_empty() {
            return;
        }
        text.push_str(&format!("(allow {rights}"));
        for (i, entry) in entries.iter().enumerate() {
            let key = format!("{prefix}{i}");
            let filter = if entry.dir { "subpath" } else { "literal" };
            text.push_str(&format!("\n  ({filter} (param \"{key}\"))"));
            params.push((key, entry.path.clone()));
        }
        text.push_str(")\n");
    };
    rule("R", read, "file-read* file-map-executable", &mut text);
    rule(
        "W",
        write,
        "file-read* file-write* file-map-executable",
        &mut text,
    );
    if network == Network::On {
        text.push_str(NETWORK);
    }
    Profile { text, params }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, dir: bool) -> Entry {
        Entry {
            path: PathBuf::from(path),
            dir,
        }
    }

    #[test]
    fn paths_are_parameters_never_text() {
        let tricky = "/work/a\") (allow default) (\"";
        let p = profile(
            &[entry("/usr", true), entry("/etc/hosts", false)],
            &[entry(tricky, true)],
            Network::Off,
        );
        assert!(p.text.starts_with("(version 1)\n(deny default)"));
        assert!(p.text.contains("(subpath (param \"R0\"))"));
        assert!(p.text.contains("(literal (param \"R1\"))"));
        assert!(p
            .text
            .contains("file-write* file-map-executable\n  (subpath (param \"W0\"))"));
        assert!(!p.text.contains("/work"));
        assert!(!p.text.contains("network-outbound"));
        let keys: Vec<&str> = p.params.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["R0", "R1", "W0"]);
    }

    #[test]
    fn network_on_adds_sockets_and_the_resolver() {
        let p = profile(&[], &[entry("/w", true)], Network::On);
        assert!(p.text.contains("(allow network-outbound"));
        assert!(p.text.contains("com.apple.dnssd.service"));
        assert!(!p.text.contains("param \"R"));
    }

    #[test]
    fn launcher_args_pass_the_profile_each_parameter_then_the_program() {
        let p = profile(&[entry("/usr", true)], &[], Network::Off);
        let args = p.launcher_args(Path::new("/bin/echo"), &[OsString::from("hi")]);
        assert_eq!(args[0], "-p");
        assert_eq!(args[2], "-D");
        assert_eq!(args[3], "R0=/usr");
        assert_eq!(args[4], "/bin/echo");
        assert_eq!(args[5], "hi");
    }
}

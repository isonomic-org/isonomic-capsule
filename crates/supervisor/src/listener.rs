// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Whether the port a service answers on is held by the service itself.
//!
//! A service that cannot listen on a Unix socket gets a loopback port the
//! engine picks just before the start (`spawn::alloc_addr`). Between the
//! pick and the service's own bind, another local program could take the
//! port and answer the readiness probe in its place; whoever then connects
//! would hand it what they send, the service's key included. So for such a
//! service (`ServiceConfig::port_held_by_child`) an answer counts as ready
//! only once the child is seen listening on that port itself.
//!
//! - Linux: the system's table of TCP sockets names each listener's socket;
//!   the child's open files must include it.
//! - macOS: the child's open files are listed and each socket among them
//!   described by the system (`listener_mac`); one must be a TCP listener
//!   on the port.
//!
//! Until the child is seen holding the port, the answer is not taken, and
//! nothing is sent to the port but the readiness probe, which carries no
//! key. A child whose files cannot be looked at is not taken either.

use crate::endpoint::Endpoint;

/// Whether `pid` is listening on the loopback `port`: `None` where the
/// system gives no way to tell.
pub(crate) fn listens_on(pid: u32, port: u16) -> Option<bool> {
    imp::listens_on(pid, port)
}

/// Whether an answer on `addr` may be taken as the child's: always for a
/// service that does not ask, or one on a Unix socket in its own directory.
pub(crate) fn answer_is_the_childs(check: bool, addr: &Endpoint, pid: u32) -> bool {
    match addr {
        Endpoint::Tcp(tcp) if check => listens_on(pid, tcp.port()).unwrap_or(UNCHECKED),
        _ => true,
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::collections::BTreeSet;

    const LISTEN: &str = "0A";

    pub(super) fn listens_on(pid: u32, port: u16) -> Option<bool> {
        if pid == 0 {
            return Some(false);
        }
        let mut sockets = BTreeSet::new();
        for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
            if let Ok(text) = std::fs::read_to_string(table) {
                sockets.extend(listeners(&text, port));
            }
        }
        if sockets.is_empty() {
            return Some(false);
        }
        let Ok(files) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            return Some(false);
        };
        let held = files.flatten().any(|file| {
            std::fs::read_link(file.path()).is_ok_and(|link| {
                let link = link.to_string_lossy();
                link.strip_prefix("socket:[")
                    .and_then(|rest| rest.strip_suffix(']'))
                    .is_some_and(|inode| sockets.contains(inode))
            })
        });
        Some(held)
    }

    /// The socket numbers of the listeners on `port` in one table
    /// (`sl local_address rem_address st ... inode`, addresses as hex
    /// `address:port`).
    pub(super) fn listeners(table: &str, port: u16) -> Vec<String> {
        let port = format!("{port:04X}");
        table
            .lines()
            .skip(1)
            .filter_map(|line| {
                let fields: Vec<&str> = line.split_whitespace().collect();
                let local = fields.get(1)?;
                let state = fields.get(3)?;
                let inode = fields.get(9)?;
                let on_port = local.rsplit(':').next() == Some(port.as_str());
                (on_port && *state == LISTEN && *inode != "0").then(|| inode.to_string())
            })
            .collect()
    }
}

/// Where the system gives no way to tell (neither Linux nor macOS, which
/// the engine does not run on), an answer is taken.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const UNCHECKED: bool = true;
#[cfg(any(target_os = "linux", target_os = "macos"))]
const UNCHECKED: bool = false;

#[cfg(target_os = "macos")]
mod imp {
    pub(super) fn listens_on(pid: u32, port: u16) -> Option<bool> {
        if pid == 0 {
            return Some(false);
        }
        crate::listener_mac::listens_on(pid, port)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod imp {
    pub(super) fn listens_on(_pid: u32, _port: u16) -> Option<bool> {
        None
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn a_table_line_names_the_listener_on_the_port() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
           0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4242 1 0\n\
           1: 0100007F:1F90 0100007F:9C40 01 00000000:00000000 00:00000000 00000000  1000        0 4343 1 0\n\
           2: 0100007F:1F91 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4444 1 0\n";
        assert_eq!(imp::listeners(table, 8080), ["4242"]);
        assert!(imp::listeners(table, 8082).is_empty());
    }

    #[test]
    fn a_listener_is_seen_as_its_holders_and_no_one_elses() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_eq!(listens_on(std::process::id(), port), Some(true));
        // A process that holds nothing (the parent of this test) is not it.
        let parent = std::os::unix::process::parent_id();
        assert_eq!(listens_on(parent, port), Some(false));
        drop(listener);
        assert_eq!(listens_on(std::process::id(), port), Some(false));
    }

    #[test]
    fn only_a_service_that_asks_is_checked() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = Endpoint::Tcp(listener.local_addr().unwrap());
        let parent = std::os::unix::process::parent_id();
        assert!(answer_is_the_childs(false, &addr, parent));
        assert!(!answer_is_the_childs(true, &addr, parent));
        assert!(answer_is_the_childs(true, &addr, std::process::id()));
        let socket = Endpoint::Unix("/capsule/run/cache/cache.sock".into());
        assert!(answer_is_the_childs(true, &socket, parent));
    }
}

// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A bus address: `unix:path=...` or `unix:abstract=...`, several
//! separated by `;`, each value with `%XX` escapes. Other transports are
//! not spoken here.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

/// Where a bus listens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Address {
    /// A socket file.
    Path(PathBuf),
    /// A socket in the abstract namespace (Linux only).
    Abstract(Vec<u8>),
}

impl Address {
    /// Connect to the bus listening here.
    pub fn connect(&self) -> Result<UnixStream, String> {
        match self {
            Address::Path(path) => UnixStream::connect(path).map_err(|e| e.to_string()),
            Address::Abstract(name) => connect_abstract(name),
        }
    }
}

#[cfg(target_os = "linux")]
fn connect_abstract(name: &[u8]) -> Result<UnixStream, String> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::SocketAddr;

    let addr = SocketAddr::from_abstract_name(name).map_err(|e| e.to_string())?;
    UnixStream::connect_addr(&addr).map_err(|e| e.to_string())
}

#[cfg(not(target_os = "linux"))]
fn connect_abstract(_: &[u8]) -> Result<UnixStream, String> {
    Err("abstract sockets are only on Linux".into())
}

/// The addresses in `addresses` that can be used, in order. One that
/// cannot (another transport) is passed over when another can; when none
/// can, the first reason is the error.
pub fn parse(addresses: &str) -> Result<Vec<Address>, String> {
    let mut usable = Vec::new();
    let mut refused = None;
    for entry in addresses.split(';').filter(|e| !e.trim().is_empty()) {
        match parse_one(entry.trim()) {
            Ok(address) => usable.push(address),
            Err(e) => {
                refused.get_or_insert(e);
            }
        }
    }
    match (usable.is_empty(), refused) {
        (false, _) => Ok(usable),
        (true, Some(e)) => Err(e),
        (true, None) => Err("the bus address is empty".into()),
    }
}

fn parse_one(entry: &str) -> Result<Address, String> {
    let (transport, params) = entry
        .split_once(':')
        .ok_or_else(|| format!("{entry} is not a bus address"))?;
    if transport != "unix" {
        return Err(format!(
            "the bus address uses the transport {transport}, which is not supported"
        ));
    }
    for param in params.split(',') {
        let Some((key, value)) = param.split_once('=') else {
            continue;
        };
        match key {
            "path" => return Ok(Address::Path(OsString::from_vec(unescape(value)?).into())),
            "abstract" => return Ok(Address::Abstract(unescape(value)?)),
            _ => {}
        }
    }
    Err("the bus address names neither a socket path nor an abstract socket".into())
}

/// `value` with each `%XX` turned back into its byte.
fn unescape(value: &str) -> Result<Vec<u8>, String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'%' {
            out.push(bytes[at]);
            at += 1;
            continue;
        }
        let byte = bytes
            .get(at + 1..at + 3)
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            .ok_or_else(|| format!("the bus address has a bad escape in {value}"))?;
        out.push(byte);
        at += 3;
    }
    Ok(out)
}

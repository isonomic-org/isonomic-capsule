// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The engine's side of the device network: the private network between
//! one person's own devices.
//!
//! What this crate holds, all of it at this engine and for this engine:
//!
//! - **The access list** ([`AccessList`]): per device key fingerprint, the
//!   roles this host gives that device and the apps whose sessions it may
//!   see. Empty by default. Being one of the person's devices grants
//!   nothing: a device does only what this list says, and the list changes
//!   only by a person's action at this engine. Access is one way: what
//!   this host gives a device says nothing about what that device gives
//!   this one. A device not seen for 30 days is suspended until it is
//!   allowed again here. "Revoke access" clears this host's entry; the
//!   device stays one of the person's devices.
//! - **The settings** ([`Settings`]): whether this engine accepts
//!   connections (off by default), the rendezvous servers it listens
//!   through, and whether it stays awake on power.
//! - **When the network socket may be open** ([`SocketNeed`]): only while
//!   this engine accepts connections, controls another host, or has a
//!   pairing window open. Otherwise the engine opens no network socket.
//!
//! Every change is written to the registry before it is published on
//! [`AccessList::changes`].
//!
//! Not here yet, because it rests on pieces other repositories own: the
//! transport and its handshake, the device record and its check against
//! the person's key log, pairing, the remote caller on the wire and its
//! allow-list of calls, and the shell-only `devices` interface that will
//! reach this list. See `docs/status/devices.md`.

mod access;
mod settings;

use std::fmt;

pub use access::{Access, AccessError, AccessList, Change, Entry, SUSPEND_AFTER_SECS};
pub use settings::{Settings, SettingsError, SettingsStore, SocketNeed, MAX_RENDEZVOUS};

/// A device key's fingerprint: 64 lowercase hexadecimal characters, the
/// digest the person's key log gives each key. It names a device here; a
/// display name never does, because a device chooses its own.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fingerprint(String);

impl Fingerprint {
    /// `text` as a fingerprint, if it is one.
    pub fn parse(text: &str) -> Result<Self, AccessError> {
        let ok = text.len() == 64
            && text
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if ok {
            Ok(Self(text.to_string()))
        } else {
            Err(AccessError::Fingerprint)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One thing this host lets a device do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    /// Create, list, open, drive, cancel and watch sessions of the apps in
    /// its scope, under the remote cap; answer questions; read artifacts.
    Control,
    /// Decide approvals, each with a signature made by that device's key.
    Approve,
    /// List this host's models and run chat and embedding calls on them.
    Models,
}

impl Role {
    pub const ALL: [Role; 3] = [Role::Control, Role::Approve, Role::Models];

    /// The role's name in the registry and on the wire.
    pub fn name(self) -> &'static str {
        match self {
            Role::Control => "control",
            Role::Approve => "approve",
            Role::Models => "models",
        }
    }

    pub fn parse(name: &str) -> Option<Role> {
        Role::ALL.into_iter().find(|r| r.name() == name)
    }

    /// Whether this build can give the role yet. `approve` needs the
    /// signed device approval and its check, which do not exist yet, so a
    /// device cannot be given it: approvals are made at this host.
    pub fn grantable(self) -> bool {
        !matches!(self, Role::Approve)
    }
}

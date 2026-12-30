// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Vault's wire format, as far as a backup uses it: the request, the
//! arguments and replies of the calls this client makes, the head and its
//! stream, and the failure codes. A draft format, as Vault's is.

mod args;
mod failure;
pub mod head;
mod reply;
mod request;

pub use args::{
    FindArgs, HeadGetArgs, HeadPutArgs, LogArgs, OpenArgs, PackFetchArgs, PackGetArgs, PackIds,
    PackLinkArgs, PackSentArgs, Purge, UndoArgs, UndoCapsule, WrapsArgs,
};
pub use failure::{Code, Failure};
pub use head::{Checkpoint, Head, HeadRow, Row};
pub use reply::{
    AccountReply, CapsuleInfo, CapsuleWraps, FetchReply, FindReply, HasReply, HeadReply, Link,
    LogReply, PackStatus, PointerVersion, UndoProof, Usage,
};
pub use request::{body_digest, Header, Op};

/// A pack's name: the SHA-256 of its bytes.
pub type PackId = [u8; 32];
/// A Capsule at Vault, which is also the name of its stream of heads.
pub type CapsuleId = [u8; 32];

/// Vault's limits that a device keeps to.
pub mod limits {
    const KIB: usize = 1024;
    const MIB: usize = 1024 * KIB;
    pub const CAPSULES: usize = 4;
    pub const UNDO_ARGS_BYTES: usize = 8 + 4 + CAPSULES * (32 + 8);
    pub const HEADER_BYTES: usize = 64 * KIB;
    pub const PACK_BYTES: usize = 56 * MIB;
    /// The largest pack sent inside `pack.put` or answered inside
    /// `pack.fetch`. A bigger one goes by link, because a front door such
    /// as a cloud's API gateway takes only a few megabytes a request.
    pub const DIRECT_PACK_BYTES: usize = 3 * MIB;
    /// A link's address, which carries a signature.
    pub const LINK_URL_BYTES: usize = 8 * KIB;
    /// A link's method, or one name or value of its headers.
    pub const LINK_HEADER_BYTES: usize = KIB;
    /// Headers sent with a link.
    pub const LINK_HEADERS: usize = 8;
    pub const PACK_IDS: usize = 4096;
    /// One signed list, which the library's codec reads no more of.
    pub const WRAPS_BYTES: usize = 64 * KIB;
    pub const POINTER_BYTES: usize = 64 * KIB;
    pub const LABEL_BYTES: usize = KIB;
    pub const ENGINE_HEAD_BYTES: usize = 4 * KIB;
    /// A stream row's payload.
    pub const ROW_BYTES: usize = 64 * KIB;
    pub const QUOTE_BYTES: usize = 16 * KIB;
    pub const STATEMENTS: usize = 256;
}

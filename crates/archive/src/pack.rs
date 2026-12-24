// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Packs: sealed pieces of files, named by the SHA-256 of their bytes.
//!
//! ```text
//! "ISOPACK\0" | draft u16 | key number u32 | salt 32 bytes | sealed pieces
//! ```
//!
//! Numbers are big-endian. The header is in the clear and is authenticated
//! with every piece. A pack's salt comes from the names of its pieces, so
//! the same pieces give the same pack and a snapshot sent again stores
//! nothing twice. Piece `n` is sealed under the pack's own key with nonce
//! `n`: a key and a nonce meet again only over the same bytes.

use ring::{aead, hmac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{hex, ArchiveKey, Error, DRAFT};

const MAGIC: &[u8; 8] = b"ISOPACK\0";
const HEADER: usize = 8 + 2 + 4 + 32;
/// What sealing adds to a piece.
pub(crate) const TAG: usize = 16;

/// Plain bytes in one piece of a file.
pub const PIECE: usize = 1 << 20;
/// A pack is closed once it holds this much.
pub const PACK_TARGET: usize = 32 << 20;
/// No pack is larger.
pub const PACK_MOST: usize = 56 << 20;

/// 32 bytes, written as hexadecimal in the list of files.
macro_rules! name {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(pub [u8; 32]);

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&hex(&self.0))
            }
        }

        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self)
            }
        }

        impl From<$name> for String {
            fn from(name: $name) -> String {
                name.to_string()
            }
        }

        impl TryFrom<String> for $name {
            type Error = &'static str;
            fn try_from(text: String) -> Result<Self, Self::Error> {
                let bytes = text.as_bytes();
                if bytes.len() != 64 || !bytes.iter().all(u8::is_ascii_hexdigit) {
                    return Err("not 32 bytes in hexadecimal");
                }
                let mut out = [0; 32];
                for (i, byte) in out.iter_mut().enumerate() {
                    *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16)
                        .map_err(|_| "not hexadecimal")?;
                }
                Ok(Self(out))
            }
        }
    };
}

name! {
    /// A pack's name: the SHA-256 of its bytes. Whoever stores it can check
    /// it without a key.
    PackId
}
name! {
    /// A piece's name under the archive key.
    PieceName
}

impl PackId {
    pub fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }
}

/// A piece's name.
pub(crate) fn name(names: &hmac::Key, plain: &[u8]) -> PieceName {
    let mut context = hmac::Context::with_key(names);
    context.update(b"piece");
    context.update(plain);
    PieceName(digest(context))
}

fn digest(context: hmac::Context) -> [u8; 32] {
    let tag = context.sign();
    tag.as_ref().try_into().expect("SHA-256 is 32 bytes")
}

/// Where a sealed piece is in its pack.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Piece {
    pub name: PieceName,
    pub start: u64,
    /// Sealed length.
    pub len: u32,
}

/// A pack ready to send.
#[derive(Debug)]
pub struct Sealed {
    pub id: PackId,
    pub bytes: Vec<u8>,
    pub pieces: Vec<Piece>,
}

/// Seals `pieces`, in order.
pub fn seal(key: &ArchiveKey, pieces: &[(PieceName, Vec<u8>)]) -> Result<Sealed, Error> {
    let mut context = hmac::Context::with_key(&key.names());
    context.update(b"salt");
    for (name, _) in pieces {
        context.update(&name.0);
    }
    let salt = digest(context);
    let plain: usize = pieces.iter().map(|(_, bytes)| bytes.len() + TAG).sum();
    if HEADER + plain > PACK_MOST {
        return Err(Error::TooLarge);
    }
    let mut bytes = Vec::with_capacity(HEADER + plain);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&DRAFT.to_be_bytes());
    bytes.extend_from_slice(&key.epoch().to_be_bytes());
    bytes.extend_from_slice(&salt);
    let header: [u8; HEADER] = bytes[..].try_into().expect("the header's length");
    let sealing = key.pack(&salt);
    let mut placed = Vec::with_capacity(pieces.len());
    for (n, (name, piece)) in pieces.iter().enumerate() {
        let start = bytes.len();
        bytes.extend_from_slice(piece);
        let tag = sealing
            .seal_in_place_separate_tag(nonce(n), aead::Aad::from(header), &mut bytes[start..])
            .map_err(|_| Error::TooLarge)?;
        bytes.extend_from_slice(tag.as_ref());
        placed.push(Piece {
            name: *name,
            start: start as u64,
            len: (bytes.len() - start) as u32,
        });
    }
    Ok(Sealed {
        id: PackId::of(&bytes),
        bytes,
        pieces: placed,
    })
}

fn nonce(n: usize) -> aead::Nonce {
    let mut bytes = [0; 12];
    bytes[4..].copy_from_slice(&(n as u64).to_be_bytes());
    aead::Nonce::assume_unique_for_key(bytes)
}

/// A pack that was read back and has the name it was asked for by.
pub struct Opened {
    bytes: Vec<u8>,
    header: [u8; HEADER],
    key: aead::LessSafeKey,
}

impl Opened {
    pub fn new(key: &ArchiveKey, id: PackId, bytes: Vec<u8>) -> Result<Self, Error> {
        if PackId::of(&bytes) != id {
            return Err(Error::BadBackup("a pack is not the one that was stored"));
        }
        let header: [u8; HEADER] = bytes
            .get(..HEADER)
            .and_then(|h| h.try_into().ok())
            .filter(|h: &[u8; HEADER]| h.starts_with(MAGIC))
            .ok_or(Error::BadBackup("a pack has no header"))?;
        if header[8..10] != DRAFT.to_be_bytes() {
            return Err(Error::Newer);
        }
        if header[10..14] != key.epoch().to_be_bytes() {
            return Err(Error::WrongKey);
        }
        let salt = header[14..].try_into().expect("32 bytes");
        Ok(Self {
            key: key.pack(&salt),
            header,
            bytes,
        })
    }

    /// Piece `n`, which is at `start` and `len` bytes long, sealed.
    pub fn piece(&self, n: usize, start: u64, len: u32) -> Result<Vec<u8>, Error> {
        let sealed = usize::try_from(start)
            .ok()
            .and_then(|start| self.bytes.get(start..start.checked_add(len as usize)?))
            .ok_or(Error::BadBackup("a piece is outside its pack"))?;
        let mut plain = sealed.to_vec();
        let open = self
            .key
            .open_in_place(nonce(n), aead::Aad::from(self.header), &mut plain);
        let len = open.map_err(|_| Error::WrongKey)?.len();
        plain.truncate(len);
        Ok(plain)
    }

    /// The only piece of a pack that holds one.
    pub fn only(&self) -> Result<Vec<u8>, Error> {
        let len = u32::try_from(self.bytes.len() - HEADER).map_err(|_| Error::TooLarge)?;
        self.piece(0, HEADER as u64, len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sealed(key: &ArchiveKey, plain: &[&[u8]]) -> Sealed {
        let names = key.names();
        let pieces: Vec<_> = plain
            .iter()
            .map(|p| (name(&names, p), p.to_vec()))
            .collect();
        seal(key, &pieces).unwrap()
    }

    #[test]
    fn the_same_pieces_give_the_same_pack_and_open_again() {
        let key = ArchiveKey::new(1, [7; 32]);
        let one = sealed(&key, &[b"first", b"", b"third"]);
        assert_eq!(one.id, sealed(&key, &[b"first", b"", b"third"]).id);
        assert_ne!(one.id, sealed(&key, &[b"", b"first", b"third"]).id);
        let open = Opened::new(&key, one.id, one.bytes).unwrap();
        for (n, plain) in [&b"first"[..], b"", b"third"].iter().enumerate() {
            let at = one.pieces[n];
            assert_eq!(open.piece(n, at.start, at.len).unwrap(), *plain);
        }
    }

    #[test]
    fn nothing_readable_is_in_a_pack_and_names_need_the_key() {
        let key = ArchiveKey::new(1, [7; 32]);
        let pack = sealed(&key, &[b"a made-up secret"]);
        assert!(!pack.bytes.windows(6).any(|w| w == b"secret"));
        let other = sealed(&ArchiveKey::new(1, [8; 32]), &[b"a made-up secret"]);
        assert_ne!(pack.pieces[0].name, other.pieces[0].name);
    }

    #[test]
    fn a_changed_byte_another_key_or_a_moved_piece_is_refused() {
        let key = ArchiveKey::new(1, [7; 32]);
        let pack = sealed(&key, &[b"one", b"two"]);
        let mut changed = pack.bytes.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert!(matches!(
            Opened::new(&key, pack.id, changed.clone()),
            Err(Error::BadBackup(_))
        ));
        // Even under the name it then has.
        let open = Opened::new(&key, PackId::of(&changed), changed).unwrap();
        let at = pack.pieces[1];
        assert!(matches!(
            open.piece(1, at.start, at.len),
            Err(Error::WrongKey)
        ));
        let open = |key| Opened::new(key, pack.id, pack.bytes.clone());
        let (other, later) = (ArchiveKey::new(1, [8; 32]), ArchiveKey::new(2, [7; 32]));
        let wrong = open(&other).unwrap();
        assert!(wrong
            .piece(0, pack.pieces[0].start, pack.pieces[0].len)
            .is_err());
        assert!(matches!(open(&later), Err(Error::WrongKey)));
        let right = open(&key).unwrap();
        assert!(right.piece(0, at.start, at.len).is_err(), "out of order");
        assert!(right.piece(0, u64::MAX, 9).is_err());
    }

    #[test]
    fn a_later_drafts_pack_is_refused_as_newer() {
        let key = ArchiveKey::new(1, [7; 32]);
        let mut bytes = sealed(&key, &[b"one"]).bytes;
        bytes[9] = 1;
        let id = PackId::of(&bytes);
        assert!(matches!(Opened::new(&key, id, bytes), Err(Error::Newer)));
    }
}

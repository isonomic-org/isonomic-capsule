// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The list of what a snapshot holds, sealed as the one piece of the
//! snapshot's last pack. JSON, so that a draft is easy to change.

use serde::{Deserialize, Serialize};

use crate::pack::{self, Opened, Piece, Sealed};
use crate::{contents, ArchiveKey, Error, PackId, DRAFT};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    pub draft: u16,
    /// The Capsule's data format (`capsule.json`).
    pub capsule_format: u32,
    /// The registry's schema.
    pub registry_schema: u32,
    /// The engine that saved it, and the system it ran on.
    pub made_by: String,
    pub made_on: String,
    pub made_at: u64,
    pub entries: Vec<Entry>,
    pub packs: Vec<PackEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// From the Capsule's folder, with `/` between names.
    pub path: String,
    #[serde(flatten)]
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    Folder,
    /// The pieces, in order, counted through all of [`Index::packs`].
    File {
        size: u64,
        runs: bool,
        pieces: Vec<u32>,
    },
    Link {
        to: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackEntry {
    pub id: PackId,
    pub size: u64,
    pub pieces: Vec<Piece>,
}

impl Index {
    pub(crate) fn seal(&self, key: &ArchiveKey) -> Result<Sealed, Error> {
        let text = serde_json::to_vec(self).map_err(|_| Error::TooLarge)?;
        pack::seal(key, &[(pack::name(&key.names(), &text), text)])
    }

    /// Opens a list and checks everything in it that is used to write
    /// files. It was sealed by someone with the key, and is still not
    /// allowed to write outside what a snapshot holds.
    pub(crate) fn open(key: &ArchiveKey, id: PackId, bytes: Vec<u8>) -> Result<Self, Error> {
        let text = Opened::new(key, id, bytes)?.only()?;
        #[derive(Deserialize)]
        struct Drafted {
            draft: u16,
        }
        let bad = |_| Error::BadBackup("the list of files does not read");
        let first: Drafted = serde_json::from_slice(&text).map_err(bad)?;
        if first.draft != DRAFT {
            return Err(Error::Newer);
        }
        let index: Self = serde_json::from_slice(&text).map_err(bad)?;
        index.check()?;
        Ok(index)
    }

    /// The plain length of every piece, in order.
    pub(crate) fn lengths(&self) -> Vec<u64> {
        let pieces = self.packs.iter().flat_map(|p| &p.pieces);
        pieces
            .map(|p| u64::from(p.len).saturating_sub(pack::TAG as u64))
            .collect()
    }

    /// Bytes at the destination that this snapshot needs, without its list.
    pub(crate) fn stored(&self) -> u64 {
        self.packs.iter().map(|p| p.size).sum()
    }

    fn check(&self) -> Result<(), Error> {
        let lengths = self.lengths();
        let mut seen = std::collections::HashSet::new();
        for entry in &self.entries {
            if !contents::holds(&entry.path) || !seen.insert(entry.path.as_str()) {
                return Err(Error::BadBackup("the list names a file it may not"));
            }
            if let Kind::File { size, pieces, .. } = &entry.kind {
                let mut sum = 0u64;
                for n in pieces {
                    let len = lengths.get(*n as usize);
                    let len = len.ok_or(Error::BadBackup("a file names a missing piece"))?;
                    sum = sum.saturating_add(*len);
                }
                if sum != *size {
                    return Err(Error::BadBackup("a file's pieces do not make its size"));
                }
            }
        }
        let most = pack::PACK_MOST as u64;
        if self.packs.iter().any(|p| p.size > most) {
            return Err(Error::BadBackup("a pack is too large"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(path: &str, kind: Kind) -> Index {
        Index {
            draft: DRAFT,
            capsule_format: 1,
            registry_schema: 1,
            made_by: "0".into(),
            made_on: "test".into(),
            made_at: 0,
            entries: vec![Entry {
                path: path.into(),
                kind,
            }],
            packs: vec![],
        }
    }

    fn reopened(index: &Index) -> Result<Index, Error> {
        let key = ArchiveKey::new(1, [1; 32]);
        let sealed = index.seal(&key)?;
        Index::open(&key, sealed.id, sealed.bytes)
    }

    #[test]
    fn a_list_reads_back_and_one_that_reaches_outside_is_refused() {
        let good = index("blobs/a", Kind::Folder);
        assert_eq!(reopened(&good).unwrap(), good);
        for path in [
            "",
            "/etc/passwd",
            "../x",
            "blobs/../../x",
            "blobs//a",
            "blobs/./a",
            "blobs/a/",
            "identity/person.log",
            "secrets/token.key",
            "blobsy",
        ] {
            let refused = reopened(&index(path, Kind::Folder));
            assert!(matches!(refused, Err(Error::BadBackup(_))), "{path}");
        }
        let mut twice = good;
        twice.entries.push(twice.entries[0].clone());
        assert!(reopened(&twice).is_err());
    }

    #[test]
    fn a_file_whose_pieces_are_missing_or_do_not_add_up_is_refused() {
        let file = |size, pieces| Kind::File {
            size,
            runs: false,
            pieces,
        };
        assert!(reopened(&index("registry.db", file(0, vec![]))).is_ok());
        assert!(reopened(&index("registry.db", file(1, vec![]))).is_err());
        assert!(reopened(&index("registry.db", file(0, vec![0]))).is_err());
    }

    #[test]
    fn a_later_draft_is_refused_as_newer_even_if_the_rest_changed() {
        let key = ArchiveKey::new(1, [1; 32]);
        let text = br#"{"draft":9,"files":"another shape"}"#.to_vec();
        let sealed = pack::seal(&key, &[(pack::name(&key.names(), &text), text)]).unwrap();
        let read = Index::open(&key, sealed.id, sealed.bytes);
        assert!(matches!(read, Err(Error::Newer)));
    }
}

// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The recovery kit: what lets a person who loses their Mac have the same
//! Isonomic ID on a new one. Local only: the kit is a document the window
//! saves as a file, and words the person writes down; nothing goes to a
//! network.
//!
//! **The document** (`isonomic-recovery-kit`, version 1) is JSON: the ID,
//! when it was made, `recovery` (a short fingerprint of the recovery key,
//! so words of another kit are told apart at once), the person's key log as
//! it stands (each signed entry in hexadecimal, as `identity/person.log`
//! keeps it), and `check`, the SHA-256 of the document without it, so a
//! damaged copy is refused rather than half read.
//!
//! **The words are not in the document.** The recovery seed, as 24 words
//! ([`crate::words`]), is given to the shell beside it, for the person to
//! write down on paper; restoring needs both the file and the words, so a
//! found file alone gives nobody the ID. The words never reach the engine's
//! log, a problem report or an error message, and `Debug` hides them.
//!
//! **Export** reads the seed from the key store and gives the kit to the
//! shell only, when the person asked; the engine logs that it happened,
//! never the seed.
//!
//! **Restore** takes the document and the words (typed from paper): the
//! document verifies, the words' checksum holds, and the recovery key they
//! derive is the one the log's last entry commits to. Then the log is
//! adopted and one entry signed by that recovery key retires every old
//! signing key and commits new keys made in this Mac's key store
//! ([`crate::Person`]). The ID does not change. A rotation key is used once,
//! so the kit is then spent: the restore makes a new seed and gives back a
//! new kit, which the person must save instead.
//!
//! **An older kit**, exported before a later device rotation, still
//! restores: device rotations cannot change the recovery commitment. Its
//! recovery entry then parts ways with the lost Mac's longer log. The
//! identity library never resolves a fork: here the restored log is the one
//! known, and a copy of the longer log arriving later is kept apart in
//! `identity/forks/` and never adopted.

use std::path::{Path, PathBuf};

use id_core::log::{Log, Role};
use id_core::Signed;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::files::{hex, unhex, write_whole};
use crate::recovery::recovery_public_key;
use crate::words;

/// What the document calls itself.
pub const FORMAT: &str = "isonomic-recovery-kit";
/// The document version this build writes and reads.
pub const VERSION: u64 = 1;

/// A recovery kit, before or after it is written as a document.
#[derive(Debug, Clone)]
pub struct Kit {
    pub id: String,
    pub made: u64,
    /// The first 16 hex characters of the recovery key's fingerprint.
    pub recovery: String,
    pub log: Vec<Signed>,
}

/// The `recovery` field for `seed`.
pub fn fingerprint(seed: &[u8; 32]) -> String {
    recovery_public_key(seed).fingerprint().to_hex()[..16].to_string()
}

/// Why a kit or its words were refused, in words a person can act on.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KitError {
    #[error("This file is not an Isonomic recovery kit.")]
    NotAKit,
    #[error(
        "This recovery kit was made by a newer version of Isonomic. Update Isonomic to use it."
    )]
    Newer,
    #[error("This recovery kit is damaged: its contents don't match its check. Use another copy.")]
    Damaged,
    #[error("This recovery kit's record of the ID doesn't verify ({0}). Use another copy.")]
    Log(String),
    #[error("{0}. Check the words against your recovery kit.")]
    Words(String),
    #[error("These words are not this recovery kit's words.")]
    NotThisKit,
    #[error(
        "This recovery kit can no longer restore the ID: it was used, or replaced, since it \
         was made. Use your newest kit."
    )]
    Spent,
    #[error("This Mac already has an Isonomic ID with apps or chats. Nothing was changed.")]
    InUse,
    /// This Capsule's registry could not be read, so whether its ID holds
    /// app data is not known.
    #[error(
        "Isonomic couldn't check this Mac's data, so nothing was changed. Try again in a moment."
    )]
    Unchecked,
    #[error("This Mac already has an Isonomic ID. Nothing was changed.")]
    HasId,
}

fn body(kit: &Kit) -> Value {
    let log: Vec<String> = kit
        .log
        .iter()
        .map(|e| hex(&e.to_bytes().unwrap_or_default()))
        .collect();
    json!({
        "format": FORMAT,
        "version": VERSION,
        "id": kit.id,
        "made": kit.made,
        "recovery": kit.recovery,
        "log": log,
    })
}

fn digest(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

impl Kit {
    /// The document, with its check.
    pub fn to_document(&self) -> String {
        let mut doc = body(self);
        let check = digest(&doc.to_string());
        doc["check"] = json!(check);
        serde_json::to_string_pretty(&doc).expect("a kit serializes")
    }

    /// The kit a document holds, if it is whole and its log verifies.
    pub fn from_document(text: &str) -> Result<Kit, KitError> {
        let mut doc: Value = serde_json::from_str(text).map_err(|_| KitError::NotAKit)?;
        if doc["format"] != FORMAT {
            return Err(KitError::NotAKit);
        }
        match doc["version"].as_u64() {
            Some(VERSION) => {}
            Some(v) if v > VERSION => return Err(KitError::Newer),
            _ => return Err(KitError::NotAKit),
        }
        let check = doc
            .as_object_mut()
            .and_then(|o| o.remove("check"))
            .and_then(|c| c.as_str().map(String::from))
            .ok_or(KitError::Damaged)?;
        if digest(&doc.to_string()) != check {
            return Err(KitError::Damaged);
        }
        let strings = |key: &str| -> Option<Vec<String>> {
            doc[key]
                .as_array()?
                .iter()
                .map(|v| v.as_str().map(String::from))
                .collect()
        };
        let log = strings("log")
            .ok_or(KitError::Damaged)?
            .iter()
            .map(|h| unhex(h).and_then(|b| Signed::from_bytes(&b).ok()))
            .collect::<Option<Vec<_>>>()
            .ok_or(KitError::Damaged)?;
        let kit = Kit {
            id: doc["id"].as_str().ok_or(KitError::Damaged)?.to_string(),
            made: doc["made"].as_u64().ok_or(KitError::Damaged)?,
            recovery: doc["recovery"]
                .as_str()
                .ok_or(KitError::Damaged)?
                .to_string(),
            log,
        };
        let opened = kit.open()?;
        if opened.id().to_string() != kit.id {
            return Err(KitError::Damaged);
        }
        Ok(kit)
    }

    /// The kit's log, verified from its first entry.
    pub fn open(&self) -> Result<Log, KitError> {
        Log::open(self.log.clone(), &crate::directory::checks())
            .map_err(|e| KitError::Log(format!("{e:?}")))
    }
}

/// The seed `words` spell, if it is `kit`'s and the recovery key `log`
/// commits to now.
pub fn seed_for(kit: &Kit, log: &Log, words: &[String]) -> Result<[u8; 32], KitError> {
    let seed = words::decode(words).map_err(|e| KitError::Words(capitalise(&e.to_string())))?;
    let fingerprint = recovery_public_key(&seed).fingerprint();
    // An entry this key signed: the kit's key was used after the kit these
    // words belong to was made, so they no longer restore.
    let spent = log
        .entries()
        .iter()
        .skip(1)
        .any(|e| e.signer().fingerprint() == fingerprint);
    if spent {
        return Err(KitError::Spent);
    }
    let committed = log
        .state()
        .next
        .iter()
        .filter(|c| c.role == Role::Recovery)
        .any(|c| c.key == fingerprint);
    if !committed || self::fingerprint(&seed) != kit.recovery {
        return Err(KitError::NotThisKit);
    }
    Ok(seed)
}

fn capitalise(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// What the Capsule at `root` holds of what apps made: an approved app, a
/// session or a stored file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppData {
    /// Nothing: an unused ID a restore may replace.
    None,
    /// Something, so the ID stays.
    Some,
    /// The registry could not be opened or read (busy, damaged): not known.
    Unknown,
}

/// What app data the Capsule at `root` holds. Only a Capsule with no
/// registry at all, or one whose tables are all empty, holds none.
pub fn app_data(root: &Path) -> AppData {
    let db = root.join("registry.db");
    match std::fs::symlink_metadata(&db) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return AppData::None,
        Err(_) => return AppData::Unknown,
        Ok(_) => {}
    }
    let Ok(conn) =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return AppData::Unknown;
    };
    let counts: Vec<_> = ["grants", "sessions", "blobs"]
        .iter()
        .map(|table| {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
                r.get::<_, i64>(0)
            })
        })
        .collect();
    if counts.iter().any(|c| matches!(c, Ok(n) if *n != 0)) {
        AppData::Some
    } else if counts.iter().any(|c| c.is_err()) {
        AppData::Unknown
    } else {
        AppData::None
    }
}

/// Whether the Capsule at `root` may hold anything an app made. A registry
/// that cannot be read counts as in use, so nobody's data is set aside on
/// a guess.
pub fn in_use(root: &Path) -> bool {
    app_data(root) != AppData::None
}

/// A fixed point in an export or a restore, for tests to act at
/// ([`crate::Person::at_each_kit_step`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KitStep {
    /// An export has read the log and the seed it gives.
    ExportRead,
    /// A restore holds the kit's lock and is about to check this Mac.
    RestoreLocked,
    /// A restore has set this Mac's unused ID aside.
    SetAside,
}

/// When the kit was last exported and when the person said they saved it:
/// `identity/kit`. A restore clears both, since the old kit is spent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KitStatus {
    pub exported_at: Option<u64>,
    pub saved_at: Option<u64>,
}

fn status_file(root: &Path) -> PathBuf {
    root.join("identity").join("kit")
}

pub fn status(root: &Path) -> KitStatus {
    let text = std::fs::read_to_string(status_file(root)).unwrap_or_default();
    let field = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name)?.trim().parse().ok())
    };
    KitStatus {
        exported_at: field("exported_at "),
        saved_at: field("saved_at "),
    }
}

pub fn set_status(root: &Path, status: KitStatus) -> std::io::Result<()> {
    let mut text = String::new();
    if let Some(at) = status.exported_at {
        text.push_str(&format!("exported_at {at}\n"));
    }
    if let Some(at) = status.saved_at {
        text.push_str(&format!("saved_at {at}\n"));
    }
    write_whole(&status_file(root), text.as_bytes())
}

/// A kit given to the shell: the ID, the words to write down, and the
/// document to save (which does not hold them).
#[derive(Clone)]
pub struct Exported {
    pub id: String,
    pub words: Vec<String>,
    pub document: String,
}

/// What a restore came to: the same ID, and the new kit that replaces the
/// spent one; `kit_made` says when the kit that was used had been made, and
/// `note` says what the person must now do.
#[derive(Clone)]
pub struct Restored {
    pub id: String,
    pub words: Vec<String>,
    pub document: String,
    pub kit_made: u64,
    pub note: String,
}

/// The words never show in a debug print, so never in a panic message.
const HIDDEN: &str = "[24 words, hidden]";

impl std::fmt::Debug for Exported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Exported")
            .field("id", &self.id)
            .field("words", &HIDDEN)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Restored {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Restored")
            .field("id", &self.id)
            .field("words", &HIDDEN)
            .field("kit_made", &self.kit_made)
            .finish_non_exhaustive()
    }
}

/// What the person reads after a restore.
pub fn restored_note(kit_made: u64) -> String {
    let made = registry::check::stamp(kit_made);
    let day = format!("{}-{}-{}", &made[..4], &made[4..6], &made[6..8]);
    format!(
        "Your Isonomic ID is back on this Mac. The recovery kit you used (made {day}) is now \
         spent: save the new kit, then destroy the old one. If your ID changed on the old Mac \
         after {day}, those later changes are set aside."
    )
}

/// Why export or restore was refused.
#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    #[error("The person must ask for their recovery kit before it is shown.")]
    NotAsked,
    #[error("There is no Isonomic ID on this Mac yet.")]
    NoId,
    #[error("There is no recovery kit to confirm yet: show the recovery kit first.")]
    NotExported,
    #[error(transparent)]
    Kit(#[from] KitError),
    #[error(transparent)]
    Identity(#[from] crate::IdentityError),
    #[error("Isonomic couldn't keep the recovery kit's record ({0}).")]
    Save(String),
}

impl crate::IdentityService {
    /// The person's recovery kit, for the shell, once the person asked.
    pub fn kit_export(&self, person_asked: bool) -> Result<Exported, RecoveryError> {
        if !person_asked {
            return Err(RecoveryError::NotAsked);
        }
        let person = &self.0.person;
        // The lock before anything is read: a restore setting this ID
        // aside either comes first, and the kit is of the ID it restored,
        // or waits until this kit is given.
        let _kit = person.kit_lock();
        let Some(log) = person.read()? else {
            return Err(RecoveryError::NoId);
        };
        let seed = person.recovery_seed()?;
        person.at(KitStep::ExportRead);
        let now = person.now();
        let words = words::encode(&seed);
        let kit = Kit {
            id: log.id().to_string(),
            made: now,
            recovery: fingerprint(&seed),
            log: log.entries().to_vec(),
        };
        let mut kept = status(person.root());
        kept.exported_at = Some(now);
        set_status(person.root(), kept).map_err(|e| RecoveryError::Save(e.to_string()))?;
        capsule_core::log::line("identity: recovery kit exported");
        Ok(Exported {
            id: kit.id.clone(),
            words,
            document: kit.to_document(),
        })
    }

    /// The person's ID from a recovery kit, on this Mac. `replace_unused`
    /// lets a Capsule whose own ID holds no app data have that ID set
    /// aside (never deleted) for the kit's.
    pub fn kit_restore(
        &self,
        document: &str,
        words: &[String],
        replace_unused: bool,
    ) -> Result<Restored, RecoveryError> {
        let person = &self.0.person;
        let kit = Kit::from_document(document)?;
        let log = kit.open()?;
        let seed = seed_for(&kit, &log, words)?;
        // One restore at a time, with every check on this Capsule made
        // inside the lock: a second restore waits, then finds the ID the
        // first one restored and is refused, so no second recovery entry
        // is made from the same seed.
        let _kit = person.kit_lock();
        person.at(KitStep::RestoreLocked);
        if let Some(existing) = person.peek()? {
            if existing.to_string() == kit.id || !replace_unused {
                return Err(KitError::HasId.into());
            }
            match app_data(person.root()) {
                AppData::None => {}
                AppData::Some => return Err(KitError::InUse.into()),
                AppData::Unknown => return Err(KitError::Unchecked.into()),
            }
            let stamp = registry::check::stamp(person.now());
            let to = person
                .set_aside(&stamp)
                .map_err(|e| RecoveryError::Save(e.to_string()))?;
            person.at(KitStep::SetAside);
            capsule_core::log::line(&format!(
                "identity: the unused ID {existing} was set aside in {} for a recovery kit's",
                to.display()
            ));
        }
        let (restored, fresh) = person.restore(log, &seed)?;
        self.0.forget();
        let now = person.now();
        let words = words::encode(&fresh);
        let new = Kit {
            id: restored.id().to_string(),
            made: now,
            recovery: fingerprint(&fresh),
            log: restored.entries().to_vec(),
        };
        let reset = KitStatus {
            exported_at: Some(now),
            saved_at: None,
        };
        set_status(person.root(), reset).map_err(|e| RecoveryError::Save(e.to_string()))?;
        capsule_core::log::line(
            "identity: restored from a recovery kit; that kit is now spent and should be \
             destroyed once the new one is saved",
        );
        Ok(Restored {
            id: new.id.clone(),
            words,
            document: new.to_document(),
            kit_made: kit.made,
            note: restored_note(kit.made),
        })
    }

    /// The person said they saved the kit last exported.
    pub fn kit_saved(&self) -> Result<(), RecoveryError> {
        let person = &self.0.person;
        let _kit = person.kit_lock();
        let mut kept = status(person.root());
        if kept.exported_at.is_none() {
            return Err(RecoveryError::NotExported);
        }
        kept.saved_at = Some(person.now());
        set_status(person.root(), kept).map_err(|e| RecoveryError::Save(e.to_string()))
    }

    /// When the kit was last exported and saved.
    pub fn kit_status(&self) -> KitStatus {
        status(self.0.person.root())
    }

    /// Whether an export or a restore holds the kit's lock now, for tests
    /// acting at a fixed point.
    #[doc(hidden)]
    pub fn kit_busy(&self) -> bool {
        self.0.person.kit_busy()
    }
}

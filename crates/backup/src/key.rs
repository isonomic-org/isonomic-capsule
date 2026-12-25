// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The key a Capsule's backups are sealed with, and its copy beside them.
//!
//! The key is made at the first save and kept in the computer's key store
//! (`vault::names::backup_key`); it never crosses the wire. A copy goes in
//! the destination's note for the Capsule, sealed with a key derived from
//! the person's recovery kit ([`Seal`]). Another computer the kit is
//! restored on opens that copy; until then a restore there answers
//! `backup_key_missing`.

use std::sync::Arc;

use archive::ArchiveKey;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use vault::Vault;
use zeroize::Zeroizing;

/// The person's recovery kit, as far as backups need it. The engine's
/// identity gives it; the seed itself never comes here.
pub trait Seal: Send + Sync + 'static {
    /// The key for the kit the person holds now, and that kit's
    /// fingerprint. None while this computer holds no kit.
    fn current(&self) -> Option<(String, Zeroizing<[u8; 32]>)>;
    /// The key for the kit with fingerprint `kit`, if this computer has it:
    /// its own, or one restored here.
    fn of(&self, kit: &str) -> Option<Zeroizing<[u8; 32]>>;
}

/// No kit anywhere: backups are not sealed for another computer.
pub struct NoSeal;

impl Seal for NoSeal {
    fn current(&self) -> Option<(String, Zeroizing<[u8; 32]>)> {
        None
    }
    fn of(&self, _: &str) -> Option<Zeroizing<[u8; 32]>> {
        None
    }
}

/// The first key's number.
const FIRST: u32 = 1;
/// The note's own format, a draft as the archive's is.
const NOTE: u32 = 0;

/// This Capsule's key, made and kept on first use. `there` is the number
/// of the key the destination's newest snapshot of it is sealed with: a
/// key made anew (the key store lost the last one, or keeps keys in
/// memory) takes the next number, so it is never taken for that one.
pub(crate) fn own(
    vault: &Arc<dyn Vault>,
    capsule_id: &str,
    there: Option<u32>,
) -> Result<ArchiveKey, String> {
    let name = vault::names::backup_key(capsule_id);
    if let Some(kept) = vault.get(&name)? {
        return from_bytes(&kept).ok_or_else(|| "the backup key kept here is damaged".into());
    }
    let epoch = there.map_or(FIRST, |n| n.saturating_add(1));
    let key = ArchiveKey::generate(epoch).map_err(|e| e.to_string())?;
    let mut bytes = Zeroizing::new(Vec::with_capacity(36));
    bytes.extend_from_slice(&key.epoch().to_be_bytes());
    bytes.extend_from_slice(key.expose());
    vault.put_once(&name, &bytes)?;
    Ok(key)
}

/// This Capsule's key if it is kept already.
pub(crate) fn kept(vault: &Arc<dyn Vault>, capsule_id: &str) -> Option<ArchiveKey> {
    let kept = vault.get(&vault::names::backup_key(capsule_id)).ok()??;
    from_bytes(&kept)
}

fn from_bytes(kept: &[u8]) -> Option<ArchiveKey> {
    let epoch = u32::from_be_bytes(kept.get(..4)?.try_into().ok()?);
    let secret: [u8; 32] = kept.get(4..)?.try_into().ok()?;
    Some(ArchiveKey::new(epoch, secret))
}

/// The note at the destination: the key, sealed for one kit.
#[derive(Serialize, Deserialize)]
struct Note {
    note: u32,
    /// The key's number, as in its packs.
    epoch: u32,
    /// Names the key without giving it away: two keys of one number differ
    /// here.
    key: String,
    /// The kit's fingerprint, which a person can match with their kit.
    kit: String,
    nonce: String,
    sealed: String,
}

/// A name for `key` that says nothing about it.
fn named(key: &ArchiveKey) -> String {
    let mut text = b"isonomic backup key name".to_vec();
    text.extend_from_slice(key.expose());
    hex(&ring::digest::digest(&ring::digest::SHA256, &text).as_ref()[..16])
}

/// What the note binds the sealed key to.
fn aad(backup: &str, epoch: u32) -> Vec<u8> {
    format!("isonomic backup key note {NOTE} {backup} {epoch}").into_bytes()
}

fn cipher(key: &[u8; 32]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, key).expect("a 32-byte key"))
}

/// Whether the note `there` already holds `key` for the kit `kit`.
pub(crate) fn current(there: Option<&[u8]>, key: &ArchiveKey, kit: &str) -> bool {
    let note = there.and_then(|bytes| serde_json::from_slice::<Note>(bytes).ok());
    note.is_some_and(|n| {
        n.note == NOTE && n.epoch == key.epoch() && n.kit == kit && n.key == named(key)
    })
}

/// `key`, sealed for the kit `kit` with `seal`, as the note for `backup`.
pub(crate) fn seal(key: &ArchiveKey, kit: &str, seal: &[u8; 32], backup: &str) -> Vec<u8> {
    let mut nonce = [0u8; 12];
    SystemRandom::new()
        .fill(&mut nonce)
        .expect("the system gives random numbers");
    let mut sealed = key.expose().to_vec();
    cipher(seal)
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(aad(backup, key.epoch())),
            &mut sealed,
        )
        .expect("a small key seals");
    let note = Note {
        note: NOTE,
        epoch: key.epoch(),
        key: named(key),
        kit: kit.to_string(),
        nonce: hex(&nonce),
        sealed: hex(&sealed),
    };
    serde_json::to_vec(&note).expect("a note is JSON")
}

/// Why a note does not give the key.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Unsealed {
    /// No note, or one for a kit this computer does not hold.
    Missing,
    /// A note that is not whole, or a kit's key that does not open it.
    Damaged,
}

/// The key in the note for `backup`, if this computer holds its kit.
pub(crate) fn open(
    note: Option<&[u8]>,
    seals: &dyn Seal,
    backup: &str,
) -> Result<ArchiveKey, Unsealed> {
    let note: Note =
        serde_json::from_slice(note.ok_or(Unsealed::Missing)?).map_err(|_| Unsealed::Damaged)?;
    if note.note != NOTE {
        return Err(Unsealed::Damaged);
    }
    let seal = seals.of(&note.kit).ok_or(Unsealed::Missing)?;
    let nonce: [u8; 12] = unhex(&note.nonce)
        .and_then(|n| n.try_into().ok())
        .ok_or(Unsealed::Damaged)?;
    let mut sealed = Zeroizing::new(unhex(&note.sealed).ok_or(Unsealed::Damaged)?);
    let plain = cipher(&seal)
        .open_in_place(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(aad(backup, note.epoch)),
            &mut sealed,
        )
        .map_err(|_| Unsealed::Damaged)?;
    let secret: [u8; 32] = (&*plain).try_into().map_err(|_| Unsealed::Damaged)?;
    Ok(ArchiveKey::new(note.epoch, secret))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Kits(Vec<(String, [u8; 32])>);

    impl Seal for Kits {
        fn current(&self) -> Option<(String, Zeroizing<[u8; 32]>)> {
            let (kit, key) = self.0.first()?;
            Some((kit.clone(), Zeroizing::new(*key)))
        }
        fn of(&self, kit: &str) -> Option<Zeroizing<[u8; 32]>> {
            let found = self.0.iter().find(|(k, _)| k == kit)?;
            Some(Zeroizing::new(found.1))
        }
    }

    #[test]
    fn the_key_is_made_once_and_its_note_opens_only_with_its_kit_for_its_backup() {
        let vault: Arc<dyn Vault> = Arc::new(vault::MemoryVault::default());
        assert!(kept(&vault, "c1").is_none());
        let key = own(&vault, "c1", None).unwrap();
        let again = own(&vault, "c1", Some(7)).unwrap();
        assert_eq!(again.expose(), key.expose());
        assert_eq!(kept(&vault, "c1").unwrap().epoch(), FIRST);
        // Made anew beside a snapshot of another key: the next number.
        let lost: Arc<dyn Vault> = Arc::new(vault::MemoryVault::default());
        assert_eq!(own(&lost, "c1", Some(1)).unwrap().epoch(), 2);

        let note = seal(&key, "kit1", &[9; 32], "c1");
        assert!(current(Some(&note), &key, "kit1"));
        assert!(!current(Some(&note), &key, "kit2"));
        assert!(!current(None, &key, "kit1"));
        let other = ArchiveKey::generate(FIRST).unwrap();
        assert!(
            !current(Some(&note), &other, "kit1"),
            "another key of one number"
        );
        let text = String::from_utf8(note.clone()).unwrap();
        assert!(!text.contains(&hex(key.expose())), "the key is sealed");

        let holder = Kits(vec![("kit1".into(), [9; 32])]);
        let opened = open(Some(&note), &holder, "c1").unwrap();
        assert_eq!(opened.expose(), key.expose());
        assert_eq!(
            open(Some(&note), &holder, "c2").unwrap_err(),
            Unsealed::Damaged
        );
        let stranger = Kits(vec![("kit2".into(), [8; 32])]);
        assert_eq!(
            open(Some(&note), &stranger, "c1").unwrap_err(),
            Unsealed::Missing
        );
        let wrong = Kits(vec![("kit1".into(), [8; 32])]);
        assert_eq!(
            open(Some(&note), &wrong, "c1").unwrap_err(),
            Unsealed::Damaged
        );
        assert_eq!(open(None, &holder, "c1").unwrap_err(), Unsealed::Missing);
        assert_eq!(
            open(Some(b"{}"), &holder, "c1").unwrap_err(),
            Unsealed::Damaged
        );
    }
}

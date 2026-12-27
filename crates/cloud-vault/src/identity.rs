// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The two kinds of key that reach an account at Vault.
//!
//! - [`Opening`]: the key that opens the backup when no computer is left.
//!   It names the account's pointer, has the finder sealed to it, and signs
//!   for reads on a computer that isn't in the account. For now it comes
//!   from the person's recovery kit; opening by wallet or email sign-in
//!   takes its place once the identity service has it.
//! - [`Computer`]: this computer's own keys, from a seed it keeps in its key
//!   store. It is the account's one device.

use zeroize::Zeroizing;

use crate::keys::{derive, digest, Digest, Finder, Fingerprint, SignKey};
use crate::log::{Change, Commitment, Device, Entry, EntryBody, Role};
use crate::seal::OpenKey;

/// What an opening key is made from, as the identity library spells it.
const OPENING_SALT: &[u8] = b"isonomic-id/v1";
/// What this computer's keys are made from.
const COMPUTER_SALT: &[u8] = b"isonomic-capsule/cloud-vault/computer/v1";

/// The key that opens the backup without a computer.
pub struct Opening(Zeroizing<[u8; 32]>);

impl Opening {
    /// From the 32-byte secret the person's recovery kit gives backups.
    pub fn from_secret(secret: &[u8; 32]) -> Self {
        Self(Zeroizing::new(*secret))
    }

    fn derive(&self, info: &[u8]) -> Zeroizing<[u8; 32]> {
        derive(&self.0[..], OPENING_SALT, info)
    }

    /// The name the account's pointer is found under.
    pub fn lookup_name(&self) -> [u8; 32] {
        *self.derive(b"backup-find")
    }

    /// What the finder is sealed to.
    pub fn sealing(&self) -> OpenKey {
        OpenKey::from_seed(&self.derive(b"backup-wrap"))
    }

    /// Signs for reads on a computer that isn't in the account.
    pub fn authority(&self) -> SignKey {
        SignKey::from_seed(&self.derive(b"backup-auth"))
    }

    /// The recovery key at `index`, which the key log names.
    pub fn recovery(&self, index: u32) -> SignKey {
        let info = [&b"standin-recovery"[..], &index.to_be_bytes()].concat();
        SignKey::from_seed(&self.derive(&info))
    }
}

/// This computer at Vault.
pub struct Computer {
    seed: Zeroizing<[u8; 32]>,
    pub sign: SignKey,
    pub seal: OpenKey,
}

impl Computer {
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        let seed = Zeroizing::new(*seed);
        Self {
            sign: SignKey::from_seed(&derive(&seed[..], COMPUTER_SALT, b"sign")),
            seal: OpenKey::from_seed(&derive(&seed[..], COMPUTER_SALT, b"seal")),
            seed,
        }
    }

    /// The finder of the account this computer opens. Made from the seed,
    /// so a computer that keeps its seed finds its account again.
    pub fn finder(&self) -> Finder {
        Finder::new(*derive(&self.seed[..], COMPUTER_SALT, b"finder"))
    }

    pub fn print(&self) -> Fingerprint {
        self.sign.public().fingerprint()
    }

    pub fn device(&self) -> Device {
        Device {
            key: self.sign.public(),
            seal: self.seal.public(),
            phone: false,
        }
    }

    fn rotation(&self, turn: u32) -> SignKey {
        let info = [&b"rotation"[..], &turn.to_be_bytes()].concat();
        SignKey::from_seed(&derive(&self.seed[..], COMPUTER_SALT, &info))
    }

    /// The first entry of a key log with this computer alone in it, which
    /// names its next rotation key and the opening key's first recovery key.
    pub fn first_entry(&self, opening: &Opening) -> Entry {
        let nonce = derive(&self.seed[..], COMPUTER_SALT, b"nonce");
        let body = EntryBody {
            seq: 0,
            prev: Digest::default(),
            at: 0,
            nonce: nonce[..16].try_into().unwrap_or([0; 16]),
            changes: vec![Change::Add(self.device())],
            next: vec![
                Commitment {
                    key: self.rotation(0).public().fingerprint(),
                    role: Role::Device(self.print()),
                },
                Commitment {
                    key: opening.recovery(0).public().fingerprint(),
                    role: Role::Recovery,
                },
            ],
        };
        Entry::sign(body, &self.sign)
    }
}

/// The name of a Capsule at Vault: the digest of the engine's name for it.
pub fn capsule_id(name: &str) -> [u8; 32] {
    digest("isonomic-capsule/cloud-vault/capsule", name.as_bytes()).0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::Log;

    #[test]
    fn a_first_entry_reads_as_a_log_of_this_computer() {
        let computer = Computer::from_seed(&[4; 32]);
        let log = Log::read(&[computer.first_entry(&Opening::from_secret(&[5; 32]))]).unwrap();
        assert_eq!(
            log.devices.keys().copied().collect::<Vec<_>>(),
            vec![computer.print()]
        );
    }

    #[test]
    fn the_same_seed_finds_the_same_account() {
        let (a, b) = (Computer::from_seed(&[4; 32]), Computer::from_seed(&[4; 32]));
        assert_eq!(a.finder().leaf(), b.finder().leaf());
        assert_ne!(
            a.finder().leaf(),
            Computer::from_seed(&[6; 32]).finder().leaf()
        );
    }
}

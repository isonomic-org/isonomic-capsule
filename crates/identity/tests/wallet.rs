// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Linking a wallet in the person's key log: the keys the entry uses and
//! commits, and an attempt stopped part-way. Hermetic: in-memory stores.

use std::path::Path;
use std::sync::Arc;

use capsule_core::ManualClock;
use id_core::log::Role;
use id_core::{KeyAlg, PrincipalId, Signer};
use id_eth::{owner_message, EthKey};
use id_keys::{KeyHandle, KeyStore, MemoryKeyStore, StoredKey};
use identity::kit::{KitError, RecoveryError};
use identity::{Backend, IdentityService, LinkError, OpenBackend, Person};
use vault::{MemoryVault, Vault};

const CAPSULE: &str = "0123456789abcdef0123456789abcdef";

fn label(what: &str) -> KeyHandle {
    KeyHandle(format!("capsule/{CAPSULE}/person/{what}"))
}

struct Mac {
    dir: tempfile::TempDir,
    keys: Arc<dyn KeyStore>,
    secrets: Arc<dyn Vault>,
    person: Person,
}

fn mac() -> Mac {
    let dir = tempfile::tempdir().unwrap();
    let keys: Arc<dyn KeyStore> = Arc::new(MemoryKeyStore::new());
    let secrets: Arc<dyn Vault> = Arc::new(MemoryVault::default());
    let person = start(dir.path(), &keys, &secrets);
    Mac {
        dir,
        keys,
        secrets,
        person,
    }
}

/// The person of an engine started on the Capsule at `root`.
fn start(root: &Path, keys: &Arc<dyn KeyStore>, secrets: &Arc<dyn Vault>) -> Person {
    let (k, secrets) = (Arc::clone(keys), Arc::clone(secrets));
    let open: OpenBackend = Box::new(move || {
        Ok(Backend {
            keys: Arc::clone(&k),
            secrets: Arc::clone(&secrets),
            p256: identity::Protection::Memory,
        })
    });
    let clock = Arc::new(ManualClock::at(1_800_000_000));
    Person::new(root, CAPSULE, open, clock)
}

impl Mac {
    fn link(&self, wallet: &EthKey) -> Result<PrincipalId, LinkError> {
        let (id, _) = self.person.get().unwrap();
        let proof = wallet.sign_message(&owner_message(&id));
        self.person
            .link_wallet(&wallet.address(), &proof, &|_| Ok(()))
    }

    fn service(&self) -> IdentityService {
        IdentityService::new(start(self.dir.path(), &self.keys, &self.secrets))
    }

    fn state(&self) -> id_core::log::State {
        let (id, _) = self.person.get().unwrap();
        self.person.logs().state(&id).unwrap()
    }
}

#[test]
fn a_link_spends_one_rotation_key_and_leaves_the_kits() {
    let mac = mac();
    let (id, _) = mac.person.get().unwrap();
    let first = mac.state();
    let (one, two) = (EthKey::from_seed(&[1; 32]), EthKey::from_seed(&[2; 32]));
    let recovery = |s: &id_core::log::State| {
        let mut kit = s.next.iter().filter(|c| c.role == Role::Recovery);
        kit.next().unwrap().key
    };

    mac.link(&one).unwrap();
    assert_eq!(mac.person.wallet(), Ok(Some((id.clone(), one.address()))));
    assert!(mac.keys.public_key(&label("device-rotation")).is_err());
    // The same wallet again, or another, changes nothing.
    assert_eq!(mac.link(&one), Ok(id.clone()));
    assert!(matches!(mac.link(&two), Err(LinkError::OtherWallet(_))));
    assert_eq!(mac.person.wallet(), Ok(Some((id.clone(), one.address()))));

    let last = mac.state();
    assert_eq!((last.seq, last.id.clone()), (1, id));
    assert_eq!(recovery(&last), recovery(&first));
    assert_eq!((last.next.len(), last.keys), (2, first.keys));
    let kept = mac.keys.public_key(&label("device-rotation-1")).unwrap();
    assert!(last.next.iter().any(|c| c.key == kept.fingerprint()));
}

#[test]
fn a_fresh_key_left_by_a_stopped_attempt_is_used_again() {
    let mac = mac();
    mac.person.get().unwrap();
    let left = StoredKey::generate(
        Arc::clone(&mac.keys),
        KeyAlg::P256,
        &label("device-rotation-1").0,
    )
    .unwrap();
    mac.link(&EthKey::from_seed(&[1; 32])).unwrap();
    let fingerprint = left.public_key().fingerprint();
    assert!(mac.state().next.iter().any(|c| c.key == fingerprint));
}

#[test]
fn without_the_rotation_key_or_a_true_signature_nothing_changes() {
    let mac = mac();
    let wallet = EthKey::from_seed(&[1; 32]);
    mac.person.get().unwrap();
    let file = mac.dir.path().join("identity/person.log");
    let before = std::fs::read(&file).unwrap();
    let wrong = wallet.sign_message(b"something else");
    let refused = mac
        .person
        .link_wallet(&wallet.address(), &wrong, &|_| Ok(()));
    assert_eq!(refused, Err(LinkError::Proof));
    mac.keys.delete(&label("device-rotation")).unwrap();
    assert_eq!(mac.link(&wallet), Err(LinkError::NoRotationKey));
    assert_eq!(std::fs::read(&file).unwrap(), before);
}

#[test]
fn a_kit_never_sets_aside_an_id_linked_to_a_wallet() {
    let (mac, other) = (mac(), mac_with_id());
    mac.link(&EthKey::from_seed(&[1; 32])).unwrap();
    let kit = other.service().kit_export(true).unwrap();
    let refused = mac.service().kit_restore(&kit.document, &kit.words, true);
    let why = refused.err().unwrap();
    assert!(matches!(why, RecoveryError::Kit(KitError::Linked)), "{why}");
    assert!(mac.person.wallet().unwrap().is_some());
}

fn mac_with_id() -> Mac {
    let mac = mac();
    mac.person.get().unwrap();
    mac
}

/// The kit was saved before the wallet was linked, and only the ID's own
/// file is lost: the restore goes on from the log the Capsule still keeps,
/// also when a new, unused ID was made in between.
#[test]
fn an_older_kit_goes_on_from_the_longer_log_still_kept() {
    for replaces in [false, true] {
        let mac = mac_with_id();
        let kit = mac.service().kit_export(true).unwrap();
        let wallet = EthKey::from_seed(&[1; 32]);
        let id = mac.link(&wallet).unwrap();
        std::fs::remove_file(mac.dir.path().join("identity/person.log")).unwrap();

        let service = mac.service();
        if replaces {
            assert_ne!(service.person_id().unwrap(), id.to_string());
        }
        service
            .kit_restore(&kit.document, &kit.words, replaces)
            .unwrap();
        assert_eq!(
            service.wallet(),
            Ok(Some((id.to_string(), wallet.address())))
        );
        // The directory took the restored log: it knows the key that signs.
        let now = start(mac.dir.path(), &mac.keys, &mac.secrets);
        let (_, signing) = now.signer().unwrap();
        let state = now.logs().state(&id).unwrap();
        assert_eq!(state.seq, 2);
        assert!(state.keys.contains_key(&signing.public_key()));
        assert!(!mac.dir.path().join("identity/forks").exists());
    }
}

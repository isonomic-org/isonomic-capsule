// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The identity library's word on an account beside the own ID, as the
//! engine asks for it: two identities that share no key stand side by
//! side; one that shares a key, or is the own ID itself, is refused in
//! plain words.

use std::sync::Arc;

use iam_account::Email;
use id_core::log::{Commitment, Kind, Log, Op};
use id_core::{Digest, KeyAlg, PublicKey, Signer};
use id_keys::{KeyStore, MemoryKeyStore, StoredKey};

use super::{beside_check, may_stand_beside, Joining};
use crate::EmailError;

fn key(store: &Arc<dyn KeyStore>, label: &str) -> StoredKey {
    StoredKey::generate(Arc::clone(store), KeyAlg::P256, label).unwrap()
}

/// A log signed by `signer`, adding it and `also`.
fn log(store: &Arc<dyn KeyStore>, signer: &StoredKey, also: &[PublicKey]) -> Log {
    let rotation = key(
        store,
        &format!("{}-rotation", signer.public_key().fingerprint().to_hex()),
    );
    let mut ops = vec![Op::add(signer.public_key())];
    ops.extend(also.iter().cloned().map(Op::add));
    let next = vec![Commitment::device(&rotation.public_key())];
    Log::create(Kind::Person, None, ops, next, 100, signer).unwrap()
}

fn email() -> Joining<'static> {
    static ANA: std::sync::OnceLock<Email> = std::sync::OnceLock::new();
    let email = ANA.get_or_init(|| Email::parse("ana@home.test").unwrap());
    Joining::Email {
        email,
        managed: Digest::from_bytes([9; 32]),
    }
}

#[test]
fn two_identities_that_share_no_key_stand_side_by_side() {
    let store: Arc<dyn KeyStore> = Arc::new(MemoryKeyStore::new());
    let (own, joined) = (key(&store, "own"), key(&store, "joined"));
    let local = log(&store, &own, &[]);
    let account = log(&store, &joined, &[]);
    let both = beside_check(&local, &account, &email(), &joined.public_key()).unwrap();
    assert_eq!(both.kept().log.id(), local.id());
    assert_eq!(both.account().log.id(), account.id());
    assert!(may_stand_beside(&local, &account, &email()).is_ok());
}

#[test]
fn an_account_with_a_key_of_the_own_id_is_refused() {
    let store: Arc<dyn KeyStore> = Arc::new(MemoryKeyStore::new());
    let (own, joined) = (key(&store, "own"), key(&store, "joined"));
    let local = log(&store, &own, &[]);
    let account = log(&store, &joined, &[own.public_key()]);
    let refused = beside_check(&local, &account, &email(), &joined.public_key()).err();
    assert_eq!(refused, Some(EmailError::SharedKey));
    assert_eq!(
        may_stand_beside(&local, &account, &email()).err(),
        Some(EmailError::SharedKey)
    );
    assert!(EmailError::SharedKey.to_string().contains("share a key"));
}

#[test]
fn the_own_id_is_not_joined_beside_itself() {
    let store: Arc<dyn KeyStore> = Arc::new(MemoryKeyStore::new());
    let own = key(&store, "own");
    let local = log(&store, &own, &[]);
    let refused = beside_check(&local, &local, &email(), &own.public_key()).err();
    assert_eq!(refused, Some(EmailError::SameId));
    assert!(EmailError::SameId.to_string().contains("Sign in with it"));
}

#[test]
fn a_key_the_account_does_not_list_is_no_join() {
    let store: Arc<dyn KeyStore> = Arc::new(MemoryKeyStore::new());
    let (own, joined, other) = (key(&store, "own"), key(&store, "joined"), key(&store, "x"));
    let local = log(&store, &own, &[]);
    let account = log(&store, &joined, &[]);
    let refused = beside_check(&local, &account, &email(), &other.public_key()).err();
    assert!(matches!(refused, Some(EmailError::Entry(_))), "{refused:?}");
}

// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A made-up account for tests (feature `stand-in`): its computers, each
//! with a key from a seed, and a phone wallet that signs as scripted. The
//! computers in it share one [`Book`].

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use id_core::log::{Kind, State};
use id_core::{Digest, Error, KeyAlg, PrincipalId, PublicKey, Signer};
use id_eth::EthKey;
use isonomic_proto::account::{PairingState, PairingStep, WalletPairing};
use isonomic_proto::{ErrorCode, WireError};
use ring::signature::{Ed25519KeyPair, KeyPair};
use tokio::sync::watch;

use super::{Computer as Member, Member as Place, Owner, Phone, Signed};
use crate::BoxFuture;

/// When a pairing made here expires, in Unix seconds.
const EXPIRES_AT: u64 = 1_800_000_300;

/// A computer's key in a made-up account.
pub struct Key(Ed25519KeyPair);

impl Key {
    pub fn new(n: u8) -> Self {
        Key(Ed25519KeyPair::from_seed_unchecked(&[n; 32]).unwrap())
    }
}

impl Signer for Key {
    fn public_key(&self) -> PublicKey {
        PublicKey::new(KeyAlg::Ed25519, self.0.public_key().as_ref().to_vec()).unwrap()
    }
    fn sign(&self, framed: &[u8]) -> Result<Vec<u8>, Error> {
        Ok(self.0.sign(framed).as_ref().to_vec())
    }
}

/// How the phone wallet signs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wallet {
    /// The owner wallet, the same way each time.
    Owner,
    /// Another wallet than the owner.
    Other,
    /// A contract wallet: no 65-byte signature.
    Contract,
    /// Its second signature differs from its first.
    Unsteady,
}

/// The owner wallet's key.
pub fn owner_key() -> EthKey {
    EthKey::from_seed(&[7; 32])
}

pub const CHAIN: u64 = 31337;

/// A made-up account: its computers (key seed, entry that added it, when),
/// whether a phone wallet owns it, and how that wallet signs. Shared by
/// the computers in it.
pub struct Book {
    pub computers: Vec<(u8, u64, u64)>,
    pub owned: bool,
    pub wallet: Wallet,
    /// What each approval asked: false refuses it.
    pub confirms: bool,
    pub asked: Vec<String>,
}

pub type Shared = Arc<Mutex<Book>>;

/// An account of `computers`, owned by the phone wallet if `owned`.
pub fn account(owned: bool, computers: Vec<(u8, u64, u64)>) -> Shared {
    Arc::new(Mutex::new(Book {
        computers,
        owned,
        wallet: Wallet::Owner,
        confirms: true,
        asked: Vec::new(),
    }))
}

/// One computer's view of a made-up account.
pub struct Account {
    pub book: Shared,
    pub seed: u8,
}

pub fn fingerprint(seed: u8) -> String {
    Key::new(seed).public_key().fingerprint().to_hex()
}

impl super::Account for Account {
    fn member(&self) -> Result<Place, String> {
        let book = self.book.lock().unwrap();
        let this = Key::new(self.seed).public_key();
        let computers: Vec<Member> = book
            .computers
            .iter()
            .zip(1..)
            .map(|(&(seed, added_in, added_at), number)| {
                let key = Key::new(seed).public_key();
                Member {
                    name: match key == this {
                        true => "This computer".to_string(),
                        false => format!("Computer {number}"),
                    },
                    key,
                    added_in,
                    added_at,
                }
            })
            .collect();
        let keys: BTreeMap<_, _> = computers.iter().map(|c| (c.key.clone(), None)).collect();
        Ok(Place {
            state: State {
                id: PrincipalId::new("did:iso:test").unwrap(),
                kind: Kind::Person,
                controller: None,
                keys,
                next: Vec::new(),
                bindings: BTreeMap::new(),
                owners: Default::default(),
                head: Digest::of("test", b"head"),
                seq: 0,
                at: 0,
            },
            this: Arc::new(Key::new(self.seed)),
            computers,
        })
    }

    fn owner(&self) -> Result<Option<Owner>, String> {
        let owned = self.book.lock().unwrap().owned;
        Ok(owned.then(|| Owner {
            wallet: owner_key().address(),
            chain_id: CHAIN,
        }))
    }

    fn sign(&self, message: Vec<u8>, times: u8) -> BoxFuture<'_, Result<Phone, WireError>> {
        let wallet = self.book.lock().unwrap().wallet;
        Box::pin(async move {
            let key = match wallet {
                Wallet::Other => EthKey::from_seed(&[8; 32]),
                _ => owner_key(),
            };
            let signatures = (0..times)
                .map(|n| match wallet {
                    Wallet::Contract => vec![1; 96],
                    Wallet::Unsteady if n == 1 => key.sign_message(&[&message[..], b"!"].concat()),
                    _ => key.sign_message(&message),
                })
                .collect();
            let first = PairingStep {
                step: 1,
                state: PairingState::Waiting,
            };
            let (_tell, steps) = watch::channel((first, 0));
            let signed = Signed {
                wallet: key.address(),
                signatures,
            };
            Ok(Phone {
                pairing: WalletPairing {
                    session: "s1".into(),
                    uri: "wc:made-up".into(),
                    expires_at: EXPIRES_AT,
                    computer_name: "Mac".into(),
                    fingerprint: fingerprint(self.seed),
                },
                steps,
                answer: Box::pin(async move { Ok(signed) }),
            })
        })
    }

    fn confirm(&self, reason: String) -> BoxFuture<'_, Result<(), WireError>> {
        let mut book = self.book.lock().unwrap();
        book.asked.push(reason);
        let answer = match book.confirms {
            true => Ok(()),
            false => Err(WireError::new(ErrorCode::AccountRefused, "You cancelled.")),
        };
        Box::pin(async move { answer })
    }
}

// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A made-up account for tests (feature `stand-in`): its computers, each
//! with a key from a seed, its key log, and a phone wallet that signs as
//! scripted. The computers in it share one [`Book`].
//!
//! The key log is a real one, made at its first use: the first computer
//! makes it and binds the owner wallet if there is one, and it follows the
//! account's computers as they change; [`join_by_wallet`] lets one in on
//! the owner wallet's word instead, as a computer is let in after every
//! other is lost.

use std::sync::{Arc, Mutex};

use id_core::log::{Commitment, Kind, Log, Op, Vouch};
use id_core::{Error, KeyAlg, PublicKey, Signer};
use id_eth::{EthKey, WalletJoin};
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

    /// The rotation key computer `n` signs its `turn`th entry with.
    fn rotation(n: u8, turn: u32) -> Self {
        let seed = ring::digest::digest(
            &ring::digest::SHA256,
            &[&[n][..], &turn.to_be_bytes()].concat(),
        );
        Key(Ed25519KeyPair::from_seed_unchecked(seed.as_ref()).unwrap())
    }

    fn commitment(n: u8, turn: u32) -> Commitment {
        Commitment::device(&Self::rotation(n, turn).public_key())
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

pub const CHAIN: u64 = 31337;

/// A made-up account: its computers (key seed, entry that added it),
/// whether a phone wallet owns it, and how that wallet signs. Shared by
/// the computers in it.
pub struct Book {
    pub computers: Vec<(u8, u64)>,
    pub owned: bool,
    /// The seed of the owner wallet's key.
    pub owner: [u8; 32],
    pub wallet: Wallet,
    /// What each approval asked: false refuses it.
    pub confirms: bool,
    pub asked: Vec<String>,
    /// The key log, once a computer asked for it.
    log: Option<Made>,
}

pub type Shared = Arc<Mutex<Book>>;

/// An account of `computers`, owned by the phone wallet if `owned`.
pub fn account(owned: bool, computers: Vec<(u8, u64)>) -> Shared {
    Arc::new(Mutex::new(Book {
        computers,
        owned,
        owner: [7; 32],
        wallet: Wallet::Owner,
        confirms: true,
        asked: Vec::new(),
        log: None,
    }))
}

const CHECKS: &[&dyn id_core::log::BindingCheck] = &[&id_eth::EthBinding];

fn now() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |d| d.as_secs())
}

/// A key log made here: the first computer appends to it with its next
/// rotation key.
struct Made {
    log: Log,
    first: u8,
    turn: u32,
}

impl Made {
    fn new(first: u8, owner: Option<EthKey>) -> Self {
        let add = vec![Op::add(Key::new(first).public_key())];
        let next = vec![Key::commitment(first, 0)];
        let log = Log::create(Kind::Person, None, add, next, now(), &Key::new(first));
        let mut made = Self {
            log: log.unwrap(),
            first,
            turn: 0,
        };
        if let Some(owner) = owner {
            let id = made.log.state().id.clone();
            made.append(vec![Op::Bind(owner.bind_owner(&id))]);
        }
        made
    }

    /// Adds the computers that are not in the log yet, and removes the
    /// ones no longer in the account.
    fn follow(&mut self, computers: &[(u8, u64)]) {
        let keys: Vec<PublicKey> = computers
            .iter()
            .map(|&(seed, _)| Key::new(seed).public_key())
            .collect();
        let held = &self.log.state().keys;
        let gone = held.keys().filter(|key| !keys.contains(key));
        let mut ops: Vec<Op> = gone.cloned().map(Op::RemoveKey).collect();
        let new = keys.iter().filter(|key| !held.contains_key(key));
        ops.extend(new.cloned().map(Op::add));
        if !ops.is_empty() {
            self.append(ops);
        }
    }

    fn append(&mut self, ops: Vec<Op>) {
        let used = Key::commitment(self.first, self.turn);
        let mut next = self.log.state().next.clone();
        next.retain(|c| *c != used);
        next.push(Key::commitment(self.first, self.turn + 1));
        let at = now().max(self.log.state().at);
        let rotation = Key::rotation(self.first, self.turn);
        self.log.append(ops, next, at, &rotation, CHECKS).unwrap();
        self.turn += 1;
    }
}

impl Book {
    /// The owner wallet's key.
    pub fn owner_key(&self) -> EthKey {
        EthKey::from_seed(&self.owner)
    }

    /// The key log, made at its first use and kept to the computers.
    fn log(&mut self) -> &mut Log {
        let owner = self.owned.then(|| self.owner_key());
        let computers = &self.computers;
        let made = self
            .log
            .get_or_insert_with(|| Made::new(computers[0].0, owner));
        made.follow(computers);
        &mut made.log
    }
}

/// Lets computer `seed` into the account on the owner wallet's word, as
/// the newest computer, and gives the entry's number.
pub fn join_by_wallet(book: &Shared, seed: u8) -> u64 {
    let mut book = book.lock().unwrap();
    let owner = book.owner_key();
    let log = book.log();
    let state = log.state().clone();
    let at = now().max(state.at);
    let join = WalletJoin {
        account: owner.address(),
        wallet: owner.address(),
        identity: state.id.clone(),
        device_key: Key::new(seed).public_key(),
        rotation_key: Key::commitment(seed, 0).key,
        seq: state.seq + 1,
        deadline: at + 600,
        chain_id: CHAIN,
    };
    let vouch = Vouch {
        scheme: id_eth::SCHEME.to_owned(),
        account: join.account.to_vec(),
        deadline: join.deadline,
        chain_id: join.chain_id,
        proof: owner.sign_message(&join.message()),
    };
    log.append_vouched(join.rotation_key, vouch, at, &Key::new(seed), CHECKS)
        .unwrap();
    book.computers.push((seed, join.seq));
    join.seq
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
        let mut book = self.book.lock().unwrap();
        let this = Key::new(self.seed).public_key();
        let computers: Vec<Member> = book
            .computers
            .iter()
            .zip(1..)
            .map(|(&(seed, added_in), number)| {
                let key = Key::new(seed).public_key();
                Member {
                    name: match key == this {
                        true => "This computer".to_string(),
                        false => format!("Computer {number}"),
                    },
                    key,
                    added_in,
                }
            })
            .collect();
        let log = book.log();
        Ok(Place {
            state: log.state().clone(),
            log: log.entries().to_vec(),
            this: Arc::new(Key::new(self.seed)),
            computers,
        })
    }

    fn owner(&self) -> Result<Option<Owner>, String> {
        let book = self.book.lock().unwrap();
        Ok(book.owned.then(|| Owner {
            wallet: book.owner_key().address(),
            chain_id: CHAIN,
        }))
    }

    fn sign(&self, message: Vec<u8>, times: u8) -> BoxFuture<'_, Result<Phone, WireError>> {
        let (wallet, owner) = {
            let book = self.book.lock().unwrap();
            (book.wallet, book.owner_key())
        };
        Box::pin(async move {
            let key = match wallet {
                Wallet::Other => EthKey::from_seed(&[8; 32]),
                _ => owner,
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

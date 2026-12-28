// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A wallet served as the broker asks it, with the account, the switch,
//! the person's touch and the chain's sender all scripted.

#![allow(dead_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use broker::Wallet as _;
use capsule_core::ManualClock;
use isonomic_proto::account::{Account, AccountChange, AccountKind, Anchor, ChangeKind};
use isonomic_proto::wallet::{ChainCall, Request, RequestId, WalletChange};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};
use tokio::sync::broadcast;
use wallet::{
    AccountSource, Confirmed, Holder, Presence, SendError, Sender, StandInPresence, Wallet, Wire,
};

pub const ADDRESS: &str = "0x8c2f00000000000000000000000000000000beef";
pub const TO: &str = "0x00000000000000000000000000000000000a11ce";
pub const NOW: i64 = 1_800_000_000;
pub const APP: &str = "com.example.shop";

/// The account signed in now, which a test changes.
#[derive(Default)]
pub struct Signed(Mutex<Option<Holder>>);

impl Signed {
    pub fn set(&self, holder: Option<Holder>) {
        *self.0.lock().unwrap() = holder;
    }
}

impl AccountSource for Signed {
    fn holder(&self) -> Result<Option<Holder>, String> {
        Ok(self.0.lock().unwrap().clone())
    }
}

/// The built-in wallet: its address isn't known yet.
pub fn built_in() -> Holder {
    Holder {
        account: "isonomic-id-1".into(),
        address: None,
        built_in: true,
        key_store: Some(isonomic_proto::account::KeyStore::SecureChip),
    }
}

/// A phone wallet's account at [`ADDRESS`].
pub fn phone() -> Holder {
    Holder {
        account: ADDRESS.into(),
        address: account::parse_address(ADDRESS),
        built_in: false,
        key_store: None,
    }
}

/// A sender that sends what it is given, or refuses when not `ready`.
#[derive(Default)]
pub struct StandInSender {
    pub down: AtomicBool,
    pub sent: Mutex<Vec<Vec<ChainCall>>>,
}

impl Sender for StandInSender {
    fn ready(&self) -> Result<(), SendError> {
        match self.down.load(Ordering::SeqCst) {
            true => Err(SendError::Unavailable("the bundler is down".into())),
            false => Ok(()),
        }
    }

    fn send(&self, confirmed: Confirmed) -> Result<String, SendError> {
        let mut sent = self.sent.lock().unwrap();
        sent.push(confirmed.operation().calls.clone());
        Ok(format!("0xop{}", sent.len()))
    }
}

pub struct Served {
    pub wire: Wire,
    pub account: Arc<Signed>,
    pub online: Arc<AtomicBool>,
    pub sender: Arc<StandInSender>,
    pub account_changes: broadcast::Sender<AccountChange>,
}

/// A wallet for `holder`, asking the person with `presence`, sending with
/// a stand-in, with no chain set up.
pub fn served(holder: Option<Holder>, presence: Arc<dyn Presence>) -> Served {
    let account = Arc::new(Signed::default());
    account.set(holder);
    let online = Arc::new(AtomicBool::new(true));
    let on = Arc::clone(&online);
    let wallet = Wallet::new(
        presence,
        account.clone(),
        None,
        Arc::new(move || on.load(Ordering::SeqCst)),
    );
    let sender = Arc::new(StandInSender::default());
    let clock = Arc::new(ManualClock::at(NOW));
    let wire = Wire::new(wallet, sender.clone(), clock);
    let account_changes = broadcast::channel(8).0;
    wire.follow(account_changes.subscribe());
    Served {
        wire,
        account,
        online,
        sender,
        account_changes,
    }
}

/// A touch that is always given.
pub fn yes() -> Arc<StandInPresence> {
    Arc::new(StandInPresence::answering((0..8).map(|_| Ok(()))))
}

pub fn send(value: &str) -> Request {
    Request {
        calls: vec![ChainCall {
            to: TO.into(),
            value: value.into(),
            data: String::new(),
        }],
        reason: "Pay for the order".into(),
    }
}

pub fn id(id: &str) -> RequestId {
    RequestId { id: id.into() }
}

impl Served {
    pub async fn call(&self, app: Option<&str>, call: Call) -> Result<Reply, WireError> {
        self.wire.call(app.map(str::to_string), call).await
    }

    /// Ask for `request` from `app` (`None`: the window); its id.
    pub async fn ask(&self, app: Option<&str>, request: Request) -> String {
        match self.call(app, Call::WalletRequest(request)).await {
            Ok(Reply::WalletRequest(RequestId { id })) => id,
            other => panic!("{other:?}"),
        }
    }

    pub fn changes(&self) -> broadcast::Receiver<WalletChange> {
        self.wire.changes().unwrap()
    }

    /// The account left this computer.
    pub fn sign_out(&self) {
        self.account.set(None);
        let _ = self.account_changes.send(AccountChange {
            what: ChangeKind::SignedOut,
            device: None,
            account: Account {
                address: "local".into(),
                kind: AccountKind::Local,
                deployed: false,
                anchor: Anchor::NotAnchored,
                created: 0,
            },
        });
    }
}

/// The error code of `answer`, which must be an error.
pub fn code(answer: Result<Reply, WireError>) -> ErrorCode {
    answer.expect_err("an error").code
}

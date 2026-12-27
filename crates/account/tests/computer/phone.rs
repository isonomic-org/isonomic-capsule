// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A phone wallet for the tests: the stand-in WalletConnect relay and the
//! stand-in phone, both on 127.0.0.1, and waits that end by hand.

use std::sync::Arc;
use std::time::Duration;

use account::{PhonePairing, PhoneSetup, PhoneStatus, PhoneStep, Purpose};
use id_eth::EthKey;
use tokio::sync::watch;
use walletconnect::stand_in::{Phone, Reply, Seen, StandInRelay};
use walletconnect::Metadata;

use super::{hex, Computer, NOW};

pub const PROJECT: &str = "0123456789abcdef0123456789abcdef";

/// Ends every wait when told to.
#[derive(Clone)]
pub struct Timer(watch::Sender<bool>);

impl Timer {
    pub fn new() -> Self {
        Self(watch::Sender::new(false))
    }

    pub fn fire(&self) {
        self.0.send_replace(true);
    }
}

pub fn setup(relay: &str, project: Option<&str>, timer: &Timer) -> PhoneSetup {
    let fired = timer.0.clone();
    PhoneSetup {
        relay: relay.to_string(),
        project_id: project.map(String::from),
        metadata: Metadata {
            name: "Isonomic Desktop".into(),
            description: "Test".into(),
            url: "https://isonomic.example".into(),
            icons: vec![],
        },
        computer_name: "Ana's Mac".into(),
        wait: Arc::new(move |_: Duration| {
            let mut fired = fired.subscribe();
            Box::pin(async move {
                let _ = fired.wait_for(|f| *f).await;
            })
        }),
    }
}

pub fn phone(key: &EthKey, reply: Reply) -> Phone {
    Phone {
        address: hex(&key.address()),
        name: "Test Wallet".into(),
        chains: vec!["eip155:1".into()],
        connects: true,
        reply,
    }
}

pub fn signs(seed: [u8; 32]) -> Reply {
    Reply::Sign(Arc::new(move |m| EthKey::from_seed(&seed).sign_message(m)))
}

pub struct Rig {
    pub relay: StandInRelay,
    pub timer: Timer,
}

impl Rig {
    pub async fn new() -> Self {
        Self {
            relay: StandInRelay::start(PROJECT).await,
            timer: Timer::new(),
        }
    }

    pub fn serve(&self, computer: &Computer) {
        computer
            .accounts
            .serve_phone(setup(&self.relay.url, Some(PROJECT), &self.timer));
    }

    /// `phone` scans the code of a sign-in for `purpose`; every state told,
    /// and what the phone saw.
    pub async fn run(
        &self,
        computer: &Computer,
        purpose: Purpose,
        phone: Phone,
    ) -> (PhonePairing, Vec<PhoneStatus>, Seen) {
        let pairing = computer.accounts.phone_begin(purpose).await.unwrap();
        let scanned = phone.scan(&self.relay.url, PROJECT, &pairing.uri, NOW as u64);
        let states = told(computer, &pairing.session).await;
        (pairing, states, scanned.await.unwrap().unwrap())
    }
}

/// Every state of `session` up to its end, each step after the last.
pub async fn told(computer: &Computer, session: &str) -> Vec<PhoneStatus> {
    let mut states: Vec<PhoneStatus> = Vec::new();
    loop {
        let after = u32::try_from(states.len()).unwrap();
        let step = status(&computer.accounts, session, Some(after)).await;
        assert_eq!(step.step, after + 1, "{step:?}");
        let ended = step.state.ended();
        states.push(step.state);
        if ended {
            return states;
        }
    }
}

/// The step `after` asks of `session`, which is known.
pub async fn status(accounts: &account::Accounts, session: &str, after: Option<u32>) -> PhoneStep {
    let found = accounts.phone_status(session, after).await;
    found.expect("a known pairing")
}

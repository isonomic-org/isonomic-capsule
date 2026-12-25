// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing in with a phone wallet by QR code, through the stand-in
//! WalletConnect relay and the stand-in phone, both on 127.0.0.1. The
//! sign-in service is the tests' in memory; the waits end by hand.

mod computer;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use account::phone::{CONTRACT_WALLET, WRONG_SIGNER};
use account::{PhoneError, PhonePairing, PhoneSetup, PhoneStatus, Purpose, Way};
use broker::Account as _;
use computer::{hex, Computer, NOW};
use id_eth::EthKey;
use tokio::sync::watch;
use walletconnect::stand_in::{Phone, Reply, Seen, StandInRelay};
use walletconnect::Metadata;

const PROJECT: &str = "0123456789abcdef0123456789abcdef";

/// Ends every wait when told to.
#[derive(Clone)]
struct Timer(watch::Sender<bool>);

impl Timer {
    fn new() -> Self {
        Self(watch::Sender::new(false))
    }

    fn fire(&self) {
        self.0.send_replace(true);
    }
}

fn setup(relay: &str, project: Option<&str>, timer: &Timer) -> PhoneSetup {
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

fn phone(key: &EthKey, reply: Reply) -> Phone {
    Phone {
        address: hex(&key.address()),
        name: "Test Wallet".into(),
        chains: vec!["eip155:1".into()],
        connects: true,
        reply,
    }
}

fn signs(seed: [u8; 32]) -> Reply {
    Reply::Sign(Arc::new(move |m| EthKey::from_seed(&seed).sign_message(m)))
}

struct Rig {
    relay: StandInRelay,
    timer: Timer,
}

impl Rig {
    async fn new() -> Self {
        Self {
            relay: StandInRelay::start(PROJECT).await,
            timer: Timer::new(),
        }
    }

    fn serve(&self, computer: &Computer) {
        computer
            .accounts
            .serve_phone(setup(&self.relay.url, Some(PROJECT), &self.timer));
    }

    /// `phone` scans the code of a sign-in for `purpose`; every state told,
    /// and what the phone saw.
    async fn run(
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

/// Every state of `session` up to its end.
async fn told(computer: &Computer, session: &str) -> Vec<PhoneStatus> {
    let mut states = Vec::new();
    loop {
        let state = computer.accounts.phone_status(session).await;
        let ended = !matches!(
            state,
            PhoneStatus::Waiting | PhoneStatus::Connected { .. } | PhoneStatus::Signing
        );
        states.push(state);
        if ended {
            return states;
        }
    }
}

#[tokio::test]
async fn a_phone_wallet_makes_an_account_and_the_session_ends() {
    let (rig, computer) = (Rig::new().await, Computer::new());
    rig.serve(&computer);
    let key = EthKey::from_seed(&[7; 32]);
    let mut changes = computer.wire.changes().unwrap();
    let (pairing, states, seen) = rig
        .run(&computer, Purpose::SignUp, phone(&key, signs([7; 32])))
        .await;

    assert!(pairing.uri.starts_with("wc:") && pairing.uri.contains("symKey="));
    assert_eq!(pairing.expires_at, NOW as u64 + 300);
    assert_eq!(pairing.computer_name, "Ana's Mac");
    let devices = computer.identity.computers().unwrap();
    assert_eq!(pairing.fingerprint, devices.iter().find(|d| d.2).unwrap().0);

    let wallet = hex(&key.address());
    let account = computer.accounts.account().unwrap().unwrap();
    assert_eq!(
        (account.way, account.wallet.as_ref()),
        (Way::Wallet, Some(&wallet))
    );
    assert_eq!(
        states,
        [
            PhoneStatus::Waiting,
            PhoneStatus::Connected {
                wallet: wallet.clone(),
                wallet_name: "Test Wallet".into()
            },
            PhoneStatus::Signing,
            PhoneStatus::Done {
                account: account.clone()
            },
        ]
    );
    // The page's owner message, for this computer's ID; then nothing
    // stays connected.
    let id = computer.identity.person_id().unwrap();
    let owner = format!("Isonomic ID binding v1\n{id}\nThis wallet may add computers");
    assert_eq!(String::from_utf8(seen.message).unwrap(), owner);
    assert!(seen.deleted && seen.settle_taken);
    assert_eq!(
        seen.proposal["proposer"]["metadata"]["name"],
        "Isonomic Desktop"
    );
    // Told to the window, as a sign-in on the page is; the end stays told.
    assert_eq!(
        changes.try_recv().unwrap().what,
        isonomic_proto::account::ChangeKind::SignedIn
    );
    assert!(matches!(
        computer.accounts.phone_status(&pairing.session).await,
        PhoneStatus::Done { .. }
    ));
    assert_eq!(
        computer.accounts.phone_status("another").await,
        PhoneStatus::Expired
    );
    // Signed in: no second one starts.
    assert_eq!(
        computer.accounts.phone_begin(Purpose::SignUp).await,
        Err(PhoneError::SignedIn)
    );
}

#[tokio::test]
async fn a_second_computer_joins_with_the_join_message() {
    let rig = Rig::new().await;
    let first = Computer::new();
    rig.serve(&first);
    let key = EthKey::from_seed(&[7; 32]);
    let (_, states, _) = rig
        .run(&first, Purpose::SignUp, phone(&key, signs([7; 32])))
        .await;
    assert!(matches!(states.last(), Some(PhoneStatus::Done { .. })));

    let second = first.another();
    rig.serve(&second);
    let (_, states, seen) = rig
        .run(&second, Purpose::Join, phone(&key, signs([7; 32])))
        .await;
    let Some(PhoneStatus::Done { account }) = states.last() else {
        panic!("joined: {states:?}");
    };
    assert_eq!(account.wallet, Some(hex(&key.address())));
    let message = String::from_utf8(seen.message).unwrap();
    assert!(message.starts_with(id_eth::WALLET_JOIN_HEADER), "{message}");
    assert!(message.contains("Valid until: ") && message.contains("Chain: 31337"));
    assert_eq!(second.identity.computers().unwrap().len(), 2);

    // A wallet with no account has nothing to join.
    let third = first.another();
    rig.serve(&third);
    let other = EthKey::from_seed(&[8; 32]);
    let (_, states, seen) = rig
        .run(&third, Purpose::Join, phone(&other, signs([8; 32])))
        .await;
    assert!(
        matches!(states.last(), Some(PhoneStatus::Refused { why }) if why.contains("no Isonomic Account"))
    );
    assert!(
        seen.message.is_empty() && seen.deleted,
        "nothing asked, and the session ended"
    );
    assert_eq!(third.accounts.account().unwrap(), None);
}

#[tokio::test]
async fn turned_down_on_the_phone_is_declined() {
    let (rig, computer) = (Rig::new().await, Computer::new());
    rig.serve(&computer);
    let key = EthKey::from_seed(&[7; 32]);
    let mut never = phone(&key, signs([7; 32]));
    never.connects = false;
    let (_, states, _) = rig.run(&computer, Purpose::SignUp, never).await;
    assert_eq!(states, [PhoneStatus::Waiting, PhoneStatus::Declined]);
    for reply in [Reply::Refuse, Reply::Disconnect] {
        let (_, states, _) = rig
            .run(&computer, Purpose::SignUp, phone(&key, reply))
            .await;
        assert_eq!(states.last(), Some(&PhoneStatus::Declined));
    }
    assert_eq!(computer.accounts.account().unwrap(), None);
}

#[tokio::test]
async fn a_code_nobody_scans_expires_and_one_cancelled_is_declined() {
    let (rig, computer) = (Rig::new().await, Computer::new());
    rig.serve(&computer);
    let pairing = computer
        .accounts
        .phone_begin(Purpose::SignUp)
        .await
        .unwrap();
    assert_eq!(
        computer.accounts.phone_status(&pairing.session).await,
        PhoneStatus::Waiting
    );
    rig.timer.fire();
    assert_eq!(
        computer.accounts.phone_status(&pairing.session).await,
        PhoneStatus::Expired
    );

    let (rig, computer) = (Rig::new().await, Computer::new());
    rig.serve(&computer);
    let first = computer
        .accounts
        .phone_begin(Purpose::SignUp)
        .await
        .unwrap();
    // A new one replaces it.
    let pairing = computer
        .accounts
        .phone_begin(Purpose::SignUp)
        .await
        .unwrap();
    assert_eq!(
        computer.accounts.phone_status(&first.session).await,
        PhoneStatus::Expired
    );
    let waiting = {
        let accounts = Arc::clone(&computer.accounts);
        let session = pairing.session.clone();
        tokio::spawn(async move { told_of(&accounts, &session).await })
    };
    computer.accounts.phone_cancel(&pairing.session);
    assert_eq!(
        waiting.await.unwrap(),
        [PhoneStatus::Waiting, PhoneStatus::Declined]
    );
    assert_eq!(computer.accounts.account().unwrap(), None);
}

async fn told_of(accounts: &account::Accounts, session: &str) -> Vec<PhoneStatus> {
    let mut states = vec![accounts.phone_status(session).await];
    states.push(accounts.phone_status(session).await);
    states
}

#[tokio::test]
async fn another_key_and_a_contract_wallet_are_refused() {
    let (rig, computer) = (Rig::new().await, Computer::new());
    rig.serve(&computer);
    let key = EthKey::from_seed(&[7; 32]);
    let (_, states, seen) = rig
        .run(&computer, Purpose::SignUp, phone(&key, signs([9; 32])))
        .await;
    assert_eq!(
        states.last(),
        Some(&PhoneStatus::Refused {
            why: WRONG_SIGNER.into()
        })
    );
    assert!(seen.deleted);
    // An ERC-6492 style signature, longer than a key's.
    let wrapped = Reply::Bytes(vec![0x64; 65 * 3 + 32]);
    let (_, states, _) = rig
        .run(&computer, Purpose::SignUp, phone(&key, wrapped))
        .await;
    assert_eq!(
        states.last(),
        Some(&PhoneStatus::Refused {
            why: CONTRACT_WALLET.into()
        })
    );
    assert_eq!(computer.accounts.account().unwrap(), None);
}

#[tokio::test]
async fn no_relay_no_project_id_or_only_this_device_is_said_at_once() {
    let (rig, computer) = (Rig::new().await, Computer::new());
    // Not served at all, then served with no project ID.
    assert_eq!(
        computer.accounts.phone_begin(Purpose::SignUp).await,
        Err(PhoneError::NotSetUp)
    );
    computer
        .accounts
        .serve_phone(setup(&rig.relay.url, None, &rig.timer));
    assert_eq!(
        computer.accounts.phone_begin(Purpose::SignUp).await,
        Err(PhoneError::NotSetUp)
    );

    let computer = Computer::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed = format!("ws://127.0.0.1:{}", listener.local_addr().unwrap().port());
    drop(listener);
    computer
        .accounts
        .serve_phone(setup(&closed, Some(PROJECT), &rig.timer));
    let away = computer.accounts.phone_begin(Purpose::SignUp).await;
    assert!(
        matches!(&away, Err(PhoneError::Failed(why)) if why.contains("can't be reached")),
        "{away:?}"
    );

    let computer = Computer::new();
    rig.serve(&computer);
    computer.network.store(false, Ordering::SeqCst);
    assert_eq!(
        computer.accounts.phone_begin(Purpose::SignUp).await,
        Err(PhoneError::RemoteOff)
    );
    computer.network.store(true, Ordering::SeqCst);
    let link = computer.accounts.phone_begin(Purpose::Link).await;
    assert!(matches!(link, Err(PhoneError::NotSupported(_))));
    assert_eq!(rig.relay.connections(), (0, 0), "nothing reached the relay");
}

#[tokio::test]
async fn cancelled_while_signing_the_wallet_is_told_the_session_ended() {
    let (rig, computer) = (Rig::new().await, Computer::new());
    rig.serve(&computer);
    let key = EthKey::from_seed(&[7; 32]);
    let pairing = computer
        .accounts
        .phone_begin(Purpose::SignUp)
        .await
        .unwrap();
    let scanned = phone(&key, Reply::Never).scan(&rig.relay.url, PROJECT, &pairing.uri, NOW as u64);
    loop {
        let state = computer.accounts.phone_status(&pairing.session).await;
        if state == PhoneStatus::Signing {
            break;
        }
        assert!(
            matches!(state, PhoneStatus::Waiting | PhoneStatus::Connected { .. }),
            "{state:?}"
        );
    }
    computer.accounts.phone_cancel(&pairing.session);
    assert_eq!(
        computer.accounts.phone_status(&pairing.session).await,
        PhoneStatus::Declined
    );
    let seen = scanned.await.unwrap().unwrap();
    assert!(
        !seen.message.is_empty() && seen.deleted,
        "asked, then ended"
    );
    assert_eq!(computer.accounts.account().unwrap(), None);
}

#[tokio::test]
async fn the_end_is_told_though_the_relay_never_takes_the_sessions_end() {
    let (rig, computer) = (Rig::new().await, Computer::new());
    rig.serve(&computer);
    // `wc_sessionDelete` is passed on to the phone, and never answered.
    rig.relay.never_answer(1112);
    let key = EthKey::from_seed(&[7; 32]);
    let (_, states, seen) = rig
        .run(&computer, Purpose::SignUp, phone(&key, signs([7; 32])))
        .await;
    assert!(
        matches!(states.last(), Some(PhoneStatus::Done { .. })),
        "{states:?}"
    );
    assert!(seen.deleted);
}

#[test]
fn a_pairing_is_shown_in_logs_without_its_key() {
    let pairing = PhonePairing {
        session: "s".into(),
        uri: "wc:abc@2?relay-protocol=irn&symKey=5ec2e7".into(),
        expires_at: 1,
        computer_name: "Ana's Mac".into(),
        fingerprint: "f".into(),
    };
    let shown = format!("{pairing:?}");
    assert!(
        !shown.contains("5ec2e7") && shown.contains("Ana's Mac"),
        "{shown}"
    );
}

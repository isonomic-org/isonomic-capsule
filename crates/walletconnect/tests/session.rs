// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A session through the stand-in relay with the stand-in phone: proposed,
//! settled, one signature, deleted. Nothing leaves 127.0.0.1.

#![cfg(feature = "stand-in")]

use std::sync::Arc;

use id_eth::EthKey;
use walletconnect::stand_in::{Phone, Reply, StandInRelay};
use walletconnect::{Error, Metadata, Pairing, Proposal, CHAIN};

const NOW: u64 = 1_800_000_000;
const PROJECT: &str = "0123456789abcdef0123456789abcdef";

fn metadata() -> Metadata {
    Metadata {
        name: "Isonomic Desktop".into(),
        description: "Test".into(),
        url: "https://isonomic.example".into(),
        icons: vec![],
    }
}

fn signer(seed: [u8; 32]) -> walletconnect::stand_in::Signer {
    Arc::new(move |message| EthKey::from_seed(&seed).sign_message(message))
}

fn phone(key: &EthKey, reply: Option<Reply>) -> Phone {
    Phone {
        address: format!("0x{}", walletconnect::crypto::hex(&key.address())),
        name: "Test Wallet".into(),
        chains: vec![CHAIN.into()],
        connects: true,
        reply: reply.unwrap_or_else(|| Reply::Sign(signer([7; 32]))),
    }
}

#[tokio::test]
async fn a_phone_connects_signs_and_the_session_is_deleted() {
    let relay = StandInRelay::start(PROJECT).await;
    let pairing = Pairing::new(NOW).unwrap();
    let proposal = Proposal::send(&relay.url, PROJECT, &pairing, &metadata(), NOW)
        .await
        .unwrap();
    let key = EthKey::from_seed(&[7; 32]);
    let wallet = phone(&key, None).scan(&relay.url, PROJECT, &pairing.uri(), NOW);

    let mut session = proposal.settled().await.unwrap();
    let address = format!("0x{}", walletconnect::crypto::hex(&key.address()));
    assert_eq!(
        (session.account.as_str(), session.chain.as_str()),
        (address.as_str(), CHAIN)
    );
    assert_eq!(session.wallet_name, "Test Wallet");
    let signature = session.personal_sign(b"Sign this", NOW).await.unwrap();
    assert_eq!(
        id_eth::recover(b"Sign this", &signature),
        Some(key.address())
    );
    session.delete().await;

    let seen = wallet.await.unwrap().unwrap();
    assert!(seen.deleted && seen.settle_taken);
    assert_eq!(
        (seen.message.as_slice(), seen.chain.as_str()),
        (&b"Sign this"[..], CHAIN)
    );
    assert_eq!(seen.account, address);
    let proposal = &seen.proposal;
    assert_eq!(proposal["proposer"]["metadata"]["name"], "Isonomic Desktop");
    assert_eq!(proposal["requiredNamespaces"], serde_json::json!({}));
    let eip155 = &proposal["optionalNamespaces"]["eip155"];
    assert_eq!(
        (&eip155["chains"][0], &eip155["methods"][0]),
        (&CHAIN.into(), &"personal_sign".into())
    );

    // Each message with WalletConnect's tag and time to keep.
    let tags: Vec<(u32, u64, bool)> = relay
        .published()
        .iter()
        .map(|p| (p.tag, p.ttl, p.prompt))
        .collect();
    let ours = [
        (1100, 300, true),
        (1103, 300, false),
        (1108, 900, true),
        (1112, 86_400, false),
    ];
    for tag in ours {
        assert!(tags.contains(&tag), "{tag:?} in {tags:?}");
    }
    assert!(relay.acks() >= 4, "every delivery acknowledged");
}

#[tokio::test]
async fn a_refusal_a_disconnect_long_bytes_and_another_chain() {
    let relay = StandInRelay::start(PROJECT).await;
    let key = EthKey::from_seed(&[7; 32]);
    let run = |phone: Phone| {
        let url = relay.url.clone();
        async move {
            let pairing = Pairing::new(NOW).unwrap();
            let proposal = Proposal::send(&url, PROJECT, &pairing, &metadata(), NOW)
                .await
                .unwrap();
            let wallet = phone.scan(&url, PROJECT, &pairing.uri(), NOW);
            let got = async {
                let mut session = proposal.settled().await?;
                let signed = session.personal_sign(b"x", NOW).await;
                session.delete().await;
                signed
            };
            let got = got.await;
            let _ = wallet.await;
            got
        }
    };
    let mut refuses = phone(&key, Some(Reply::Refuse));
    assert_eq!(run(refuses.clone()).await, Err(Error::Declined));
    refuses.connects = false;
    assert_eq!(run(refuses).await, Err(Error::Declined));
    assert_eq!(
        run(phone(&key, Some(Reply::Disconnect))).await,
        Err(Error::Declined)
    );
    let long = vec![0xab; 200];
    assert_eq!(
        run(phone(&key, Some(Reply::Bytes(long.clone())))).await,
        Ok(long)
    );

    let mut elsewhere = phone(&key, None);
    elsewhere.chains = vec!["eip155:137".into()];
    let pairing = Pairing::new(NOW).unwrap();
    let proposal = Proposal::send(&relay.url, PROJECT, &pairing, &metadata(), NOW)
        .await
        .unwrap();
    let wallet = elsewhere.scan(&relay.url, PROJECT, &pairing.uri(), NOW);
    let mut session = proposal.settled().await.unwrap();
    // The request names the chain the wallet settled on.
    assert_eq!(session.chain, "eip155:137");
    session.personal_sign(b"x", NOW).await.unwrap();
    session.delete().await;
    assert_eq!(wallet.await.unwrap().unwrap().chain, "eip155:137");
}

#[tokio::test]
async fn a_wrong_project_or_no_relay_is_said() {
    let relay = StandInRelay::start(PROJECT).await;
    let pairing = Pairing::new(NOW).unwrap();
    let wrong = Proposal::send(&relay.url, "ffff", &pairing, &metadata(), NOW).await;
    assert!(matches!(wrong, Err(Error::Refused(_))), "{:?}", wrong.err());
    assert_eq!(relay.connections(), (0, 1));
    for bad in ["", "has space"] {
        let refused = Proposal::send(&relay.url, bad, &pairing, &metadata(), NOW).await;
        assert!(matches!(refused, Err(Error::NotSetUp(_))));
    }
    for bad in [
        "ws://relay.example",
        "http://127.0.0.1:1",
        "wss://relay.example/?x=1",
        "nothing",
    ] {
        let refused = Proposal::send(bad, PROJECT, &pairing, &metadata(), NOW).await;
        assert!(matches!(refused, Err(Error::NotSetUp(_))), "{bad}");
    }

    // A port nobody listens on.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed = format!("ws://127.0.0.1:{}", listener.local_addr().unwrap().port());
    drop(listener);
    let away = Proposal::send(&closed, PROJECT, &pairing, &metadata(), NOW).await;
    assert!(matches!(away, Err(Error::Unreachable(_))));
}

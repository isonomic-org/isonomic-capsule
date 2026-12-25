// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `wallet.get`'s fields: the address, whether the account is on the chain
//! (`eth_getCode`) and its balance (`eth_getBalance`), read from a stand-in
//! chain on a loopback port. With no chain set up, or "Only this device"
//! on, nothing is read. Hermetic: the stand-in answers from a script.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use capsule_core::ManualClock;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use wallet::{
    AccountAddress, EvmAddress, FixedAddress, NoPresence, Rpc, RpcError, Wallet, WalletError,
};

const ADDRESS: &str = "0x52908400098527886e0f7030069857d2e4169ee7";

/// A stand-in chain: each method answers with its scripted `result` (or
/// `error`), and every call is recorded.
#[derive(Clone, Default)]
struct Chain {
    answers: Arc<Mutex<HashMap<String, Value>>>,
    calls: Arc<Mutex<Vec<Value>>>,
}

impl Chain {
    async fn start(answers: &[(&str, Value)]) -> (Self, String) {
        let chain = Chain::default();
        for (method, answer) in answers {
            chain
                .answers
                .lock()
                .unwrap()
                .insert(method.to_string(), answer.clone());
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let serving = chain.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serving.clone().answer(stream));
            }
        });
        (chain, url)
    }

    async fn answer(self, mut stream: tokio::net::TcpStream) {
        let mut seen = Vec::new();
        let mut buf = [0u8; 4096];
        let body = loop {
            let n = stream.read(&mut buf).await.unwrap_or(0);
            if n == 0 {
                return;
            }
            seen.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&seen).to_string();
            let Some(end) = text.find("\r\n\r\n") else {
                continue;
            };
            let length = text[..end]
                .lines()
                .find_map(|l| {
                    l.to_lowercase()
                        .strip_prefix("content-length:")?
                        .trim()
                        .parse()
                        .ok()
                })
                .unwrap_or(0usize);
            if seen.len() >= end + 4 + length {
                break seen[end + 4..end + 4 + length].to_vec();
            }
        };
        let call: Value = serde_json::from_slice(&body).unwrap();
        self.calls.lock().unwrap().push(call.clone());
        let method = call["method"].as_str().unwrap_or_default().to_string();
        let answer = self.answers.lock().unwrap().get(&method).cloned();
        let reply = match answer {
            Some(Value::Object(error)) => {
                json!({"jsonrpc": "2.0", "id": call["id"], "error": error})
            }
            Some(result) => json!({"jsonrpc": "2.0", "id": call["id"], "result": result}),
            None => {
                json!({"jsonrpc": "2.0", "id": call["id"], "error": {"code": -32601, "message": "no such method"}})
            }
        };
        let body = reply.to_string();
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(head.as_bytes()).await;
        let _ = stream.write_all(body.as_bytes()).await;
    }

    fn methods(&self) -> Vec<String> {
        let mut seen: Vec<String> = self
            .calls
            .lock()
            .unwrap()
            .iter()
            .map(|c| format!("{} {}", c["method"].as_str().unwrap(), c["params"]))
            .collect();
        seen.sort();
        seen
    }
}

fn wallet(url: Option<&str>, network: Arc<AtomicBool>) -> Wallet {
    Wallet::new(
        Arc::new(NoPresence),
        Arc::new(FixedAddress(EvmAddress::parse(ADDRESS))),
        url.map(|u| Rpc::new(u).unwrap()),
        Arc::new(move || network.load(Ordering::SeqCst)),
    )
}

fn on() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(true))
}

#[tokio::test]
async fn an_account_not_on_the_chain_yet_has_its_address_and_no_code() {
    let (chain, url) = Chain::start(&[
        ("eth_getCode", json!("0x")),
        ("eth_getBalance", json!("0x0")),
    ])
    .await;
    let view = wallet(Some(&url), on()).get().await.unwrap();
    assert_eq!(view.address.to_string(), ADDRESS);
    assert_eq!(
        (view.on_chain, view.balance.as_deref()),
        (Some(false), Some("0"))
    );
    assert_eq!(
        chain.methods(),
        [
            format!("eth_getBalance [\"{ADDRESS}\",\"latest\"]"),
            format!("eth_getCode [\"{ADDRESS}\",\"latest\"]"),
        ]
    );
}

#[tokio::test]
async fn a_deployed_account_with_money_says_so() {
    let answers = [
        ("eth_getCode", json!("0x6080604052")),
        ("eth_getBalance", json!("0xde0b6b3a7640000")),
    ];
    let (_chain, url) = Chain::start(&answers).await;
    let view = wallet(Some(&url), on()).get().await.unwrap();
    assert_eq!(view.on_chain, Some(true));
    assert_eq!(view.balance.as_deref(), Some("1000000000000000000"));
}

#[tokio::test]
async fn with_no_chain_or_only_this_device_nothing_is_read() {
    let view = wallet(None, on()).get().await.unwrap();
    assert_eq!((view.on_chain, view.balance), (None, None));

    let (chain, url) = Chain::start(&[("eth_getCode", json!("0x"))]).await;
    let off = Arc::new(AtomicBool::new(false));
    let view = wallet(Some(&url), off).get().await.unwrap();
    assert_eq!((view.on_chain, view.balance), (None, None));
    assert!(
        chain.methods().is_empty(),
        "no call while the network is off"
    );
}

#[tokio::test]
async fn a_chain_that_refuses_or_is_gone_is_said_plainly() {
    let refusing = [
        ("eth_getCode", json!("0x")),
        (
            "eth_getBalance",
            json!({"code": -32000, "message": "header not found"}),
        ),
    ];
    let (_chain, url) = Chain::start(&refusing).await;
    let refused = wallet(Some(&url), on()).get().await.unwrap_err();
    assert_eq!(
        refused,
        WalletError::Chain(RpcError::BadAnswer("header not found".into()))
    );

    let garbled = [
        ("eth_getCode", json!("0xzz")),
        ("eth_getBalance", json!("0x1")),
    ];
    let (_chain, url) = Chain::start(&garbled).await;
    let refused = wallet(Some(&url), on()).get().await.unwrap_err();
    assert!(
        matches!(refused, WalletError::Chain(RpcError::BadAnswer(_))),
        "{refused:?}"
    );

    // A port nothing listens on any more.
    let gone = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", gone.local_addr().unwrap());
    drop(gone);
    let refused = wallet(Some(&url), on()).get().await.unwrap_err();
    assert!(
        matches!(refused, WalletError::Chain(RpcError::Unreachable(_))),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_computer_with_no_chain_address_has_no_wallet_address_yet() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(1_800_000_000));
    let person = identity::Person::new(
        dir.path(),
        &"0".repeat(32),
        identity::memory_backend(),
        clock.clone(),
    );
    let accounts = account::Accounts::open(
        dir.path(),
        None,
        identity::IdentityService::new(person),
        clock,
    );
    let wallet = Wallet::new(
        Arc::new(NoPresence),
        Arc::new(AccountAddress(accounts)),
        None,
        Arc::new(|| true),
    );
    assert_eq!(wallet.get().await.unwrap_err(), WalletError::NoAddress);
}

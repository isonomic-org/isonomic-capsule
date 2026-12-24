// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A chain made up in memory that takes a wallet's admissions the way the
//! contract does, and the browser with a wallet on the sign-in's page.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use account::chain::Open;
use id_core::{KeyAlg, PublicKey};
use id_eth::admission::{Admission, Contract, Key};
use id_eth::wallet::{log_topics, Answers, Log, WalletAccount, WalletError};
use id_eth::{Address, EthKey};
use isonomic_proto::account::SignInPage;
use serde_json::{json, Value};
use wallet_login_test::{typed_data, Chain, ChainError};

const CONTRACT: Contract = Contract {
    chain_id: 901,
    address: [9; 20],
};

#[derive(Default)]
pub struct Made {
    taken: Mutex<Vec<(Admission, Vec<u8>)>>,
    /// Takes the next admission and loses the answer.
    pub forgets: AtomicBool,
    /// Says no to the next one.
    pub fails: AtomicBool,
    /// Does not answer.
    pub away: AtomicBool,
    /// Takes its time with an admission, until this is false again.
    pub slow: AtomicBool,
    /// An admission has arrived.
    pub asked: AtomicBool,
}

#[derive(Clone, Default)]
pub struct MadeUp(pub Arc<Made>);

impl MadeUp {
    pub fn open(&self) -> Open {
        let chain = self.clone();
        Arc::new(move || match chain.0.away.load(Ordering::SeqCst) {
            true => Err(ChainError::NoNode),
            false => Ok(Box::new(chain.clone())),
        })
    }
}

fn word(n: usize) -> [u8; 32] {
    let mut out = [0; 32];
    out[24..].copy_from_slice(&(n as u64).to_be_bytes());
    out
}

/// The log the contract writes for an admission.
fn log((admission, signature): &(Admission, Vec<u8>)) -> Log {
    let long = |bytes: &[u8]| {
        let mut out = [&word(bytes.len())[..], bytes].concat();
        out.resize(out.len().next_multiple_of(32), 0);
        out
    };
    let [event, account] = log_topics(&admission.account);
    let key = long(&admission.device_key_bytes());
    let seal = long(&admission.encryption_key);
    let head = [
        word(admission.sequence as usize),
        admission.genesis,
        word(192),
        word(192 + key.len()),
        word(admission.deadline as usize),
        word(192 + key.len() + seal.len()),
    ];
    let id = Key::Public(admission.device_key.clone()).id();
    Log {
        topics: vec![event, account, account, id],
        data: [head.concat(), key, seal, long(signature)].concat(),
    }
}

impl Chain for MadeUp {
    fn contract(&self) -> Contract {
        CONTRACT
    }

    fn node(&self) -> String {
        "http://127.0.0.1:9545".into()
    }

    fn account(&self, wallet: &Address) -> Result<WalletAccount, ChainError> {
        if self.0.away.load(Ordering::SeqCst) {
            return Err(ChainError::NoNode);
        }
        let taken = self.0.taken.lock().unwrap();
        let logs: Vec<Log> = taken
            .iter()
            .filter(|(a, _)| a.wallet == *wallet)
            .map(log)
            .collect();
        let answers = Answers {
            key_changes: &[],
            next_sequence: &word(logs.len()),
            logs: &logs,
        };
        Ok(WalletAccount::read(*wallet, &CONTRACT, &answers)?)
    }

    fn admit(&self, admission: &Admission, signature: &[u8]) -> Result<WalletAccount, ChainError> {
        self.0.asked.store(true, Ordering::SeqCst);
        while self.0.slow.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if !admission.is_signed(&CONTRACT, signature) {
            return Err(WalletError::NotSigned.into());
        }
        if self.0.fails.swap(false, Ordering::SeqCst) {
            return Err(ChainError::Failed("no money".into()));
        }
        let took = (admission.clone(), signature.to_vec());
        self.0.taken.lock().unwrap().push(took);
        match self.0.forgets.swap(false, Ordering::SeqCst) {
            true => Err(ChainError::NotKnown("lost".into())),
            false => self.account(&admission.wallet),
        }
    }
}

fn bytes(value: &Value) -> Vec<u8> {
    let hex = value.as_str().unwrap().strip_prefix("0x").unwrap();
    let digits = (0..hex.len()).step_by(2);
    digits
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn fixed<const N: usize>(value: &Value) -> [u8; N] {
    bytes(value).try_into().unwrap()
}

/// What a wallet does with typed data. It signs exactly what it is shown.
fn sign(wallet: &EthKey, text: &str) -> Vec<u8> {
    let data: Value = serde_json::from_str(text).unwrap();
    let said = &data["message"];
    let number = |name: &str| said[name].as_str().unwrap().parse().unwrap();
    let key = bytes(&said["key"]);
    assert_eq!(key[0], 2, "a P-256 key");
    let admission = Admission {
        account: fixed(&said["account"]),
        wallet: fixed(&said["wallet"]),
        genesis: fixed(&said["genesis"]),
        device_key: PublicKey {
            alg: KeyAlg::P256,
            bytes: key[1..].to_vec(),
        },
        encryption_key: bytes(&said["encryptionKey"]),
        sequence: number("sequence"),
        deadline: number("deadline"),
    };
    assert_eq!(data, typed_data(&admission, &CONTRACT));
    wallet.sign_admission(&admission, &CONTRACT)
}

/// One step of the page.
pub async fn post(page: &SignInPage, step: &str, body: Value) -> Value {
    let url = reqwest::Url::parse(&page.url).unwrap();
    let browser = reqwest::Client::builder().no_proxy().build().unwrap();
    let sent = browser
        .post(url.join(step).unwrap())
        .header("Origin", url.origin().ascii_serialization())
        .body(body.to_string())
        .send();
    serde_json::from_str(&sent.await.unwrap().text().await.unwrap()).unwrap()
}

/// Connect `wallet` on the page: what the engine says to that.
pub async fn connect(page: &SignInPage, wallet: &EthKey) -> Value {
    let hex: String = wallet
        .address()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    post(page, "wallet", json!({ "wallet": format!("0x{hex}") })).await
}

/// Sign what `asked` says and hand it over.
pub async fn hand_over(page: &SignInPage, wallet: &EthKey, asked: &Value) -> Value {
    let signature = sign(wallet, asked["typed_data"].as_str().expect("typed data"));
    let hex: String = signature.iter().map(|b| format!("{b:02x}")).collect();
    let body = json!({ "signature": format!("0x{hex}"), "request": asked["request"] });
    post(page, "signature", body).await
}

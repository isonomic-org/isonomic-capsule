// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A phone wallet for tests: it scans a `wc:` address, answers the
//! proposal as a wallet does (the settlement on the session's topic, then
//! the answer on the pairing's), and signs, refuses or never answers the
//! request. Its key is the test's: it signs with what it is given.

use std::sync::Arc;

use serde_json::{json, Value};

use crate::auth::ClientKey;
use crate::crypto::{hex, open, seal, topic, unhex, unhex32, KeyPair, SymKey};
use crate::relay::{Opts, Relay};
use crate::{Error, Pairing};

/// Signs a personal message; gives the signature's bytes.
pub type Signer = Arc<dyn Fn(&[u8]) -> Vec<u8> + Send + Sync>;

/// What the phone does with the request to sign.
#[derive(Clone)]
pub enum Reply {
    /// Signs with this signer.
    Sign(Signer),
    /// Answers with these bytes, as a contract wallet might.
    Bytes(Vec<u8>),
    /// The person taps "Reject".
    Refuse,
    /// The wallet ends the session instead.
    Disconnect,
    /// The request stays on the phone, unanswered, until the app ends the
    /// session.
    Never,
}

/// A phone with a wallet on it.
#[derive(Clone)]
pub struct Phone {
    /// The account it settles with, `0x…`.
    pub address: String,
    /// Its name, as the settlement gives it.
    pub name: String,
    /// The chains of its account in the settlement.
    pub chains: Vec<String>,
    /// Whether the person connects.
    pub connects: bool,
    pub reply: Reply,
}

/// What the phone saw.
#[derive(Debug, Clone, Default)]
pub struct Seen {
    /// The proposal's parameters.
    pub proposal: Value,
    /// What it was asked to sign, and on which chain.
    pub message: Vec<u8>,
    pub chain: String,
    /// The account the request named.
    pub account: String,
    /// The app deleted the session.
    pub deleted: bool,
    /// The app answered the settlement with `true`.
    pub settle_taken: bool,
}

fn opts(ttl: u64, tag: u32) -> Opts {
    Opts {
        ttl,
        tag,
        prompt: false,
    }
}

async fn send(
    relay: &Relay,
    topic: &str,
    key: &SymKey,
    value: &Value,
    opts: Opts,
) -> Result<(), Error> {
    let sealed = seal(key, value.to_string().as_bytes(), None, None)?;
    relay.publish(topic, &sealed, opts).await
}

/// The next message on `topic`, opened.
async fn next(relay: &mut Relay, topic: &str, key: &SymKey) -> Result<Value, Error> {
    loop {
        let delivered = relay.next().await.ok_or(Error::Declined)?;
        if delivered.topic != topic {
            continue;
        }
        let opened = open(key, &delivered.message)?;
        return serde_json::from_slice(&opened).map_err(|e| Error::Protocol(e.to_string()));
    }
}

impl Phone {
    /// Scan `uri` and go through the session with the app, through the
    /// relay at `url` for `project_id`. Gives what it saw once the app
    /// deleted the session, or once there was nothing more to do.
    pub fn scan(
        self,
        url: &str,
        project_id: &str,
        uri: &str,
        now: u64,
    ) -> tokio::task::JoinHandle<Result<Seen, Error>> {
        let (url, project_id, uri) = (url.to_string(), project_id.to_string(), uri.to_string());
        tokio::spawn(async move { self.go(&url, &project_id, &uri, now).await })
    }

    async fn go(self, url: &str, project_id: &str, uri: &str, now: u64) -> Result<Seen, Error> {
        let pairing =
            Pairing::parse(uri).ok_or_else(|| Error::Protocol("not a wc: address".into()))?;
        let mut relay = Relay::connect(url, project_id, &ClientKey::generate()?, now).await?;
        relay.subscribe(&pairing.topic).await?;
        let mut seen = Seen::default();
        let propose = next(&mut relay, &pairing.topic, &pairing.key).await?;
        assert_eq!(propose["method"], "wc_sessionPropose");
        seen.proposal = propose["params"].clone();
        let id = propose["id"].clone();
        if !self.connects {
            let refused = json!({"id": id, "jsonrpc": "2.0", "error": {"code": 5000, "message": "User rejected."}});
            send(
                &relay,
                &pairing.topic,
                &pairing.key,
                &refused,
                opts(300, 1120),
            )
            .await?;
            return Ok(seen);
        }
        let proposer = propose["params"]["proposer"]["publicKey"]
            .as_str()
            .and_then(unhex32);
        let proposer = proposer.ok_or_else(|| Error::Protocol("no proposer key".into()))?;
        let keys = KeyPair::generate()?;
        let key = keys.derive(&proposer)?;
        let session = topic(&key);
        relay.subscribe(&session).await?;
        let accounts: Vec<String> = self
            .chains
            .iter()
            .map(|c| format!("{c}:{}", self.address))
            .collect();
        let settle = json!({
            "id": crate::rpc_id(),
            "jsonrpc": "2.0",
            "method": "wc_sessionSettle",
            "params": {
                "relay": {"protocol": "irn"},
                "namespaces": {"eip155": {
                    "accounts": accounts,
                    "methods": ["personal_sign", "eth_sendTransaction"],
                    "events": ["chainChanged", "accountsChanged"],
                }},
                "controller": {"publicKey": hex(&keys.public()), "metadata": {
                    "name": self.name, "description": "", "url": "https://wallet.example", "icons": [],
                }},
                "expiry": now + 7 * 86_400,
            },
        });
        // As wallets do now: the settlement, then the answer.
        send(&relay, &session, &key, &settle, opts(300, 1102)).await?;
        let answer = json!({"id": id, "jsonrpc": "2.0", "result": {
            "relay": {"protocol": "irn"}, "responderPublicKey": hex(&keys.public()),
        }});
        send(
            &relay,
            &pairing.topic,
            &pairing.key,
            &answer,
            opts(300, 1101),
        )
        .await?;
        loop {
            let came = next(&mut relay, &session, &key).await?;
            match came["method"].as_str() {
                None if came["id"] == settle["id"] => seen.settle_taken = came["result"] == true,
                Some("wc_sessionRequest") => {
                    let request = &came["params"]["request"];
                    assert_eq!(request["method"], "personal_sign");
                    seen.message = request["params"][0]
                        .as_str()
                        .and_then(unhex)
                        .unwrap_or_default();
                    seen.account = request["params"][1]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    seen.chain = came["params"]["chainId"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    let (id, ttl) = (came["id"].clone(), 900);
                    let answer = match &self.reply {
                        Reply::Never => continue,
                        Reply::Sign(signer) => {
                            json!({"id": id, "jsonrpc": "2.0", "result": format!("0x{}", hex(&signer(&seen.message)))})
                        }
                        Reply::Bytes(bytes) => {
                            json!({"id": id, "jsonrpc": "2.0", "result": format!("0x{}", hex(bytes))})
                        }
                        Reply::Refuse => {
                            json!({"id": id, "jsonrpc": "2.0", "error": {"code": 5000, "message": "User rejected."}})
                        }
                        Reply::Disconnect => {
                            let params = json!({"code": 6000, "message": "User disconnected."});
                            json!({"id": crate::rpc_id(), "jsonrpc": "2.0", "method": "wc_sessionDelete", "params": params})
                        }
                    };
                    let tag = if matches!(self.reply, Reply::Disconnect) {
                        1112
                    } else {
                        1109
                    };
                    send(&relay, &session, &key, &answer, opts(ttl, tag)).await?;
                    if matches!(self.reply, Reply::Refuse | Reply::Disconnect) {
                        return Ok(seen);
                    }
                }
                Some("wc_sessionDelete") => {
                    seen.deleted = true;
                    let answer = json!({"id": came["id"], "jsonrpc": "2.0", "result": true});
                    send(&relay, &session, &key, &answer, opts(86_400, 1113)).await?;
                    return Ok(seen);
                }
                _ => {}
            }
        }
    }
}

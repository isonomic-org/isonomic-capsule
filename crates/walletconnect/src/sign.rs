// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Sign protocol's messages, from the app's side: propose a session,
//! take its settlement, ask for one `personal_sign`, and delete it.
//!
//! Each message is a JSON-RPC request or answer, sealed as a type 0
//! envelope with its topic's key and published with the tag and the time
//! to keep that WalletConnect gives its method.

use serde::Serialize;
use serde_json::{json, Value};

use crate::auth::ClientKey;
use crate::crypto::{hex, open, seal, unhex, unhex32, KeyPair, SymKey};
use crate::relay::{rpc_id, Opts, Relay};
use crate::{Error, Pairing};

/// The chain the proposal names. `personal_sign` is on no chain in
/// particular; wallets want one, and every EVM wallet has this one.
pub const CHAIN: &str = "eip155:1";

/// How long the wallet has to answer the request, in seconds.
pub const REQUEST_TTL: u64 = 900;

const PROPOSE: Opts = Opts {
    ttl: 300,
    tag: 1100,
    prompt: true,
};
const SETTLE_ANSWER: Opts = Opts {
    ttl: 300,
    tag: 1103,
    prompt: false,
};
const REQUEST: Opts = Opts {
    ttl: REQUEST_TTL,
    tag: 1108,
    prompt: true,
};
const DELETE: Opts = Opts {
    ttl: 86_400,
    tag: 1112,
    prompt: false,
};
const PAIRING_PING_ANSWER: Opts = Opts {
    ttl: 30,
    tag: 1003,
    prompt: false,
};

/// The app as the wallet shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Metadata {
    pub name: String,
    pub description: String,
    pub url: String,
    pub icons: Vec<String>,
}

/// A topic and its key.
#[derive(Clone)]
struct Channel {
    topic: String,
    key: SymKey,
}

impl Channel {
    async fn send(&self, relay: &Relay, value: &Value, opts: Opts) -> Result<(), Error> {
        let sealed = seal(&self.key, value.to_string().as_bytes(), None, None)?;
        relay.publish(&self.topic, &sealed, opts).await
    }

    fn read(&self, message: &str) -> Option<Value> {
        serde_json::from_slice(&open(&self.key, message).ok()?).ok()
    }
}

/// What came in on a channel.
enum Incoming {
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Answer {
        id: u64,
        answer: Result<Value, Value>,
    },
}

fn incoming(value: Value) -> Option<Incoming> {
    if let Some(method) = value["method"].as_str() {
        return Some(Incoming::Request {
            id: value["id"].clone(),
            method: method.to_string(),
            params: value["params"].clone(),
        });
    }
    let id = value["id"].as_u64()?;
    let answer = match value.get("error") {
        Some(error) => Err(error.clone()),
        None => Ok(value.get("result")?.clone()),
    };
    Some(Incoming::Answer { id, answer })
}

fn ok(id: Value) -> Value {
    json!({"id": id, "jsonrpc": "2.0", "result": true})
}

/// A proposal sent, waiting for a wallet.
pub struct Proposal {
    relay: Relay,
    pairing: Channel,
    id: u64,
    keys: KeyPair,
    session: Option<Channel>,
}

impl Proposal {
    /// Connect to `relay` for `project_id` and propose a session on
    /// `pairing`, as the app `metadata` says, at Unix time `now`.
    pub async fn send(
        relay: &str,
        project_id: &str,
        pairing: &Pairing,
        metadata: &Metadata,
        now: u64,
    ) -> Result<Self, Error> {
        let client = ClientKey::generate()?;
        let relay = Relay::connect(relay, project_id, &client, now).await?;
        let channel = Channel {
            topic: pairing.topic.clone(),
            key: pairing.key,
        };
        relay.subscribe(&channel.topic).await?;
        let keys = KeyPair::generate()?;
        let id = rpc_id();
        let proposal = json!({
            "requiredNamespaces": {},
            "optionalNamespaces": {
                "eip155": {
                    "chains": [CHAIN],
                    "methods": ["personal_sign"],
                    "events": ["chainChanged", "accountsChanged"],
                },
            },
            "relays": [{"protocol": "irn"}],
            "proposer": {"publicKey": hex(&keys.public()), "metadata": metadata},
            "expiryTimestamp": pairing.expires_at,
            "pairingTopic": pairing.topic,
            "id": id,
        });
        let request =
            json!({"id": id, "jsonrpc": "2.0", "method": "wc_sessionPropose", "params": proposal});
        channel.send(&relay, &request, PROPOSE).await?;
        Ok(Self {
            relay,
            pairing: channel,
            id,
            keys,
            session: None,
        })
    }

    /// Wait for the wallet to take the proposal and settle the session.
    pub async fn settled(mut self) -> Result<Session, Error> {
        loop {
            let delivered = self.relay.next().await;
            let delivered = delivered
                .ok_or_else(|| Error::Unreachable("the relay closed the connection".into()))?;
            if delivered.topic == self.pairing.topic {
                let Some(came) = self.pairing.read(&delivered.message).and_then(incoming) else {
                    continue;
                };
                self.on_pairing(came).await?;
                continue;
            }
            let Some(session) = self.session.clone().filter(|s| s.topic == delivered.topic) else {
                continue;
            };
            let Some(Incoming::Request { id, method, params }) =
                session.read(&delivered.message).and_then(incoming)
            else {
                continue;
            };
            match method.as_str() {
                "wc_sessionSettle" => {
                    let settled = Settled::read(&params);
                    // Answered either way, so the wallet does not wait.
                    let answer = match &settled {
                        Ok(_) => ok(id),
                        Err(e) => {
                            json!({"id": id, "jsonrpc": "2.0", "error": {"code": 5101, "message": e.to_string()}})
                        }
                    };
                    session.send(&self.relay, &answer, SETTLE_ANSWER).await?;
                    let settled = settled?;
                    return Ok(Session {
                        relay: self.relay,
                        channel: session,
                        account: settled.account,
                        chain: settled.chain,
                        wallet_name: settled.name,
                    });
                }
                "wc_sessionDelete" => return Err(Error::Declined),
                _ => {}
            }
        }
    }

    async fn on_pairing(&mut self, came: Incoming) -> Result<(), Error> {
        match came {
            Incoming::Answer { id, answer } if id == self.id => {
                let result = answer.map_err(|_| Error::Declined)?;
                let peer = result["responderPublicKey"].as_str().and_then(unhex32);
                let peer = peer.ok_or_else(|| Error::Protocol("the wallet sent no key".into()))?;
                let key = self.keys.derive(&peer)?;
                let session = Channel {
                    topic: crate::crypto::topic(&key),
                    key,
                };
                self.relay.subscribe(&session.topic).await?;
                self.session = Some(session);
            }
            Incoming::Request { id, method, .. } if method == "wc_pairingPing" => {
                self.pairing
                    .send(&self.relay, &ok(id), PAIRING_PING_ANSWER)
                    .await?;
            }
            Incoming::Request { method, .. } if method == "wc_pairingDelete" => {
                return Err(Error::Declined);
            }
            _ => {}
        }
        Ok(())
    }
}

/// What the settlement says.
struct Settled {
    account: String,
    chain: String,
    name: String,
}

impl Settled {
    fn read(params: &Value) -> Result<Self, Error> {
        let eip155 = &params["namespaces"]["eip155"];
        let unsupported = |why: &str| Error::Unsupported(why.to_string());
        let methods = eip155["methods"]
            .as_array()
            .ok_or_else(|| unsupported("no Ethereum accounts"))?;
        if !methods.iter().any(|m| m == "personal_sign") {
            return Err(unsupported("it does not sign personal messages"));
        }
        let accounts = eip155["accounts"]
            .as_array()
            .ok_or_else(|| unsupported("no Ethereum accounts"))?;
        // `eip155:<chain>:<address>`; the chain the proposal names first.
        let parsed: Vec<(String, String)> = accounts
            .iter()
            .filter_map(|a| {
                let (chain, address) = a.as_str()?.rsplit_once(':')?;
                let address = address.to_ascii_lowercase();
                let good = chain.starts_with("eip155:")
                    && address.len() == 42
                    && unhex(&address).is_some();
                good.then(|| (chain.to_string(), address))
            })
            .collect();
        let chosen = parsed
            .iter()
            .find(|(chain, _)| chain == CHAIN)
            .or(parsed.first());
        let (chain, account) = chosen
            .cloned()
            .ok_or_else(|| unsupported("no Ethereum accounts"))?;
        let name = params["controller"]["metadata"]["name"]
            .as_str()
            .unwrap_or("Your wallet");
        Ok(Self {
            account,
            chain,
            name: name.chars().filter(|c| !c.is_control()).take(64).collect(),
        })
    }
}

/// A settled session.
pub struct Session {
    relay: Relay,
    channel: Channel,
    /// The wallet's account: `0x…`, lower case.
    pub account: String,
    /// The chain of that account, `eip155:…`.
    pub chain: String,
    /// The wallet's name, as it gives it.
    pub wallet_name: String,
}

impl Session {
    /// Ask the wallet to sign `message` as a personal message with the
    /// session's account, at Unix time `now`. Gives the signature's bytes.
    pub async fn personal_sign(&mut self, message: &[u8], now: u64) -> Result<Vec<u8>, Error> {
        let id = rpc_id();
        let params = json!({
            "request": {
                "method": "personal_sign",
                "params": [format!("0x{}", hex(message)), self.account],
                "expiryTimestamp": now + REQUEST_TTL,
            },
            "chainId": self.chain,
        });
        let request =
            json!({"id": id, "jsonrpc": "2.0", "method": "wc_sessionRequest", "params": params});
        self.channel.send(&self.relay, &request, REQUEST).await?;
        loop {
            let delivered = self.relay.next().await;
            let delivered = delivered
                .ok_or_else(|| Error::Unreachable("the relay closed the connection".into()))?;
            if delivered.topic != self.channel.topic {
                continue;
            }
            match self.channel.read(&delivered.message).and_then(incoming) {
                Some(Incoming::Answer {
                    id: answered,
                    answer,
                }) if answered == id => {
                    return signature(answer);
                }
                Some(Incoming::Request { method, .. }) if method == "wc_sessionDelete" => {
                    return Err(Error::Declined);
                }
                Some(Incoming::Request { id, method, .. }) => {
                    // Pings, events, updates: taken, and nothing changes.
                    let (tag, ttl) = match method.as_str() {
                        "wc_sessionPing" => (1115, 86_400),
                        "wc_sessionEvent" => (1111, 300),
                        "wc_sessionUpdate" => (1105, 86_400),
                        "wc_sessionExtend" => (1107, 86_400),
                        _ => continue,
                    };
                    let opts = Opts {
                        ttl,
                        tag,
                        prompt: false,
                    };
                    self.channel.send(&self.relay, &ok(id), opts).await?;
                }
                _ => {}
            }
        }
    }

    /// End the session, so nothing stays connected.
    pub async fn delete(self) {
        let params = json!({"code": 6000, "message": "User disconnected."});
        let request = json!({"id": rpc_id(), "jsonrpc": "2.0", "method": "wc_sessionDelete", "params": params});
        let _ = self.channel.send(&self.relay, &request, DELETE).await;
        self.relay.close().await;
    }
}

/// The signature in a wallet's answer.
fn signature(answer: Result<Value, Value>) -> Result<Vec<u8>, Error> {
    match answer {
        Ok(result) => {
            let text = result
                .as_str()
                .ok_or_else(|| Error::Protocol("the wallet's answer is not a signature".into()))?;
            unhex(text)
                .filter(|_| text.starts_with("0x"))
                .ok_or_else(|| Error::Protocol("the wallet's answer is not a signature".into()))
        }
        Err(error) => match error["code"].as_i64() {
            // Unsupported method, chain or account (WalletConnect's and
            // EIP-1193's codes).
            Some(5100..=5103 | 4200 | 4900 | 4901) => Err(Error::Unsupported(
                error["message"]
                    .as_str()
                    .unwrap_or("not supported")
                    .chars()
                    .take(200)
                    .collect(),
            )),
            _ => Err(Error::Declined),
        },
    }
}

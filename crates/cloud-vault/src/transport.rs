// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! How a request reaches Vault, and its answer comes back.
//!
//! Over HTTP ([`Http`]), Vault's test version takes `POST <url>/vault/call`
//! with four bytes of header length (big end first), the header, then the
//! body, and answers 200 with the reply or 422 with the failure.
//! `GET <url>/vault/machine` gives the fingerprint a request names. Each
//! carries the test key as `x-api-key`.
//!
//! A pack too big for a request or a reply goes straight to storage and
//! back by a [`Link`] Vault hands out, sent as it is: never with the test
//! key, never followed elsewhere, over https whenever Vault is, and never
//! with a time limit on the whole transfer, only on a stall.

use std::io::Read as _;
use std::sync::Mutex;
use std::time::Duration;

use crate::error::Error;
use crate::keys::Fingerprint;
use crate::wire::{limits, Code, Failure, Link};

/// A way to Vault.
pub trait Endpoint: Send + Sync {
    /// Sends one request whole, and waits for its answer.
    fn call(&self, header: &[u8], body: &[u8]) -> Result<Vec<u8>, Error>;
    /// Sends `body` by a link Vault handed out, and gives back what storage
    /// answered: nothing after a send, the pack after a read.
    fn follow(&self, link: &Link, body: &[u8]) -> Result<Vec<u8>, Error>;
    /// The fingerprint of the machine requests are for now.
    fn machine(&self) -> Result<Fingerprint, Error>;
    /// Ask for the machine again next time: it was replaced.
    fn forget_machine(&self);
    /// The time, in Unix seconds.
    fn now(&self) -> u64 {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        now.map_or(0, |d| d.as_secs())
    }
}

/// Vault over HTTP.
pub struct Http {
    /// Without a trailing slash.
    url: String,
    key: String,
    agent: ureq::Agent,
    /// For links: a pack of tens of megabytes takes as long as the line
    /// needs, and only a stall ends it.
    links: ureq::Agent,
    machine: Mutex<Option<Fingerprint>>,
}

impl std::fmt::Debug for Http {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the key.
        write!(f, "Http({})", self.url)
    }
}

/// The longest reply read: a whole pack and a little more.
const REPLY_LIMIT: u64 = 64 << 20;

impl Http {
    pub fn new(url: &str, key: &str) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .build();
        let links = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(60))
            .timeout_write(Duration::from_secs(60))
            // A link names the one place to go.
            .redirects(0)
            .build();
        Self {
            url: url.trim_end_matches('/').to_owned(),
            key: key.to_owned(),
            agent,
            links,
            machine: Mutex::new(None),
        }
    }

    fn send(&self, method: &str, path: &str, body: &[u8]) -> Result<(u16, Vec<u8>), Error> {
        let request = self
            .agent
            .request(method, &format!("{}/vault{path}", self.url))
            .set("content-type", "application/octet-stream")
            .set("x-api-key", &self.key);
        exchange(request, body, REPLY_LIMIT)
    }
}

/// Sends one request and reads its answer, whatever its status, up to
/// `limit` bytes.
fn exchange(request: ureq::Request, body: &[u8], limit: u64) -> Result<(u16, Vec<u8>), Error> {
    let sent = match request.method() {
        "GET" if body.is_empty() => request.call(),
        _ => request.send_bytes(body),
    };
    let answer = match sent {
        Ok(answer) | Err(ureq::Error::Status(_, answer)) => answer,
        Err(ureq::Error::Transport(e)) => {
            return Err(Error::Unreachable(format!(
                "the network didn't reach it: {}",
                e.kind()
            )));
        }
    };
    let status = answer.status();
    let mut bytes = Vec::new();
    answer
        .into_reader()
        .take(limit)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Unreachable("its answer was cut off".into()))?;
    Ok((status, bytes))
}

impl Endpoint for Http {
    fn call(&self, header: &[u8], body: &[u8]) -> Result<Vec<u8>, Error> {
        let length = u32::try_from(header.len())
            .map_err(|_| Error::Unreachable("the request is too large".into()))?;
        let framed = [&length.to_be_bytes()[..], header, body].concat();
        match self.send("POST", "/call", &framed)? {
            (200, reply) => Ok(reply),
            // The gateway's own: the request may or may not have been
            // handled. The caller signs it again before it sends again.
            (429 | 503, _) => Err(Error::Refused(Code::Busy.into())),
            (422, failure) => Err(Error::Refused(Failure::read(&failure)?)),
            (413, _) => Err(Error::Unreachable(
                "its gateway took less than a whole pack".into(),
            )),
            (status, _) => Err(Error::Unreachable(format!("it answered {status}"))),
        }
    }

    fn follow(&self, link: &Link, body: &[u8]) -> Result<Vec<u8>, Error> {
        // A link goes no less safely than Vault itself is reached: over
        // https when Vault is.
        let secure = |url: &str| url.starts_with("https://");
        if secure(&self.url) && !secure(&link.url) {
            return Err(Error::Damaged(
                "Cloud Vault handed out a link that isn't private on the way".into(),
            ));
        }
        let request = link.headers.iter().fold(
            self.links.request(&link.method, &link.url),
            |request, (name, value)| request.set(name, value),
        );
        // One byte over the largest pack, so that a longer answer shows.
        match exchange(request, body, limits::PACK_BYTES as u64 + 1)? {
            (200..=299, bytes) => Ok(bytes),
            (status, _) => Err(Error::Unreachable(format!("its storage answered {status}"))),
        }
    }

    fn machine(&self) -> Result<Fingerprint, Error> {
        let mut held = self
            .machine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(machine) = *held {
            return Ok(machine);
        }
        let (status, body) = self.send("GET", "/machine", &[])?;
        let bytes: [u8; 32] = match (status, body.try_into()) {
            (200, Ok(bytes)) => bytes,
            _ => return Err(Error::Unreachable(format!("it gave no machine ({status})"))),
        };
        Ok(*held.insert(Fingerprint(bytes)))
    }

    fn forget_machine(&self) {
        *self
            .machine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

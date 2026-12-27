// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing a request and sending it: the header with the signature over
//! the call, this record, the machine, a counter and the time.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::error::Error;
use crate::keys::{sha256, Finder, PersonId, SignKey};
use crate::transport::Endpoint;
use crate::wire::{body_digest, Code, Header, Op, RequestFields, SignedRequest};

/// Times a request is signed again for a machine that was replaced.
const MACHINE_TRIES: usize = 3;
/// Seconds waited before a request is signed and sent again after Vault
/// or its gateway was busy. Every call this client makes can be sent
/// twice: the same pack or the same head again changes nothing.
const BUSY_WAITS: [u64; 3] = [1, 2, 4];

/// The counter a signed request carries: higher each time, across restarts
/// too, since it starts from the clock in microseconds.
fn next_counter() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let now = now.map_or(0, |d| u64::try_from(d.as_micros()).unwrap_or(u64::MAX));
    let mut last = LAST.load(Ordering::Relaxed);
    loop {
        let next = now.max(last + 1);
        match LAST.compare_exchange_weak(last, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(seen) => last = seen,
        }
    }
}

/// One person's record at Vault, as requests reach it.
pub struct Session {
    pub endpoint: Arc<dyn Endpoint>,
    pub finder: Finder,
    pub person: PersonId,
}

impl Session {
    /// Sends `op`. Open reads go unsigned; the rest are signed by `signer`.
    pub fn call(
        &self,
        op: Op,
        args: &[u8],
        payload: &[u8],
        signer: &SignKey,
    ) -> Result<Vec<u8>, Error> {
        let (mut tries, mut waits) = (0, BUSY_WAITS.iter());
        loop {
            tries += 1;
            let signed = match op.is_open() {
                true => None,
                false => Some(self.sign(op, args, payload, signer)?),
            };
            let header = Header {
                op,
                finder: Some(&self.finder),
                signed,
                args_len: u32::try_from(args.len())
                    .map_err(|_| Error::Unreachable("the request is too large".into()))?,
                payload_len: payload.len() as u64,
            };
            let body = [args, payload].concat();
            match self.endpoint.call(&header.to_bytes(), &body) {
                Err(e) if e.code() == Some(Code::WrongMachine) && tries < MACHINE_TRIES => {
                    self.endpoint.forget_machine();
                }
                Err(e) if matches!(e.code(), Some(Code::Busy | Code::RateLimited)) => {
                    let Some(wait) = waits.next() else {
                        return Err(e);
                    };
                    let asked = match &e {
                        Error::Refused(f) => f.retry_after.unwrap_or(0),
                        _ => 0,
                    };
                    std::thread::sleep(std::time::Duration::from_secs((*wait).max(asked.min(10))));
                }
                sent => return sent,
            }
        }
    }

    fn sign(
        &self,
        op: Op,
        args: &[u8],
        payload: &[u8],
        signer: &SignKey,
    ) -> Result<SignedRequest, Error> {
        let fields = RequestFields {
            op,
            person: self.person,
            key: signer.public().fingerprint(),
            leaf: self.finder.leaf(),
            machine: self.endpoint.machine()?,
            counter: next_counter(),
            body: body_digest(args, &sha256(payload), payload.len() as u64),
            at: self.endpoint.now(),
        };
        let sig = signer.sign(crate::keys::domain::OP, &fields.message());
        Ok(SignedRequest { fields, sig })
    }
}

/// `account.find`: the only call with no record behind it.
pub fn find(endpoint: &dyn Endpoint, args: &[u8]) -> Result<Vec<u8>, Error> {
    let header = Header {
        op: Op::AccountFind,
        finder: None,
        signed: None,
        args_len: u32::try_from(args.len()).unwrap_or(u32::MAX),
        payload_len: 0,
    };
    endpoint.call(&header.to_bytes(), args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_only_go_up() {
        let (a, b) = (next_counter(), next_counter());
        assert!(b > a);
    }
}

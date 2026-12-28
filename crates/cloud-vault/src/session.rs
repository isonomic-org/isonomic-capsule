// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Signing a request and sending it: the header with the library's signed
//! request over the call, this record, the machine, a counter and the time.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use id_core::backup::Request;
use id_core::{PrincipalId, Signed, Signer};

use crate::error::Error;
use crate::keys::{sha256, Finder};
use crate::transport::Endpoint;
use crate::wire::{body_digest, Code, Header, Op};

/// Times a request is signed again for a machine that was replaced.
const MACHINE_TRIES: usize = 3;
/// Seconds waited before a request is signed and sent again after Vault
/// or its gateway was busy, or another write came at the same moment.
/// Every call this client makes can be sent twice but a wraps list
/// ([`Op::retried_when_contended`]): the same pack or the same head again
/// changes nothing.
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
    pub person: PrincipalId,
}

/// Whether Vault asked for the request again, signed afresh, after a wait.
fn again(op: Op, e: &Error) -> bool {
    match e.code() {
        Some(Code::Busy | Code::RateLimited) => true,
        Some(Code::Contended) => op.retried_when_contended(),
        _ => false,
    }
}

/// Sends `op` to the record `finder` names, signed by what `sign` gives
/// each time it is sent: again for a machine that was replaced, and again
/// after a wait when Vault asks for it ([`again`]).
fn send(
    endpoint: &dyn Endpoint,
    finder: Option<&Finder>,
    (op, args, payload): (Op, &[u8], &[u8]),
    sign: &dyn Fn() -> Result<Option<Signed>, Error>,
) -> Result<Vec<u8>, Error> {
    let args_len = u32::try_from(args.len())
        .map_err(|_| Error::Unreachable("the request is too large".into()))?;
    let body = [args, payload].concat();
    let (mut tries, mut waits) = (0, BUSY_WAITS.iter());
    loop {
        tries += 1;
        let header = Header {
            op,
            finder,
            signed: sign()?,
            args_len,
            payload_len: payload.len() as u64,
        };
        match endpoint.call(&header.to_bytes(), &body) {
            Err(e) if e.code() == Some(Code::WrongMachine) && tries < MACHINE_TRIES => {
                endpoint.forget_machine();
            }
            Err(e) if again(op, &e) => {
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

impl Session {
    /// Sends `op`, signed by `signer` unless it is an open read.
    pub fn call(
        &self,
        op: Op,
        args: &[u8],
        payload: &[u8],
        signer: &dyn Signer,
    ) -> Result<Vec<u8>, Error> {
        let sign = || match op.is_open() {
            true => Ok(None),
            false => self.sign(op, args, payload, signer).map(Some),
        };
        send(
            &*self.endpoint,
            Some(&self.finder),
            (op, args, payload),
            &sign,
        )
    }

    fn sign(
        &self,
        op: Op,
        args: &[u8],
        payload: &[u8],
        signer: &dyn Signer,
    ) -> Result<Signed, Error> {
        let request = Request {
            version: 1,
            op: op.signed_name(),
            person: self.person.clone(),
            leaf: self.finder.leaf().into(),
            to: self.endpoint.machine()?.into(),
            counter: next_counter(),
            body: body_digest(args, &sha256(payload), payload.len() as u64),
            at: self.endpoint.now(),
        };
        request
            .seal(signer)
            .map_err(|e| Error::Unreachable(format!("this computer's key didn't sign: {e}")))
    }
}

/// An open read of the record `finder` names: unsigned, before this
/// computer knows whose record it is.
pub fn read(
    endpoint: &dyn Endpoint,
    finder: &Finder,
    op: Op,
    args: &[u8],
) -> Result<Vec<u8>, Error> {
    debug_assert!(op.is_open());
    send(endpoint, Some(finder), (op, args, &[]), &|| Ok(None))
}

/// `account.find`: the only call with no record behind it.
pub fn find(endpoint: &dyn Endpoint, args: &[u8]) -> Result<Vec<u8>, Error> {
    send(endpoint, None, (Op::AccountFind, args, &[]), &|| Ok(None))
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

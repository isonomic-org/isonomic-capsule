// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Packs in and out of the account. One no bigger than a request may carry
//! goes inside `pack.put` and comes back inside `pack.fetch`; a bigger one
//! goes straight to storage by a link Vault hands out, and comes back the
//! same way. A Vault that hands out no links answers `UnknownOp`, and the
//! pack goes inside the request after all.

use crate::codec::{Put as _, Take as _};
use crate::error::Error;
use crate::keys::sha256;
use crate::wire::{
    limits, Code, FetchReply, Link, Op, PackFetchArgs, PackGetArgs, PackId, PackLinkArgs,
    PackSentArgs,
};

use super::{damaged, Account};

/// Links asked for one pack before the send is given up: a link can end
/// while a slow line is still sending by it.
const LINK_TRIES: usize = 2;

/// A link to send a pack is a `PUT`, one to read it a `GET`: nothing else.
fn expect(link: &Link, method: &str) -> Result<(), Error> {
    match link.method == method {
        true => Ok(()),
        false => Err(damaged("it handed out a link that does something else")),
    }
}

impl Account {
    /// Stores a pack under its SHA-256.
    pub fn put_pack(&self, id: PackId, bytes: &[u8]) -> Result<(), Error> {
        self.computer()?;
        if bytes.len() > limits::DIRECT_PACK_BYTES {
            match self.put_by_link(id, bytes) {
                Err(e) if e.code() == Some(Code::UnknownOp) => {}
                sent => return sent,
            }
        }
        self.call(Op::PackPut, &id, bytes).map(drop)
    }

    /// `pack.link`, the pack by the link, then `pack.sent`. Vault reads the
    /// pack back before it adds it, so storage's answer to the send only
    /// explains a `PackMissing`: a send storage refuses because the pack is
    /// there already is no error.
    fn put_by_link(&self, id: PackId, bytes: &[u8]) -> Result<(), Error> {
        let len = bytes.len() as u64;
        let mut tries = 0;
        loop {
            tries += 1;
            let asked = PackLinkArgs { id, len }.to_bytes();
            let link = Link::from_bytes(&self.call(Op::PackLink, &asked, &[])?)?;
            expect(&link, "PUT")?;
            let send = self.session.endpoint.follow(&link, bytes);
            let sent = PackSentArgs {
                id,
                len,
                until: link.until,
            };
            match self.call(Op::PackSent, &sent.to_bytes(), &[]) {
                Err(e) if e.code() == Some(Code::PackMissing) => {
                    if tries == LINK_TRIES {
                        return Err(send.err().unwrap_or(e));
                    }
                }
                done => return done.map(drop),
            }
        }
    }

    /// A whole pack, checked against its name.
    pub fn get_pack(&self, id: PackId) -> Result<Vec<u8>, Error> {
        let args = PackFetchArgs { id }.to_bytes();
        let bytes = match self.call(Op::PackFetch, &args, &[]) {
            Err(e) if e.code() == Some(Code::UnknownOp) => self.get_whole(id)?,
            fetched => match FetchReply::from_bytes(&fetched?)? {
                FetchReply {
                    link: Some(link), ..
                } => {
                    expect(&link, "GET")?;
                    self.session.endpoint.follow(&link, &[])?
                }
                FetchReply { bytes, link: None } => bytes,
            },
        };
        if bytes.len() > limits::PACK_BYTES || sha256(&bytes) != id {
            return Err(damaged("a pack came back other than it was sent"));
        }
        Ok(bytes)
    }

    /// `pack.get` over the whole pack, for a Vault without `pack.fetch`.
    fn get_whole(&self, id: PackId) -> Result<Vec<u8>, Error> {
        let args = PackGetArgs {
            id,
            start: 0,
            len: u64::MAX,
        };
        self.call(Op::PackGet, &args.to_bytes(), &[])
    }
}

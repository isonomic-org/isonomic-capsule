// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The wallet's address on the chain.
//!
//! **Where it comes from, for now.** The account this computer is signed in
//! to ([`AccountAddress`]), when its address is a chain address: a wallet's
//! account. An email account's address is still its Isonomic ID, which is
//! not a chain address, and a computer not signed in has none; both have
//! no wallet address yet.
//!
//! **The seam.** The built-in wallet's address is the one the account
//! contract's factory gives for the account's first record (its genesis):
//! known before anything is on the chain. The identity library is to give
//! that record for a P-256-only person account, and the address for it
//! (`getAddress(genesis)`). Once it does, an [`AddressSource`] that computes
//! it from this computer's ID replaces [`AccountAddress`]; nothing else in
//! the wallet changes.

use std::fmt;
use std::sync::Arc;

/// A 20-byte chain address.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct EvmAddress([u8; 20]);

impl EvmAddress {
    /// `0x` and 40 hexadecimal digits, in either case.
    pub fn parse(text: &str) -> Option<Self> {
        let digits = text.trim().strip_prefix("0x")?;
        if digits.len() != 40 {
            return None;
        }
        let mut bytes = [0u8; 20];
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(digits.get(2 * i..2 * i + 2)?, 16).ok()?;
        }
        Some(Self(bytes))
    }

    pub fn bytes(&self) -> [u8; 20] {
        self.0
    }
}

/// Lowercase, with `0x`: what JSON-RPC takes.
impl fmt::Display for EvmAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("0x")?;
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for EvmAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EvmAddress({self})")
    }
}

/// Gives the wallet's address. Reads the Capsule only: no key store, no
/// network.
pub trait AddressSource: Send + Sync {
    /// The address, or none while this computer has no wallet address.
    fn address(&self) -> Result<Option<EvmAddress>, String>;
}

/// The address of the account this computer is signed in to, when it is a
/// chain address.
pub struct AccountAddress(pub Arc<account::Accounts>);

impl AddressSource for AccountAddress {
    fn address(&self) -> Result<Option<EvmAddress>, String> {
        let signed_in = self.0.account().map_err(|e| e.to_string())?;
        Ok(signed_in.and_then(|account| EvmAddress::parse(&account.address)))
    }
}

/// A fixed address, or none, for tests and for a caller that already
/// knows it.
pub struct FixedAddress(pub Option<EvmAddress>);

impl AddressSource for FixedAddress {
    fn address(&self) -> Result<Option<EvmAddress>, String> {
        Ok(self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_reads_in_either_case_and_shows_in_lowercase() {
        let text = "0x52908400098527886E0F7030069857D2E4169EE7";
        let address = EvmAddress::parse(text).unwrap();
        assert_eq!(address.to_string(), text.to_lowercase());
        assert_eq!(address.bytes()[0], 0x52);
        let id = "isonomic:person:ab12";
        for bad in [
            "",
            "0x",
            "52908400098527886e0f7030069857d2e4169ee7",
            "0x5290",
            id,
        ] {
            assert_eq!(EvmAddress::parse(bad), None, "{bad}");
        }
        assert_eq!(EvmAddress::parse(&format!("0x{}", "g".repeat(40))), None);
        assert_eq!(EvmAddress::parse(&format!("0x{}é", "0".repeat(38))), None);
    }
}

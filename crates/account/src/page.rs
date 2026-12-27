// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The sign-in page for wallets, and what it sends back.
//!
//! **Going out** (version 2): the page's address with `v`, `id` (this
//! computer's Isonomic ID), `return` (the engine's page on 127.0.0.1),
//! `state` and `show` (a code the window shows too). The page has the
//! person's own wallet sign the identity library's owner message for `id`.
//! It must send its answer only to a `return` on 127.0.0.1.
//!
//! **Coming back**: `return` with `state` as given and `code`, the answer
//! as JSON text ([`Answer`]); or with `state` and `error` when the person
//! turned the sign-in down.
//!
//! Nothing in the answer is a secret, and nothing in it is taken on trust:
//! the wallet's signature is checked against this computer's ID before
//! anything is kept.

use reqwest::Url;
use serde::{Deserialize, Serialize};

use identity::WalletAddress;

/// The version of the exchange with the page.
pub const VERSION: u32 = 2;

/// How the person signed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Way {
    /// An email code, typed in the app.
    Email,
    /// A wallet of their own, on the page or a phone.
    Wallet,
    /// Isonomic's built-in wallet: the account is this computer's ID, and
    /// its way back is an email, the recovery kit, or both (`own`).
    IsonomicWallet,
}

/// The sign-in page's address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page(Url);

impl Page {
    /// Reads the address: `https`, or `http` on 127.0.0.1 for a stand-in,
    /// with no sign-in details, query or fragment of its own.
    pub fn parse(address: &str) -> Option<Self> {
        let url = Url::parse(address).ok()?;
        let safe = match url.scheme() {
            "https" => url.host_str().is_some(),
            "http" => url.host_str() == Some("127.0.0.1"),
            _ => false,
        };
        let plain = url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none();
        (safe && plain).then_some(Self(url))
    }

    /// Where to send the person's browser.
    pub(crate) fn address(&self, id: &str, back: &str, state: &str, show: &str) -> String {
        let mut url = self.0.clone();
        url.query_pairs_mut()
            .append_pair("v", &VERSION.to_string())
            .append_pair("id", id)
            .append_pair("return", back)
            .append_pair("state", state)
            .append_pair("show", show);
        url.into()
    }
}

/// The page's answer as sent.
#[derive(Deserialize)]
struct Sent {
    v: u32,
    way: Way,
    wallet: String,
    proof: String,
}

/// The page's answer, well formed but not yet checked.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Answer {
    pub wallet: WalletAddress,
    /// The wallet's signature over this computer's ID.
    pub proof: Vec<u8>,
}

impl Answer {
    /// Reads `text`; `None` when it is not an answer this build knows.
    pub fn read(text: &str) -> Option<Self> {
        let sent: Sent = serde_json::from_str(text).ok()?;
        if sent.v != VERSION || sent.way != Way::Wallet {
            return None;
        }
        Some(Self {
            wallet: parse_address(&sent.wallet)?,
            proof: hex(&sent.proof).filter(|p| p.len() == 65)?,
        })
    }
}

/// The bytes of `0x…` text.
pub(crate) fn hex(text: &str) -> Option<Vec<u8>> {
    let digits = text.strip_prefix("0x")?.as_bytes();
    if !digits.len().is_multiple_of(2) {
        return None;
    }
    let digit = |b: u8| char::from(b).to_digit(16);
    digits
        .chunks(2)
        .map(|pair| u8::try_from(digit(pair[0])? * 16 + digit(pair[1])?).ok())
        .collect()
}

/// The chain address in `0x…` text (40 digits, in either case).
pub fn parse_address(text: &str) -> Option<WalletAddress> {
    hex(text)?.try_into().ok()
}

/// `address` as text, `0x…` in lower case: what JSON-RPC takes.
pub fn show(address: &WalletAddress) -> String {
    let digits: String = address.iter().map(|b| format!("{b:02x}")).collect();
    format!("0x{digits}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_safe_page_address_is_taken() {
        for good in ["https://account.example/sign-in", "http://127.0.0.1:4000/"] {
            assert!(Page::parse(good).is_some(), "{good}");
        }
        for wrong in [
            "",
            "account.example",
            "http://account.example/",
            "http://127.0.0.1.example/",
            "file:///tmp/page",
            "https://me:pw@account.example/",
            "https://account.example/?state=x",
            "https://account.example/#x",
        ] {
            assert!(Page::parse(wrong).is_none(), "{wrong}");
        }
    }

    #[test]
    fn a_malformed_answer_is_refused() {
        let wallet = format!("0x{}", "aB".repeat(20));
        let proof = format!("0x{}", "01".repeat(65));
        let answer = |v: u32, way: &str, wallet: &str, proof: &str| {
            Answer::read(&format!(
                r#"{{"v":{v},"way":"{way}","wallet":"{wallet}","proof":"{proof}"}}"#
            ))
        };
        let good = answer(2, "wallet", &wallet, &proof).unwrap();
        assert_eq!(show(&good.wallet), wallet.to_lowercase());

        assert!(answer(1, "wallet", &wallet, &proof).is_none());
        assert!(answer(2, "email", &wallet, &proof).is_none());
        assert!(answer(2, "passkey", &wallet, &proof).is_none());
        assert!(answer(2, "wallet", &wallet[..40], &proof).is_none());
        assert!(answer(2, "wallet", &wallet[2..], &proof).is_none());
        assert!(answer(2, "wallet", &wallet, "0x01").is_none());
        assert!(answer(2, "wallet", &wallet.replace("aB", "+1"), &proof).is_none());
        assert!(Answer::read("good").is_none());
    }

    #[test]
    fn an_address_reads_in_either_case_and_shows_in_lowercase() {
        let text = "0x52908400098527886E0F7030069857D2E4169EE7";
        let address = parse_address(text).unwrap();
        assert_eq!(show(&address), text.to_lowercase());
        let non_ascii = format!("0x{}é", "0".repeat(38));
        let not_hex = format!("0x{}", "g".repeat(40));
        for bad in [
            "",
            "0x",
            "52908400098527886e0f7030069857d2e4169ee7",
            "0x5290",
            "isonomic:person:ab12",
            &non_ascii,
            &not_hex,
        ] {
            assert_eq!(parse_address(bad), None, "{bad}");
        }
    }
}

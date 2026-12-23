// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The sign-in page on the web, and what it sends back.
//!
//! **Going out** (version 1): the page's address with `v`, `id` (this
//! computer's Isonomic ID), `return` (the engine's page on 127.0.0.1) and
//! `state`. The page signs the person in, by an email code or a wallet of
//! their own, and has the wallet sign the identity library's binding
//! message for `id`. It must send its answer only to a `return` on
//! 127.0.0.1.
//!
//! **Coming back**: `return` with `state` as given and `code`, the answer
//! as JSON text ([`Answer`]); or with `state` and `error` when the person
//! turned the sign-in down.
//!
//! Nothing in the answer is a secret, and nothing in it is taken on trust
//! that matters: the wallet's signature is checked against this computer's
//! ID before anything is kept. The email address and the way in are the
//! page's word, for showing only.

use reqwest::Url;
use serde::{Deserialize, Serialize};

use identity::WalletAddress;

/// The version of the exchange with the page.
pub const VERSION: u32 = 1;

/// The longest email address, in bytes.
const MAX_EMAIL_BYTES: usize = 254;

/// How the person signed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Way {
    /// An email code. The wallet is one made for the person.
    Email,
    /// A wallet the person already had.
    Wallet,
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
    pub(crate) fn address(&self, id: &str, back: &str, state: &str) -> String {
        let mut url = self.0.clone();
        url.query_pairs_mut()
            .append_pair("v", &VERSION.to_string())
            .append_pair("id", id)
            .append_pair("return", back)
            .append_pair("state", state);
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
    email: Option<String>,
}

/// The page's answer, well formed but not yet checked.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Answer {
    pub way: Way,
    pub wallet: WalletAddress,
    /// The wallet's signature over this computer's ID.
    pub proof: Vec<u8>,
    /// Always there for [`Way::Email`], never for [`Way::Wallet`].
    pub email: Option<String>,
}

impl Answer {
    /// Reads `text`; `None` when it is not an answer this build knows.
    pub fn read(text: &str) -> Option<Self> {
        let sent: Sent = serde_json::from_str(text).ok()?;
        if sent.v != VERSION {
            return None;
        }
        let email = match sent.way {
            Way::Email => Some(sent.email.filter(|e| email_like(e))?),
            Way::Wallet => None,
        };
        Some(Self {
            way: sent.way,
            wallet: hex(&sent.wallet)?.try_into().ok()?,
            proof: hex(&sent.proof).filter(|p| p.len() == 65)?,
            email,
        })
    }
}

/// Looks like an email address: enough to show it.
fn email_like(text: &str) -> bool {
    text.len() <= MAX_EMAIL_BYTES
        && !text.chars().any(|c| c.is_whitespace() || c.is_control())
        && matches!(text.split_once('@'),
            Some((name, domain)) if !name.is_empty() && !domain.is_empty() && !domain.contains('@'))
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

/// `address` as text, `0x…` in lower case.
pub(crate) fn show(address: &WalletAddress) -> String {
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
        let answer = |v: u32, way: &str, wallet: &str, proof: &str, email: &str| {
            Answer::read(&format!(
                r#"{{"v":{v},"way":"{way}","wallet":"{wallet}","proof":"{proof}","email":"{email}"}}"#
            ))
        };
        let good = answer(1, "email", &wallet, &proof, "name@example.com").unwrap();
        assert_eq!(show(&good.wallet), wallet.to_lowercase());
        assert_eq!(good.email.as_deref(), Some("name@example.com"));
        // A wallet sign-in has no email address, whatever the page says.
        let own = answer(1, "wallet", &wallet, &proof, "name@example.com").unwrap();
        assert_eq!(own.email, None);

        assert!(answer(2, "wallet", &wallet, &proof, "").is_none());
        assert!(answer(1, "passkey", &wallet, &proof, "").is_none());
        assert!(answer(1, "email", &wallet, &proof, "").is_none());
        assert!(answer(1, "email", &wallet, &proof, "a@b@c").is_none());
        assert!(answer(1, "wallet", &wallet[..40], &proof, "").is_none());
        assert!(answer(1, "wallet", &wallet[2..], &proof, "").is_none());
        assert!(answer(1, "wallet", &wallet, "0x01", "").is_none());
        assert!(answer(1, "wallet", &wallet.replace("aB", "+1"), &proof, "").is_none());
        assert!(Answer::read("good").is_none());
    }
}

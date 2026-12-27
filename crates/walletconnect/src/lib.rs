// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The app side ("dapp") of WalletConnect's Sign protocol, version 2, for
//! one thing: having a phone wallet sign one personal message.
//!
//! 1. [`Pairing::new`] makes a random key and its topic; [`Pairing::uri`] is
//!    the `wc:` address the person scans.
//! 2. [`Proposal::send`] connects to the relay ([`Relay`]), subscribes to
//!    the pairing's topic and publishes `wc_sessionPropose`, sealed with the
//!    pairing's key.
//! 3. [`Proposal::settled`] waits for the wallet's answer, agrees on the
//!    session's key with X25519 ([`crypto`]), and takes its
//!    `wc_sessionSettle`: the wallet's account and name.
//! 4. [`Session::personal_sign`] asks for the signature, and
//!    [`Session::delete`] ends the session, so nothing stays connected.
//!
//! What the signature is worth is the caller's to check. Messages go
//! through the relay sealed end to end; the relay sees topics only.

pub mod auth;
pub mod crypto;
mod pairing;
mod relay;
mod sign;
#[cfg(feature = "stand-in")]
pub mod stand_in;

pub use pairing::{Pairing, METHODS, PAIRING_TTL};
pub use relay::{rpc_id, Delivered, Opts, Relay, DEFAULT_RELAY};
pub use sign::{Metadata, Proposal, Session, CHAIN, REQUEST_TTL};

/// Why a step did not happen.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The relay's address or the project ID is missing or wrong.
    #[error("WalletConnect is not set up: {0}")]
    NotSetUp(String),
    #[error("the WalletConnect relay can't be reached ({0})")]
    Unreachable(String),
    /// The relay took the connection or a request and said no.
    #[error("the WalletConnect relay refused: {0}")]
    Refused(String),
    /// The person turned it down in the wallet, or the wallet ended the
    /// session.
    #[error("the wallet turned it down")]
    Declined,
    /// The wallet can't do what was asked.
    #[error("the wallet can't do this: {0}")]
    Unsupported(String),
    /// Something arrived that this client can't read.
    #[error("WalletConnect: {0}")]
    Protocol(String),
}

/// Text from the relay or a wallet, fit to show a person: no control
/// characters, none that reorder or hide the text around them, and at most
/// `max` characters.
pub(crate) fn shown(text: &str, max: usize) -> String {
    let seen = text.chars().filter(|c| !c.is_control() && !hidden(*c));
    seen.take(max).collect::<String>().trim().to_string()
}

/// The characters that change how the text beside them reads but show
/// nothing themselves: direction marks, embeddings and isolates, and
/// zero-width ones.
fn hidden(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}'
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn shown_text_has_nothing_that_hides_or_reorders_it() {
        let name = " Safe\u{202E}tellaw\u{200B} \u{2066}x\u{2069}\n";
        assert_eq!(super::shown(name, 64), "Safetellaw x");
        assert_eq!(super::shown("abcdef", 3), "abc");
    }
}

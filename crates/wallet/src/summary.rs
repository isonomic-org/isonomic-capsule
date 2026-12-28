// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Amounts and plain words: the chain's own token as the window shows it,
//! and what a request's calls do, which the window shows beside the
//! asker's reason and the person's touch is asked for.

use isonomic_proto::wallet::{Amount, ChainCall};

/// A token: how its smallest unit is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub symbol: &'static str,
    pub decimals: u8,
}

/// The chain's own token, which pays for operations.
pub const NATIVE: Token = Token {
    symbol: "ETH",
    decimals: 18,
};

impl Token {
    /// `value`, in the smallest unit, as the wire carries it.
    pub fn amount(self, value: impl Into<String>) -> Amount {
        Amount {
            value: value.into(),
            decimals: self.decimals,
            symbol: self.symbol.into(),
        }
    }

    /// `value`, in the smallest unit, as people read it: `0.01 ETH`.
    pub fn shown(self, value: &str) -> String {
        let places = usize::from(self.decimals);
        let digits = format!("{value:0>width$}", width = places + 1);
        let (whole, fraction) = digits.split_at(digits.len() - places);
        match fraction.trim_end_matches('0') {
            "" => format!("{whole} {}", self.symbol),
            fraction => format!("{whole}.{fraction} {}", self.symbol),
        }
    }
}

/// `0x8c2f…5b62`: an address short enough to read, long enough to check.
pub(crate) fn short(address: &str) -> String {
    let tail = address.len().saturating_sub(4);
    format!("{}…{}", &address[..6.min(tail)], &address[tail..])
}

/// The engine's plain words for what `calls` do, in order. The calls were
/// checked (`proto::wallet::check`): every `value` is a whole number and
/// every `to` an address.
pub fn summary(calls: &[ChainCall], token: Token) -> String {
    let one = |call: &ChainCall| {
        let to = short(&call.to);
        match (call.data.is_empty(), call.value == "0") {
            (true, _) => format!("Send {} to {to}", token.shown(&call.value)),
            (false, true) => format!("Use the contract at {to}"),
            (false, false) => {
                let sent = token.shown(&call.value);
                format!("Use the contract at {to}, sending {sent}")
            }
        }
    };
    calls.iter().map(one).collect::<Vec<_>>().join(", then ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(value: &str, data: &str) -> ChainCall {
        ChainCall {
            to: format!("0x8c2f{}5b62", "0".repeat(32)),
            value: value.into(),
            data: data.into(),
        }
    }

    #[test]
    fn amounts_read_as_people_write_them() {
        assert_eq!(NATIVE.shown("0"), "0 ETH");
        assert_eq!(NATIVE.shown("10000000000000000"), "0.01 ETH");
        assert_eq!(NATIVE.shown("1500000000000000000"), "1.5 ETH");
        assert_eq!(NATIVE.shown("1"), "0.000000000000000001 ETH");
        assert_eq!(NATIVE.amount("7").decimals, 18);
    }

    #[test]
    fn each_kind_of_call_is_said_plainly_in_order() {
        let calls = [
            call("10000000000000000", ""),
            call("0", "0xa9059cbb"),
            call("2000000000000000000", "0x01"),
        ];
        assert_eq!(
            summary(&calls, NATIVE),
            "Send 0.01 ETH to 0x8c2f…5b62, then Use the contract at 0x8c2f…5b62, \
             then Use the contract at 0x8c2f…5b62, sending 2 ETH"
        );
    }
}

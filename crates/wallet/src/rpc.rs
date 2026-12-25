// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Reading the chain: a JSON-RPC client for the two reads the wallet page
//! needs, `eth_getBalance` and `eth_getCode`, at the address set in
//! `ISONOMIC_CHAIN_RPC`. Nothing is sent but the address read.

use serde_json::{json, Value};

use crate::address::WalletAddress;

/// The variable that names the chain's JSON-RPC address.
pub const ENV_RPC: &str = "ISONOMIC_CHAIN_RPC";

/// How long one read may take before it is given up.
const READ_SECONDS: u64 = 15;

/// Why the chain could not be read, in words the window shows.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RpcError {
    #[error("{ENV_RPC} must be an http:// or https:// address.")]
    BadAddress,
    #[error("The chain couldn't be reached ({0}). Try again in a moment.")]
    Unreachable(String),
    #[error("The chain answered something Isonomic can't read ({0}).")]
    BadAnswer(String),
}

/// The chain's JSON-RPC endpoint.
#[derive(Debug, Clone)]
pub struct Rpc {
    url: String,
    client: reqwest::Client,
}

impl Rpc {
    /// The endpoint at `url`, which must be http or https.
    pub fn new(url: &str) -> Result<Self, RpcError> {
        let url = url.trim();
        let allowed = url.starts_with("http://") || url.starts_with("https://");
        let parsed = url
            .parse::<reqwest::Url>()
            .map_err(|_| RpcError::BadAddress)?;
        if !allowed || parsed.host_str().is_none_or(str::is_empty) {
            return Err(RpcError::BadAddress);
        }
        let mut client =
            reqwest::Client::builder().timeout(std::time::Duration::from_secs(READ_SECONDS));
        // A chain on this computer is reached directly, never through a
        // proxy the system names.
        let host = parsed.host_str().unwrap_or_default();
        let ip = host.trim_start_matches('[').trim_end_matches(']');
        let loopback = host == "localhost"
            || ip
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        if loopback {
            client = client.no_proxy();
        }
        let client = client
            .build()
            .map_err(|e| RpcError::Unreachable(e.to_string()))?;
        Ok(Self {
            url: url.to_string(),
            client,
        })
    }

    /// The endpoint `lookup(ENV_RPC)` names, if any. A value that is not
    /// an address is an error, never a guess.
    pub fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, RpcError> {
        match lookup(ENV_RPC).filter(|v| !v.trim().is_empty()) {
            None => Ok(None),
            Some(url) => Self::new(&url).map(Some),
        }
    }

    /// The balance at `address`, in wei, as a decimal string.
    pub async fn balance(&self, address: &WalletAddress) -> Result<String, RpcError> {
        let hex = self.read("eth_getBalance", address).await?;
        decimal(&hex).ok_or_else(|| RpcError::BadAnswer("a balance that is not a number".into()))
    }

    /// Whether code is deployed at `address`: the account exists on the
    /// chain, not only as the address its first record commits to.
    pub async fn has_code(&self, address: &WalletAddress) -> Result<bool, RpcError> {
        let hex = self.read("eth_getCode", address).await?;
        let digits = hex
            .strip_prefix("0x")
            .ok_or_else(|| RpcError::BadAnswer("code that is not hexadecimal".into()))?;
        if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(RpcError::BadAnswer("code that is not hexadecimal".into()));
        }
        Ok(!digits.is_empty())
    }

    /// One call of `method` for `address` at the latest block: its result,
    /// a string.
    async fn read(&self, method: &str, address: &WalletAddress) -> Result<String, RpcError> {
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": [account::show_address(address), "latest"],
        });
        let sent = self.client.post(&self.url).json(&body).send().await;
        let reply = sent.map_err(|e| RpcError::Unreachable(e.without_url().to_string()))?;
        let status = reply.status();
        if !status.is_success() {
            return Err(RpcError::Unreachable(format!("it answered {status}")));
        }
        let reply: Value = reply
            .json()
            .await
            .map_err(|_| RpcError::BadAnswer("not JSON".into()))?;
        if let Some(error) = reply.get("error") {
            let said = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("an error");
            return Err(RpcError::BadAnswer(said.chars().take(200).collect()));
        }
        reply
            .get("result")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| RpcError::BadAnswer("no result".into()))
    }
}

/// A JSON-RPC quantity (`0x` and hexadecimal digits, of any length) as a
/// decimal string.
pub fn decimal(quantity: &str) -> Option<String> {
    let digits = quantity.strip_prefix("0x")?;
    if digits.is_empty() || digits.len() > 64 {
        return None;
    }
    // Base 10 digits, least significant first.
    let mut out: Vec<u8> = vec![0];
    for c in digits.chars() {
        let mut carry = c.to_digit(16)?;
        for d in out.iter_mut() {
            let n = u32::from(*d) * 16 + carry;
            *d = (n % 10) as u8;
            carry = n / 10;
        }
        while carry > 0 {
            out.push((carry % 10) as u8);
            carry /= 10;
        }
    }
    while out.len() > 1 && out.last() == Some(&0) {
        out.pop();
    }
    Some(out.iter().rev().map(|d| char::from(b'0' + d)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantities_read_as_decimal_at_any_size() {
        assert_eq!(decimal("0x0").as_deref(), Some("0"));
        assert_eq!(decimal("0x00ff").as_deref(), Some("255"));
        assert_eq!(
            decimal("0xde0b6b3a7640000").as_deref(),
            Some("1000000000000000000")
        );
        let max = format!("0x{}", "f".repeat(64));
        assert_eq!(
            decimal(&max).as_deref(),
            Some("115792089237316195423570985008687907853269984665640564039457584007913129639935")
        );
        for bad in ["", "0x", "12", "0xzz", &format!("0x{}", "1".repeat(65))] {
            assert_eq!(decimal(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_a_web_address_is_an_endpoint() {
        assert!(Rpc::new("http://127.0.0.1:8545").is_ok());
        assert!(Rpc::new("https://rpc.example.test/").is_ok());
        for bad in ["127.0.0.1:8545", "file:///etc/passwd", "http://"] {
            assert_eq!(Rpc::new(bad).unwrap_err(), RpcError::BadAddress, "{bad}");
        }
        let none = Rpc::from_env(|_| None).unwrap();
        assert!(none.is_none());
        assert!(Rpc::from_env(|_| Some("  ".into())).unwrap().is_none());
        assert!(Rpc::from_env(|_| Some("nope".into())).is_err());
    }
}

// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a key and a value must be. These are the rules of the SDK's
//! `settings` interface, kept here until the engine builds on an SDK that
//! has them.

use isonomic_proto::{ErrorCode, WireError};
use serde_json::Value;

/// The longest key, in bytes.
pub const MAX_KEY_BYTES: usize = 128;

/// The largest value, as compact JSON, in bytes.
pub const MAX_VALUE_BYTES: usize = 64 * 1024;

/// The most keys one scope holds.
pub const MAX_KEYS: usize = 512;

fn bad(why: impl Into<String>) -> WireError {
    WireError::new(ErrorCode::BadRequest, why)
}

/// A key is 1 to [`MAX_KEY_BYTES`] bytes of lower-case ASCII letters,
/// digits, `.`, `_` and `-`, starting with a letter.
pub(crate) fn check_key(key: &str) -> Result<(), WireError> {
    if key.is_empty() {
        return Err(bad("a setting's key must not be empty"));
    }
    if key.len() > MAX_KEY_BYTES {
        return Err(bad(format!(
            "a setting's key is at most {MAX_KEY_BYTES} bytes"
        )));
    }
    let plain = key
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b));
    if !plain || !key.starts_with(|c: char| c.is_ascii_lowercase()) {
        return Err(bad(
            "a setting's key is lower-case letters, digits, '.', '_' and '-', starting with a letter",
        ));
    }
    Ok(())
}

/// `value` as the compact JSON to keep: anything but `null`, at most
/// [`MAX_VALUE_BYTES`].
pub(crate) fn check_value(value: &Value) -> Result<String, WireError> {
    if value.is_null() {
        return Err(bad("a setting's value must not be null: remove the key"));
    }
    let text = value.to_string();
    if text.len() > MAX_VALUE_BYTES {
        return Err(WireError::new(
            ErrorCode::TooLarge,
            format!(
                "a setting's value is at most {MAX_VALUE_BYTES} bytes, not {}",
                text.len()
            ),
        ));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys_follow_the_rule() {
        let longest = "a".repeat(MAX_KEY_BYTES);
        for good in ["general.confirm_quit", "a", "window.size-2", &longest] {
            assert!(check_key(good).is_ok(), "{good}");
        }
        let long = "a".repeat(MAX_KEY_BYTES + 1);
        for wrong in ["", "General", "1st", ".a", "a b", "é", &long] {
            assert_eq!(check_key(wrong).unwrap_err().code, ErrorCode::BadRequest);
        }
    }

    #[test]
    fn a_value_is_not_null_and_not_too_large() {
        assert_eq!(check_value(&json!({"a": [1]})).unwrap(), r#"{"a":[1]}"#);
        assert!(check_value(&json!(false)).is_ok());
        let null = check_value(&Value::Null).unwrap_err();
        assert_eq!(null.code, ErrorCode::BadRequest);
        // The two quotes count.
        let text = |n: usize| Value::String("x".repeat(n));
        assert!(check_value(&text(MAX_VALUE_BYTES - 2)).is_ok());
        let large = check_value(&text(MAX_VALUE_BYTES - 1)).unwrap_err();
        assert_eq!(large.code, ErrorCode::TooLarge);
    }
}

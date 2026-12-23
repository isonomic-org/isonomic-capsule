// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A small synchronous D-Bus client: just what the desktop's secret
//! service needs. One Unix socket, the `EXTERNAL` sign-in, little-endian
//! messages, a method call and its reply.
//!
//! - [`address`] reads a bus address.
//! - [`value`] marshals the values a call carries.
//! - [`message`] is one message: its header fields and its body.
//! - [`conn`] is the connection: sign-in, `Hello`, call and reply.
//!
//! The parts are public so a test's stand-in service speaks the same
//! wire; nothing outside this crate should build on them.

use std::fmt;

pub mod address;
pub mod conn;
pub mod message;
pub mod value;

pub use address::Address;
pub use conn::Connection;
pub use message::Message;
pub use value::Value;

/// Why a call did not give its answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The other end closed the connection.
    Lost(String),
    /// The other end answered with an error: its name and its words.
    Reply { name: String, message: String },
    /// Anything else: no answer in time, a message that cannot be read
    /// or written, an address that cannot be used.
    Failed(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Lost(e) => write!(f, "the connection was lost ({e})"),
            Error::Reply { name, message } if message.is_empty() => write!(f, "{name}"),
            Error::Reply { name, message } => write!(f, "{name}: {message}"),
            Error::Failed(e) => write!(f, "{e}"),
        }
    }
}

impl From<String> for Error {
    fn from(e: String) -> Self {
        Error::Failed(e)
    }
}

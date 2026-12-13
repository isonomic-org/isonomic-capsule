// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One message: the fixed header, the header fields, the body. Written
//! little-endian; a big-endian message is refused, and so is one over
//! [`MAX_MESSAGE`].

use std::io::{self, Read};

use zeroize::Zeroizing;

use super::value::{self, Value};
use super::Error;

/// The largest message read or written. A secret is far smaller.
pub const MAX_MESSAGE: usize = 1 << 20;

pub const METHOD_CALL: u8 = 1;
pub const METHOD_RETURN: u8 = 2;
pub const ERROR: u8 = 3;
pub const SIGNAL: u8 = 4;

const PATH: u8 = 1;
const INTERFACE: u8 = 2;
const MEMBER: u8 = 3;
const ERROR_NAME: u8 = 4;
const REPLY_SERIAL: u8 = 5;
const DESTINATION: u8 = 6;
const SENDER: u8 = 7;
const SIGNATURE: u8 = 8;

/// The fixed header and the length of the header fields.
const FIXED: usize = 16;

/// One message. The body's signature is the body's own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub kind: u8,
    pub flags: u8,
    pub serial: u32,
    pub path: Option<String>,
    pub interface: Option<String>,
    pub member: Option<String>,
    pub error_name: Option<String>,
    pub reply_serial: Option<u32>,
    pub destination: Option<String>,
    pub sender: Option<String>,
    pub body: Vec<Value>,
}

impl Message {
    /// A call of `member` of `interface` on the object at `path`.
    pub fn call(
        destination: &str,
        path: &str,
        interface: &str,
        member: &str,
        body: Vec<Value>,
    ) -> Message {
        Message {
            kind: METHOD_CALL,
            path: Some(path.into()),
            interface: Some(interface.into()),
            member: Some(member.into()),
            destination: Some(destination.into()),
            body,
            ..Message::default()
        }
    }

    /// The answer to this call.
    pub fn reply(&self, body: Vec<Value>) -> Message {
        Message {
            kind: METHOD_RETURN,
            reply_serial: Some(self.serial),
            destination: self.sender.clone(),
            body,
            ..Message::default()
        }
    }

    /// An error answering this call.
    pub fn error(&self, name: &str, words: &str) -> Message {
        Message {
            kind: ERROR,
            error_name: Some(name.into()),
            ..self.reply(vec![Value::str(words)])
        }
    }

    /// A signal from the object at `path`.
    pub fn signal(path: &str, interface: &str, member: &str, body: Vec<Value>) -> Message {
        Message {
            kind: SIGNAL,
            path: Some(path.into()),
            interface: Some(interface.into()),
            member: Some(member.into()),
            body,
            ..Message::default()
        }
    }

    /// The message in wire form.
    pub fn encode(&self) -> Result<Zeroizing<Vec<u8>>, Error> {
        let body = value::encode(&self.body)?;
        let body_len = u32::try_from(body.len()).map_err(|_| too_large(body.len()))?;
        let mut fields = Vec::new();
        let mut field = |code: u8, value: Value| {
            fields.push(Value::Struct(vec![
                Value::Byte(code),
                Value::variant(value),
            ]));
        };
        let texts = [
            (PATH, &self.path, Value::Path as fn(String) -> Value),
            (INTERFACE, &self.interface, Value::Str),
            (MEMBER, &self.member, Value::Str),
            (ERROR_NAME, &self.error_name, Value::Str),
            (DESTINATION, &self.destination, Value::Str),
            (SENDER, &self.sender, Value::Str),
        ];
        for (code, text, make) in texts {
            if let Some(text) = text {
                field(code, make(text.clone()));
            }
        }
        if let Some(serial) = self.reply_serial {
            field(REPLY_SERIAL, Value::U32(serial));
        }
        if !self.body.is_empty() {
            field(SIGNATURE, Value::Sig(value::signature(&self.body)));
        }
        let mut head = value::encode(&[
            Value::Byte(b'l'),
            Value::Byte(self.kind),
            Value::Byte(self.flags),
            Value::Byte(1),
            Value::U32(body_len),
            Value::U32(self.serial),
            Value::Array("(yv)".into(), fields),
        ])?;
        while !head.len().is_multiple_of(8) {
            head.push(0);
        }
        let total = head.len() + body.len();
        if total > MAX_MESSAGE {
            return Err(too_large(total));
        }
        let mut out = Zeroizing::new(Vec::with_capacity(total));
        out.extend_from_slice(&head);
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// The next message from `stream`.
    pub fn read(stream: &mut impl Read) -> Result<Message, Error> {
        let mut fixed = [0u8; FIXED];
        stream.read_exact(&mut fixed).map_err(io_error)?;
        let total = total_len(&fixed)?;
        let mut bytes = Zeroizing::new(vec![0u8; total]);
        bytes[..FIXED].copy_from_slice(&fixed);
        stream.read_exact(&mut bytes[FIXED..]).map_err(io_error)?;
        Message::decode(&bytes)
    }

    /// The message whose wire form is `bytes`.
    pub fn decode(bytes: &[u8]) -> Result<Message, Error> {
        let fixed = bytes.get(..FIXED).ok_or_else(short)?;
        if total_len(fixed)? != bytes.len() {
            return Err(short());
        }
        let head = value::decode("yyyyuua(yv)", bytes)?;
        let [_, Value::Byte(kind), Value::Byte(flags), _, Value::U32(body_len), Value::U32(serial), Value::Array(_, fields)] =
            head.as_slice()
        else {
            return Err(short());
        };
        let mut message = Message {
            kind: *kind,
            flags: *flags,
            serial: *serial,
            ..Message::default()
        };
        let mut signature = String::new();
        for field in fields {
            let Some([Value::Byte(code), Value::Variant(value)]) = field.items() else {
                continue;
            };
            let text = || value.as_str().map(str::to_owned);
            match (*code, &**value) {
                (PATH, Value::Path(_)) => message.path = text(),
                (INTERFACE, Value::Str(_)) => message.interface = text(),
                (MEMBER, Value::Str(_)) => message.member = text(),
                (ERROR_NAME, Value::Str(_)) => message.error_name = text(),
                (DESTINATION, Value::Str(_)) => message.destination = text(),
                (SENDER, Value::Str(_)) => message.sender = text(),
                (REPLY_SERIAL, Value::U32(serial)) => message.reply_serial = Some(*serial),
                (SIGNATURE, Value::Sig(sig)) => signature = sig.clone(),
                // A field this client has no use for.
                _ => {}
            }
        }
        let body = &bytes[bytes.len() - *body_len as usize..];
        message.body = value::decode(&signature, body)?;
        Ok(message)
    }
}

/// How long the whole message is, from its first sixteen bytes.
fn total_len(fixed: &[u8]) -> Result<usize, Error> {
    match fixed[0] {
        b'l' => {}
        b'B' => return Err(Error::Failed("a big-endian message is not read".into())),
        _ => return Err(Error::Failed("what arrived is not a message".into())),
    }
    if fixed[3] != 1 {
        return Err(Error::Failed(
            "a message of another protocol version".into(),
        ));
    }
    let u32_at = |at: usize| {
        u64::from(u32::from_le_bytes([
            fixed[at],
            fixed[at + 1],
            fixed[at + 2],
            fixed[at + 3],
        ]))
    };
    let total = FIXED as u64 + u32_at(12).div_ceil(8) * 8 + u32_at(4);
    match usize::try_from(total) {
        Ok(total) if total <= MAX_MESSAGE => Ok(total),
        _ => Err(Error::Failed(format!(
            "a message of {total} bytes is over the limit of {MAX_MESSAGE}"
        ))),
    }
}

fn too_large(len: usize) -> Error {
    Error::Failed(format!(
        "a message of {len} bytes is over the limit of {MAX_MESSAGE}"
    ))
}

fn short() -> Error {
    Error::Failed("a message is not as long as it says".into())
}

/// What a read or write that gave up waiting is refused with.
pub const NO_ANSWER: &str = "no answer in time";

/// A read or write that failed: the other end gone, or no answer in time.
pub(super) fn io_error(e: io::Error) -> Error {
    use io::ErrorKind::*;
    match e.kind() {
        UnexpectedEof | BrokenPipe | ConnectionReset | ConnectionAborted | NotConnected => {
            Error::Lost(e.to_string())
        }
        WouldBlock | TimedOut => Error::Failed(NO_ANSWER.into()),
        _ => Error::Failed(e.to_string()),
    }
}

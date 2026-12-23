// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One connection to a bus: connect, sign in as this user (`EXTERNAL`),
//! say `Hello`, then one call at a time, each waiting for its own reply.
//! Every read and write gives up after [`TIMEOUT`] (or the wait given to
//! [`Connection::open_within`]), so a stuck service cannot hold the engine
//! forever.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use super::message::{io_error, Message, ERROR, METHOD_RETURN};
use super::value::Value;
use super::{address, Error};

/// How long one read or write may take.
pub const TIMEOUT: Duration = Duration::from_secs(25);

/// How many messages that are not the reply are passed over while
/// waiting for it.
const MAX_SKIPPED: usize = 1024;

/// The longest line of the sign-in exchange.
const MAX_LINE: usize = 1024;

const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";

/// A signed-in connection.
#[derive(Debug)]
pub struct Connection {
    stream: UnixStream,
    serial: u32,
    name: String,
    broken: bool,
}

impl Connection {
    /// Connect to the first of `addresses` that answers, sign in and say
    /// `Hello`.
    pub fn open(addresses: &str) -> Result<Connection, Error> {
        Self::open_within(addresses, TIMEOUT)
    }

    /// [`Connection::open`], each read and write giving up after `wait`.
    pub fn open_within(addresses: &str, wait: Duration) -> Result<Connection, Error> {
        let mut refused = String::new();
        let mut stream = None;
        for address in address::parse(addresses)? {
            match address.connect() {
                Ok(connected) => {
                    stream = Some(connected);
                    break;
                }
                Err(e) => refused = e,
            }
        }
        let stream = stream
            .ok_or_else(|| Error::Failed(format!("nothing answers at the bus ({refused})")))?;
        let timeout = |e: std::io::Error| Error::Failed(e.to_string());
        stream.set_read_timeout(Some(wait)).map_err(timeout)?;
        stream.set_write_timeout(Some(wait)).map_err(timeout)?;
        let mut connection = Connection {
            stream,
            serial: 0,
            name: String::new(),
            broken: false,
        };
        connection.sign_in()?;
        let hello = connection.call(BUS, BUS_PATH, BUS, "Hello", Vec::new())?;
        connection.name = match hello.first().and_then(Value::as_str) {
            Some(name) => name.to_owned(),
            None => return Err(Error::Failed("the bus gave this connection no name".into())),
        };
        Ok(connection)
    }

    /// From now on, each read and write gives up after `wait`.
    pub fn set_wait(&mut self, wait: Duration) -> Result<(), Error> {
        let failed = |e: std::io::Error| Error::Failed(e.to_string());
        self.stream.set_read_timeout(Some(wait)).map_err(failed)?;
        self.stream.set_write_timeout(Some(wait)).map_err(failed)
    }

    /// The name the bus gave this connection.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether a read or a write failed, so that what comes next on this
    /// connection cannot be trusted to be the answer to what is asked.
    pub fn is_broken(&self) -> bool {
        self.broken
    }

    /// Call `member` and wait for its reply. An error reply is an
    /// [`Error::Reply`] with its name.
    pub fn call(
        &mut self,
        destination: &str,
        path: &str,
        interface: &str,
        member: &str,
        body: Vec<Value>,
    ) -> Result<Vec<Value>, Error> {
        self.serial = self.serial.wrapping_add(1).max(1);
        let mut call = Message::call(destination, path, interface, member, body);
        call.serial = self.serial;
        // Nothing is sent when the call cannot be written out, so the
        // connection is still good.
        let bytes = call.encode()?;
        let answer = self.exchange(&bytes);
        self.broken |= answer.is_err();
        let answer = answer?;
        if answer.kind == ERROR {
            let words = answer.body.first().and_then(Value::as_str);
            return Err(Error::Reply {
                name: answer.error_name.unwrap_or_default(),
                message: words.unwrap_or_default().to_owned(),
            });
        }
        Ok(answer.body)
    }

    /// Send `bytes` and read up to the reply to the current serial,
    /// passing over signals and anything else.
    fn exchange(&mut self, bytes: &[u8]) -> Result<Message, Error> {
        self.stream.write_all(bytes).map_err(io_error)?;
        for _ in 0..MAX_SKIPPED {
            let message = Message::read(&mut self.stream)?;
            let answers = message.reply_serial == Some(self.serial);
            if answers && matches!(message.kind, METHOD_RETURN | ERROR) {
                return Ok(message);
            }
        }
        Err(Error::Failed("no reply among what the bus sent".into()))
    }

    /// The sign-in before any message: a zero byte, `AUTH EXTERNAL` with
    /// this user's id in hex, `OK` back, `BEGIN`.
    fn sign_in(&mut self) -> Result<(), Error> {
        // SAFETY: getuid has no failure and touches no memory.
        let uid = unsafe { libc::getuid() }.to_string();
        let hex: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
        let auth = format!("\0AUTH EXTERNAL {hex}\r\n");
        self.stream.write_all(auth.as_bytes()).map_err(io_error)?;
        let answer = self.line()?;
        if answer != "OK" && !answer.starts_with("OK ") {
            return Err(Error::Failed(format!(
                "the bus refused the sign-in ({answer})"
            )));
        }
        self.stream.write_all(b"BEGIN\r\n").map_err(io_error)
    }

    /// One line of the sign-in exchange, read a byte at a time so nothing
    /// after it is taken.
    fn line(&mut self) -> Result<String, Error> {
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        while !line.ends_with(b"\r\n") {
            if line.len() >= MAX_LINE {
                return Err(Error::Failed("the bus sent an endless sign-in line".into()));
            }
            self.stream.read_exact(&mut byte).map_err(io_error)?;
            line.push(byte[0]);
        }
        Ok(String::from_utf8_lossy(&line).trim_end().to_owned())
    }
}

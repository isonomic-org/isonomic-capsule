// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The values a message carries and their little-endian wire form: byte,
//! boolean, unsigned 32-bit, string, object path, signature, variant,
//! array, dict entry and struct, each at its alignment.
//!
//! An array of bytes is its own value ([`Value::Bytes`]): it is where a
//! secret travels, so it is zeroed when dropped and never printed.

use std::fmt;

use zeroize::Zeroizing;

/// How deep containers may nest in one value.
const MAX_DEPTH: usize = 32;

/// One value of a message.
#[derive(Clone, PartialEq, Eq)]
pub enum Value {
    /// `y`
    Byte(u8),
    /// `b`
    Bool(bool),
    /// `u`
    U32(u32),
    /// `s`
    Str(String),
    /// `o`
    Path(String),
    /// `g`
    Sig(String),
    /// `v`
    Variant(Box<Value>),
    /// `ay`
    Bytes(Zeroizing<Vec<u8>>),
    /// `a` of anything else: the signature of one item, and the items.
    Array(String, Vec<Value>),
    /// `{kv}`, an item of an array.
    Entry(Box<Value>, Box<Value>),
    /// `(...)`
    Struct(Vec<Value>),
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Byte(v) => write!(f, "Byte({v})"),
            Value::Bool(v) => write!(f, "Bool({v})"),
            Value::U32(v) => write!(f, "U32({v})"),
            Value::Str(v) => write!(f, "Str({v:?})"),
            Value::Path(v) => write!(f, "Path({v:?})"),
            Value::Sig(v) => write!(f, "Sig({v:?})"),
            Value::Variant(v) => write!(f, "Variant({v:?})"),
            // What the bytes are is never shown: they may be a secret.
            Value::Bytes(v) => write!(f, "Bytes({} bytes)", v.len()),
            Value::Array(sig, items) => write!(f, "Array({sig:?}, {items:?})"),
            Value::Entry(k, v) => write!(f, "Entry({k:?}, {v:?})"),
            Value::Struct(items) => write!(f, "Struct({items:?})"),
        }
    }
}

impl Value {
    pub fn str(text: &str) -> Value {
        Value::Str(text.into())
    }

    pub fn path(path: &str) -> Value {
        Value::Path(path.into())
    }

    pub fn bytes(bytes: &[u8]) -> Value {
        Value::Bytes(Zeroizing::new(bytes.to_vec()))
    }

    pub fn variant(value: Value) -> Value {
        Value::Variant(Box::new(value))
    }

    pub fn entry(key: Value, value: Value) -> Value {
        Value::Entry(Box::new(key), Box::new(value))
    }

    /// An array of object paths.
    pub fn paths<S: AsRef<str>>(paths: &[S]) -> Value {
        let items = paths.iter().map(|p| Value::path(p.as_ref())).collect();
        Value::Array("o".into(), items)
    }

    /// The text of a string, an object path or a signature.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(v) | Value::Path(v) | Value::Sig(v) => Some(v),
            _ => None,
        }
    }

    /// The items of an array or a struct.
    pub fn items(&self) -> Option<&[Value]> {
        match self {
            Value::Array(_, items) | Value::Struct(items) => Some(items),
            _ => None,
        }
    }

    /// The texts of an array of strings or object paths.
    pub fn texts(&self) -> Option<Vec<String>> {
        let items = self.items()?.iter();
        items.map(|v| v.as_str().map(str::to_owned)).collect()
    }

    /// This value's type signature.
    pub fn signature(&self) -> String {
        match self {
            Value::Byte(_) => "y".into(),
            Value::Bool(_) => "b".into(),
            Value::U32(_) => "u".into(),
            Value::Str(_) => "s".into(),
            Value::Path(_) => "o".into(),
            Value::Sig(_) => "g".into(),
            Value::Variant(_) => "v".into(),
            Value::Bytes(_) => "ay".into(),
            Value::Array(item, _) => format!("a{item}"),
            Value::Entry(k, v) => format!("{{{}{}}}", k.signature(), v.signature()),
            Value::Struct(items) => format!("({})", signature(items)),
        }
    }
}

/// The signature of `values`, one after another.
pub fn signature(values: &[Value]) -> String {
    values.iter().map(Value::signature).collect()
}

/// What the type starting with `code` is aligned to.
fn alignment(code: u8) -> usize {
    match code {
        b'y' | b'g' | b'v' => 1,
        b'(' | b'{' => 8,
        _ => 4,
    }
}

/// `values` in wire form, the first at offset 0.
pub fn encode(values: &[Value]) -> Result<Zeroizing<Vec<u8>>, String> {
    let mut out = Zeroizing::new(Vec::new());
    for value in values {
        put(&mut out, value, 0)?;
    }
    Ok(out)
}

fn pad(out: &mut Vec<u8>, to: usize) {
    while !out.len().is_multiple_of(to) {
        out.push(0);
    }
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    pad(out, 4);
    out.extend_from_slice(&value.to_le_bytes());
}

fn length(len: usize) -> Result<u32, String> {
    u32::try_from(len).map_err(|_| "a value is too long for a message".to_string())
}

fn put_text(out: &mut Vec<u8>, text: &str) -> Result<(), String> {
    if text.as_bytes().contains(&0) {
        return Err("a string in a message must not hold a zero byte".into());
    }
    put_u32(out, length(text.len())?);
    out.extend_from_slice(text.as_bytes());
    out.push(0);
    Ok(())
}

fn put_signature(out: &mut Vec<u8>, sig: &str) -> Result<(), String> {
    let len = u8::try_from(sig.len()).map_err(|_| "a signature is too long".to_string())?;
    split(sig)?;
    out.push(len);
    out.extend_from_slice(sig.as_bytes());
    out.push(0);
    Ok(())
}

fn put(out: &mut Vec<u8>, value: &Value, depth: usize) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err("a value nests too deep for a message".into());
    }
    match value {
        Value::Byte(v) => out.push(*v),
        Value::Bool(v) => put_u32(out, u32::from(*v)),
        Value::U32(v) => put_u32(out, *v),
        Value::Str(v) | Value::Path(v) => put_text(out, v)?,
        Value::Sig(v) => put_signature(out, v)?,
        Value::Variant(inner) => {
            put_signature(out, &inner.signature())?;
            put(out, inner, depth + 1)?;
        }
        Value::Bytes(bytes) => {
            // Room for the bytes and what usually follows, so the buffer
            // is not copied elsewhere (and left behind) as it grows.
            out.reserve(bytes.len() + 256);
            put_u32(out, length(bytes.len())?);
            out.extend_from_slice(bytes);
        }
        Value::Array(item, items) => {
            if split(item)?.len() != 1 {
                return Err(format!("{item} is not the type of one array item"));
            }
            put_u32(out, 0);
            let len_at = out.len() - 4;
            // The padding before the first item is not part of the length.
            pad(out, alignment(item.as_bytes()[0]));
            let start = out.len();
            for value in items {
                if value.signature() != *item {
                    return Err(format!("an array of {item} holds another type"));
                }
                put(out, value, depth + 1)?;
            }
            let len = length(out.len() - start)?;
            out[len_at..len_at + 4].copy_from_slice(&len.to_le_bytes());
        }
        Value::Entry(key, value) => {
            pad(out, 8);
            put(out, key, depth + 1)?;
            put(out, value, depth + 1)?;
        }
        Value::Struct(items) => {
            pad(out, 8);
            for value in items {
                put(out, value, depth + 1)?;
            }
        }
    }
    Ok(())
}

/// `signature` as its complete types, one per item.
pub fn split(signature: &str) -> Result<Vec<&str>, String> {
    let bytes = signature.as_bytes();
    let mut types = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let end = one(bytes, at)?;
        types.push(&signature[at..end]);
        at = end;
    }
    Ok(types)
}

/// Where the complete type starting at `at` ends.
fn one(sig: &[u8], at: usize) -> Result<usize, String> {
    let bad = || {
        format!(
            "the signature {} is not valid",
            String::from_utf8_lossy(sig)
        )
    };
    match sig.get(at).ok_or_else(bad)? {
        b'y' | b'b' | b'u' | b's' | b'o' | b'g' | b'v' => Ok(at + 1),
        b'a' => one(sig, at + 1),
        b'(' => {
            let mut next = one(sig, at + 1)?;
            while sig.get(next) != Some(&b')') {
                next = one(sig, next)?;
            }
            Ok(next + 1)
        }
        b'{' => {
            let key = *sig.get(at + 1).ok_or_else(bad)?;
            if !matches!(key, b'y' | b'b' | b'u' | b's' | b'o' | b'g') {
                return Err(bad());
            }
            let end = one(sig, at + 2)?;
            match sig.get(end) {
                Some(b'}') => Ok(end + 1),
                _ => Err(bad()),
            }
        }
        other if other.is_ascii_alphabetic() => Err(format!(
            "the type {} is not one this client reads",
            char::from(*other)
        )),
        _ => Err(bad()),
    }
}

/// The values of `signature` read from `bytes`, the first at offset 0.
pub fn decode(signature: &str, bytes: &[u8]) -> Result<Vec<Value>, String> {
    let mut reader = Reader { bytes, at: 0 };
    let types = split(signature)?;
    types.into_iter().map(|t| reader.value(t, 0)).collect()
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn align(&mut self, to: usize) {
        self.at = self.at.div_ceil(to) * to;
    }

    fn take(&mut self, len: usize) -> Result<&[u8], String> {
        let end = self.at.checked_add(len).filter(|e| *e <= self.bytes.len());
        let end = end.ok_or("a message ends before its values do")?;
        let taken = &self.bytes[self.at..end];
        self.at = end;
        Ok(taken)
    }

    fn u32(&mut self) -> Result<u32, String> {
        self.align(4);
        let raw = self.take(4)?;
        Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
    }

    /// `len` bytes of text and the zero byte that ends them.
    fn text(&mut self, len: usize) -> Result<String, String> {
        let text = self.take(len)?.to_vec();
        if self.take(1)? != [0] {
            return Err("a string in a message does not end where it says".into());
        }
        String::from_utf8(text).map_err(|_| "a string in a message is not text".to_string())
    }

    fn signature(&mut self) -> Result<String, String> {
        let len = usize::from(self.take(1)?[0]);
        self.text(len)
    }

    fn value(&mut self, sig: &str, depth: usize) -> Result<Value, String> {
        if depth > MAX_DEPTH {
            return Err("a message nests its values too deep".into());
        }
        let code = sig.as_bytes()[0];
        Ok(match code {
            b'y' => Value::Byte(self.take(1)?[0]),
            b'b' => match self.u32()? {
                0 => Value::Bool(false),
                1 => Value::Bool(true),
                _ => return Err("a boolean in a message is neither 0 nor 1".into()),
            },
            b'u' => Value::U32(self.u32()?),
            b's' | b'o' => {
                let len = self.u32()? as usize;
                let text = self.text(len)?;
                match code {
                    b's' => Value::Str(text),
                    _ => Value::Path(text),
                }
            }
            b'g' => Value::Sig(self.signature()?),
            b'v' => {
                let inner = self.signature()?;
                match split(&inner)?.as_slice() {
                    [one] => Value::variant(self.value(one, depth + 1)?),
                    _ => return Err("a variant in a message holds not one value".into()),
                }
            }
            b'a' if sig == "ay" => {
                let len = self.u32()? as usize;
                Value::bytes(self.take(len)?)
            }
            b'a' => {
                let item = &sig[1..];
                let len = self.u32()? as usize;
                self.align(alignment(item.as_bytes()[0]));
                let end = self.at.checked_add(len).filter(|e| *e <= self.bytes.len());
                let end = end.ok_or("an array in a message is longer than the message")?;
                let mut items = Vec::new();
                while self.at < end {
                    items.push(self.value(item, depth + 1)?);
                }
                if self.at != end {
                    return Err("an array in a message does not end where it says".into());
                }
                Value::Array(item.into(), items)
            }
            b'(' => {
                self.align(8);
                let types = split(&sig[1..sig.len() - 1])?;
                let items = types.into_iter().map(|t| self.value(t, depth + 1));
                Value::Struct(items.collect::<Result<_, _>>()?)
            }
            b'{' => {
                self.align(8);
                let key = self.value(&sig[1..2], depth + 1)?;
                let value = self.value(&sig[2..sig.len() - 1], depth + 1)?;
                Value::entry(key, value)
            }
            _ => return Err(format!("the type {sig} is not one this client reads")),
        })
    }
}

// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Vault's one encoding: numbers big-endian, a 32-bit length before bytes
//! and lists, flags as 0 or 1, and nothing left over at the end.

/// Why bytes from Vault could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Malformed {
    /// They ended early.
    Short,
    /// Bytes were left over.
    Trailing,
    /// A length is over its limit or over what is left.
    TooLong,
    /// A tag, flag or version that is not defined.
    BadValue,
}

impl std::fmt::Display for Malformed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Short => "the reply ended early",
            Self::Trailing => "the reply had bytes left over",
            Self::TooLong => "a length in the reply is too long",
            Self::BadValue => "the reply holds a value this version doesn't know",
        })
    }
}

impl std::error::Error for Malformed {}

/// Writes values in Vault's encoding.
#[derive(Debug, Default)]
pub struct Out(Vec<u8>);

impl Out {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }

    pub fn flag(&mut self, v: bool) -> &mut Self {
        self.u8(u8::from(v))
    }

    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.raw(&v.to_be_bytes())
    }

    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.raw(&v.to_be_bytes())
    }

    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.raw(&v.to_be_bytes())
    }

    /// Bytes of a length both sides know.
    pub fn raw(&mut self, v: &[u8]) -> &mut Self {
        self.0.extend_from_slice(v);
        self
    }

    /// A count or a length. Every limit of Vault's fits 32 bits.
    pub fn len(&mut self, n: usize) -> &mut Self {
        self.u32(u32::try_from(n).unwrap_or(u32::MAX))
    }

    /// Bytes with their length first.
    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.len(v.len()).raw(v)
    }

    pub fn put<T: Put + ?Sized>(&mut self, v: &T) -> &mut Self {
        v.write(self);
        self
    }

    /// A flag, then the value when there is one.
    pub fn maybe<T: Put>(&mut self, v: Option<&T>) -> &mut Self {
        self.flag(v.is_some());
        if let Some(v) = v {
            v.write(self);
        }
        self
    }

    pub fn list<T: Put>(&mut self, items: &[T]) -> &mut Self {
        self.len(items.len());
        for item in items {
            item.write(self);
        }
        self
    }

    pub fn done(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.0)
    }
}

/// Reads Vault's encoding. Never panics, whatever the bytes.
#[derive(Debug)]
pub struct In<'a>(&'a [u8]);

impl<'a> In<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8], Malformed> {
        let (head, rest) = self.0.split_at_checked(n).ok_or(Malformed::Short)?;
        self.0 = rest;
        Ok(head)
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], Malformed> {
        let mut out = [0; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    pub fn u8(&mut self) -> Result<u8, Malformed> {
        Ok(self.array::<1>()?[0])
    }

    pub fn flag(&mut self) -> Result<bool, Malformed> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Malformed::BadValue),
        }
    }

    pub fn u16(&mut self) -> Result<u16, Malformed> {
        Ok(u16::from_be_bytes(self.array()?))
    }

    pub fn u32(&mut self) -> Result<u32, Malformed> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    pub fn u64(&mut self) -> Result<u64, Malformed> {
        Ok(u64::from_be_bytes(self.array()?))
    }

    /// A length no more than `max`, nor than what is left.
    fn len(&mut self, max: usize) -> Result<usize, Malformed> {
        let n = usize::try_from(self.u32()?).map_err(|_| Malformed::TooLong)?;
        if n > max || n > self.0.len() {
            return Err(Malformed::TooLong);
        }
        Ok(n)
    }

    pub fn bytes(&mut self, max: usize) -> Result<Vec<u8>, Malformed> {
        let n = self.len(max)?;
        Ok(self.take(n)?.to_vec())
    }

    pub fn get<T: Take>(&mut self) -> Result<T, Malformed> {
        T::read(self)
    }

    pub fn maybe<T: Take>(&mut self) -> Result<Option<T>, Malformed> {
        Ok(if self.flag()? {
            Some(T::read(self)?)
        } else {
            None
        })
    }

    /// A list of at most `max`. Each item takes a byte or more, so a count
    /// larger than what is left is refused before anything is kept.
    pub fn list<T: Take>(&mut self, max: usize) -> Result<Vec<T>, Malformed> {
        let n = self.len(max)?;
        (0..n).map(|_| T::read(self)).collect()
    }

    pub fn end(self) -> Result<(), Malformed> {
        match self.0.is_empty() {
            true => Ok(()),
            false => Err(Malformed::Trailing),
        }
    }
}

/// A value that can be written in Vault's encoding.
pub trait Put {
    fn write(&self, out: &mut Out);

    fn to_bytes(&self) -> Vec<u8> {
        let mut out = Out::new();
        self.write(&mut out);
        out.done()
    }
}

/// A value that can be read from Vault's encoding, in its one form.
pub trait Take: Sized {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed>;

    /// Exactly one value, nothing after it.
    fn from_bytes(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut from = In::new(bytes);
        let value = Self::read(&mut from)?;
        from.end()?;
        Ok(value)
    }
}

impl<const N: usize> Put for [u8; N] {
    fn write(&self, out: &mut Out) {
        out.raw(self);
    }
}

impl<const N: usize> Take for [u8; N] {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        from.array()
    }
}

impl Put for u64 {
    fn write(&self, out: &mut Out) {
        out.u64(*self);
    }
}

impl Take for u64 {
    fn read(from: &mut In<'_>) -> Result<Self, Malformed> {
        from.u64()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_count_larger_than_the_bytes_is_refused() {
        let bytes = u32::MAX.to_be_bytes();
        assert_eq!(
            In::new(&bytes).list::<u64>(usize::MAX),
            Err(Malformed::TooLong)
        );
    }

    #[test]
    fn a_flag_is_zero_or_one() {
        assert_eq!(In::new(&[2]).flag(), Err(Malformed::BadValue));
    }

    #[test]
    fn nothing_may_follow_a_value() {
        assert_eq!(u64::from_bytes(&[0; 9]), Err(Malformed::Trailing));
    }

    proptest! {
        #[test]
        fn what_is_written_reads_back(a: u64, b: Vec<u8>, c: Option<u64>, d: Vec<u64>, e: bool) {
            let bytes = Out::new().u64(a).bytes(&b).maybe(c.as_ref()).list(&d).flag(e).done();
            let mut from = In::new(&bytes);
            prop_assert_eq!(from.u64().unwrap(), a);
            prop_assert_eq!(from.bytes(usize::MAX).unwrap(), b);
            prop_assert_eq!(from.maybe::<u64>().unwrap(), c);
            prop_assert_eq!(from.list::<u64>(usize::MAX).unwrap(), d);
            prop_assert_eq!(from.flag().unwrap(), e);
            prop_assert!(from.end().is_ok());
        }
    }
}

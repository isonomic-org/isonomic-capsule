// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The recovery kit's secrets in memory: compared in constant time, and
//! cleared when dropped.
//!
//! **Comparing.** Whatever the typed words lead to (the seed's fingerprints,
//! a word of the list, the checksum) is compared with [`same`], whose time
//! depends on the lengths only, never on how many leading bytes agree. So
//! how long a refusal takes says nothing about how close the words were.
//!
//! **Clearing.** A seed is a [`Seed`], and the words the engine makes are
//! [`Words`]: both overwrite their bytes with zeros when dropped, as does
//! every working buffer the words pass through on their way to a seed.
//!
//! **What this cannot reach.** Copies made before the engine holds the
//! words (the frame the broker read, the strings the wire types decoded)
//! and the words in a reply once it is written belong to the wire types,
//! which do not clear themselves yet. The SHA-256 hasher's own working
//! buffer is not zeroed, nor the larger copy `to_lowercase` may make of a
//! word typed with other than plain letters. Nor does anything here control what
//! the allocator, the operating system or a swap file kept of memory
//! before it was cleared.

use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

use crate::recovery::SEED_BYTES;

/// A recovery seed, zeroed when dropped.
pub type Seed = Zeroizing<[u8; SEED_BYTES]>;

/// Whether `a` and `b` hold the same bytes, in time that depends only on
/// their lengths.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

/// The 24 words of a kit the engine made, cleared when dropped. Reads as a
/// list of words; its `Debug` never shows them, and two lists are compared
/// in constant time.
#[derive(Clone, Default)]
pub struct Words(Vec<String>);

impl Words {
    pub fn new(words: Vec<String>) -> Self {
        Self(words)
    }

    /// The words, for a reply: this list is left empty.
    pub fn take(&mut self) -> Vec<String> {
        std::mem::take(&mut self.0)
    }

    /// Overwrite every word with zeros and empty the list, as a drop does.
    pub fn clear(&mut self) {
        self.0.zeroize();
    }
}

impl Drop for Words {
    fn drop(&mut self) {
        self.clear();
    }
}

impl std::ops::Deref for Words {
    type Target = [String];

    fn deref(&self) -> &[String] {
        &self.0
    }
}

impl std::ops::DerefMut for Words {
    fn deref_mut(&mut self) -> &mut [String] {
        &mut self.0
    }
}

impl PartialEq for Words {
    fn eq(&self, other: &Self) -> bool {
        let mut equal = self.0.len().ct_eq(&other.0.len());
        for (a, b) in self.0.iter().zip(&other.0) {
            equal &= a.as_bytes().ct_eq(b.as_bytes());
        }
        equal.into()
    }
}

impl Eq for Words {}

impl std::fmt::Debug for Words {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Words([{} words, hidden])", self.0.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_is_byte_equality() {
        assert!(same(b"", b""));
        assert!(same(b"abc", b"abc"));
        assert!(!same(b"abc", b"abd"));
        assert!(!same(b"abc", b"xbc"));
        assert!(!same(b"abc", b"ab"));
        assert!(!same(b"ab", b"abc"));
    }

    #[test]
    fn words_compare_whole_and_never_print() {
        let words = |text: &str| Words::new(text.split(' ').map(String::from).collect());
        assert_eq!(words("abandon zoo"), words("abandon zoo"));
        assert_ne!(words("abandon zoo"), words("abandon zone"));
        assert_ne!(words("abandon zoo"), words("abandon"));
        assert_ne!(words("abandon"), words("abandon zoo"));
        let shown = format!("{:?}", words("abandon zoo"));
        assert_eq!(shown, "Words([2 words, hidden])");
    }

    #[test]
    fn taken_or_cleared_words_are_no_longer_held() {
        let mut words = Words::new(vec!["abandon".into(), "zoo".into()]);
        let taken = words.take();
        assert_eq!(taken, ["abandon", "zoo"]);
        assert!(words.is_empty(), "the reply holds them now, not this list");

        let mut words = Words::new(taken);
        words.clear();
        assert!(words.is_empty());
        // What a drop runs, on a list still held: every word overwritten.
        let mut word = String::from("abandon");
        word.zeroize();
        assert!(word.is_empty());
    }

    #[test]
    fn a_seed_is_zeroed_in_place() {
        let mut seed: Seed = Zeroizing::new([7u8; SEED_BYTES]);
        seed.zeroize();
        assert_eq!(*seed, [0u8; SEED_BYTES]);
    }
}

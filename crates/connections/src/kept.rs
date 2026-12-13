// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Which sign-in of a connection is current, so a slow one never outlives
//! a newer one or the connection. Each connection in the list has a
//! generation, from one count that never repeats; a new sign-in takes a
//! new one, and removing the connection drops it. A refresh carries the
//! generation its grant was read under and writes the refreshed grant
//! only while that generation is still the connection's. The check and
//! the write are under the one lock that removing a connection and
//! keeping a sign-in take too, so a refresh that finishes after the
//! connection was removed, or after the person signed in again, writes
//! nothing to the vault and its token is not used.

use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Default)]
pub(crate) struct Kept {
    inner: Mutex<Generations>,
}

#[derive(Default)]
struct Generations {
    next: u64,
    of: HashMap<String, u64>,
}

impl Generations {
    fn fresh(&mut self, id: &str) -> u64 {
        self.next += 1;
        self.of.insert(id.to_string(), self.next);
        self.next
    }
}

impl Kept {
    fn lock(&self) -> std::sync::MutexGuard<'_, Generations> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A connection in the list, with the sign-in it has, if any.
    pub fn add(&self, id: &str) {
        self.lock().fresh(id);
    }

    /// Run `read` (the vault read of a sign-in) with the generation it
    /// belongs to: `None` once the connection is removed.
    pub fn read<T>(&self, id: &str, read: impl FnOnce() -> T) -> (Option<u64>, T) {
        let g = self.lock();
        (g.of.get(id).copied(), read())
    }

    /// Keep a new sign-in with `write`, as a new generation: not when the
    /// connection was removed (then `Ok(false)`).
    pub fn sign_in(
        &self,
        id: &str,
        write: impl FnOnce() -> Result<(), String>,
    ) -> Result<bool, String> {
        let mut g = self.lock();
        if !g.of.contains_key(id) {
            return Ok(false);
        }
        write()?;
        g.fresh(id);
        Ok(true)
    }

    /// Write a refreshed grant with `write`, only while `generation` is
    /// still the connection's (else `Ok(false)`).
    pub fn refresh(
        &self,
        id: &str,
        generation: Option<u64>,
        write: impl FnOnce() -> Result<(), String>,
    ) -> Result<bool, String> {
        let g = self.lock();
        if generation.is_none() || g.of.get(id).copied() != generation {
            return Ok(false);
        }
        write()?;
        Ok(true)
    }

    /// The connection is gone: run `forget` (the vault deletes) so that no
    /// refresh or sign-in writes after it.
    pub fn remove(&self, id: &str, forget: impl FnOnce()) {
        let mut g = self.lock();
        g.of.remove(id);
        forget();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok() -> Result<(), String> {
        Ok(())
    }

    #[test]
    fn a_refresh_writes_only_for_the_current_sign_in() {
        let kept = Kept::default();
        kept.add("a");
        let (old, ()) = kept.read("a", || ());
        assert_eq!(kept.refresh("a", old, ok), Ok(true));
        assert_eq!(kept.sign_in("a", ok), Ok(true));
        assert_eq!(kept.refresh("a", old, ok), Ok(false), "signed in again");
        let (new, ()) = kept.read("a", || ());
        assert_eq!(kept.refresh("a", new, ok), Ok(true));
        kept.remove("a", || {});
        assert_eq!(kept.refresh("a", new, ok), Ok(false), "removed");
        assert_eq!(kept.sign_in("a", ok), Ok(false), "removed");
        // The same id added again never takes an old generation.
        kept.add("a");
        assert_eq!(kept.refresh("a", new, ok), Ok(false));
        assert_eq!(kept.refresh("a", None, ok), Ok(false));
    }

    #[test]
    fn nothing_is_written_when_the_check_fails() {
        let kept = Kept::default();
        let mut wrote = false;
        assert_eq!(
            kept.sign_in("gone", || {
                wrote = true;
                Ok(())
            }),
            Ok(false)
        );
        assert!(!wrote);
        kept.add("a");
        let failed = kept.sign_in("a", || Err("locked".into()));
        assert_eq!(failed, Err("locked".to_string()));
        // A failed write takes no new generation.
        let (g, ()) = kept.read("a", || ());
        assert_eq!(g, Some(1));
    }
}

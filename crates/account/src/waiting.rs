// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Waiting for the end of a sign-in on the page, by the window that began
//! it. One end answers one wait. A wait dropped before the browser is back
//! stops the sign-in: nothing signs in that nobody is waiting for.

use connections::loopback::{TOO_LONG, TURNED_DOWN};

use crate::{Account, Accounts, Progress};

/// How a sign-in ended without signing the person in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// The person turned it down, or it was cancelled or replaced.
    Declined,
    /// The page is too old, ended before, or was never this engine's.
    Expired,
    /// The wallet was not taken, and why, in words to show.
    Refused(String),
}

/// Stops the sign-in `session` names when dropped, if it still waits.
struct Waiter<'a>(&'a Accounts, &'a str);

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        self.0.cancel_page(self.1);
    }
}

impl Accounts {
    /// Whether there is a page to sign in on.
    pub(crate) fn has_page(&self) -> bool {
        self.page.is_some()
    }

    /// Call `tell` once each sign-in on the page is kept. Set once.
    pub(crate) fn when_signed_in(&self, tell: impl Fn() + Send + Sync + 'static) {
        let _ = self.signed_in.set(Box::new(tell));
    }

    /// Stop the sign-in `session` names, if it still waits for the browser.
    pub fn cancel_page(&self, session: &str) {
        if self.lock().session.as_deref() == Some(session) {
            self.cancel();
        }
    }

    /// Wait until the sign-in `session` names ends; the account if the
    /// person signed in.
    pub async fn finished(&self, session: &str) -> Result<Account, Ended> {
        let mut progress = self.progress();
        {
            let mut current = self.lock();
            if current.session.as_deref() != Some(session) || current.awaited {
                return Err(Ended::Expired);
            }
            current.awaited = true;
        }
        let _waiter = Waiter(self, session);
        loop {
            let now = progress.borrow_and_update().clone();
            if self.lock().session.as_deref() != Some(session) {
                return Err(Ended::Declined);
            }
            let ended = match now {
                Progress::Waiting | Progress::Finishing => {
                    // The sender is `self`'s: it does not end first.
                    let _ = progress.changed().await;
                    continue;
                }
                Progress::Idle => match self.account() {
                    Ok(Some(account)) => Ok(account),
                    Ok(None) => Err(Ended::Declined),
                    Err(e) => Err(Ended::Refused(e.to_string())),
                },
                Progress::Failed(why) if why == TURNED_DOWN => Err(Ended::Declined),
                Progress::Failed(why) if why == TOO_LONG => Err(Ended::Expired),
                Progress::Failed(why) => Err(Ended::Refused(why)),
            };
            let mut current = self.lock();
            if current.session.as_deref() == Some(session) {
                current.session = None;
            }
            return ended;
        }
    }
}

/// A short code for the window and the page to show, such as `WDJB-MJHT`:
/// letters that are not taken for one another, and no vowels.
pub(crate) fn code() -> Result<String, String> {
    const LETTERS: &[u8] = b"BCDFGHJKLMNPQRSTVWXZ";
    let random = connections::oauth::random(32)?;
    let letters = random.bytes().take(8).enumerate();
    Ok(letters.fold(String::new(), |mut code, (i, byte)| {
        if i == 4 {
            code.push('-');
        }
        code.push(char::from(LETTERS[usize::from(byte) % LETTERS.len()]));
        code
    }))
}

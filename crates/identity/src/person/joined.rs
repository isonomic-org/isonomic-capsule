// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Learning that another computer signed in to the person's email account.
//!
//! [`Person::email_catch_up`] reads the account from the sign-in service,
//! keeps its longer key log here (so the computers list grows), and gives
//! the computers that joined since this one last looked, oldest first.
//! The identity library decides what is news (`iam_email_login::notices`).
//!
//! What has been told is kept in `identity/joins-shown.json`, so a notice
//! is given once, across restarts. Only the joins the caller says it told
//! are kept: one nobody heard (no window was open) comes again next time.
//! The first look counts everything in the log kept here as told already,
//! since those computers are not news to this one.

use iam_account::notice::{JoinId, Shown};
use iam_account::Reach;
use iam_email_login::{notices, Client, NewComputer, Service};
use id_core::Digest;
use serde::{Deserialize, Serialize};

use super::{EmailError, IdentityError, Person};

/// The version of `joins-shown.json` this build writes and reads.
const VERSION: u32 = 1;

/// `identity/joins-shown.json`.
#[derive(Serialize, Deserialize)]
struct Kept {
    version: u32,
    /// The account the joins are of.
    id: String,
    /// Each join told: its entry's digest and the key it added, in hex.
    shown: Vec<(String, String)>,
}

impl Person {
    fn shown_file(&self) -> std::path::PathBuf {
        self.root.join("identity").join("joins-shown.json")
    }

    /// The joins told already for account `id`, or `None` if never looked.
    fn read_shown(&self, id: &str) -> Result<Option<Shown>, IdentityError> {
        let text = match std::fs::read_to_string(self.shown_file()) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(IdentityError::Unreadable(e.to_string())),
        };
        // A damaged file, or one of another account, starts over as never
        // looked: nothing in the log here is told again.
        let Some(kept) = serde_json::from_str::<Kept>(&text)
            .ok()
            .filter(|k| k.version == VERSION && k.id == id)
        else {
            return Ok(None);
        };
        let digest = |hex: &str| from_hex(hex).map(Digest::from_bytes);
        Ok(Some(
            kept.shown
                .iter()
                .filter_map(|(entry, key)| {
                    Some(JoinId {
                        entry: digest(entry)?,
                        key: digest(key)?,
                    })
                })
                .collect(),
        ))
    }

    fn keep_shown(&self, id: &str, shown: &Shown) -> Result<(), IdentityError> {
        let kept = Kept {
            version: VERSION,
            id: id.to_string(),
            shown: shown
                .ids()
                .map(|j| (j.entry.to_hex(), j.key.to_hex()))
                .collect(),
        };
        let text = serde_json::to_string_pretty(&kept).expect("plain fields serialize");
        crate::files::write_whole(&self.shown_file(), text.as_bytes())
            .map_err(|e| IdentityError::Save(e.to_string()))
    }

    /// Read the email account from `service` and give each computer that
    /// joined it since the last look to `tell`, oldest first; `tell` says
    /// whether it was told. Nothing for an ID that is no email account.
    /// Gives how many were told.
    pub(crate) fn email_catch_up(
        &self,
        service: &mut dyn Service,
        tell: &mut dyn FnMut(&NewComputer) -> bool,
    ) -> Result<usize, EmailError> {
        let Some(id) = self.email_login()? else {
            return Ok(0);
        };
        let (_, device) = self.signer()?;
        let _kit = self.kit_lock();
        let have = self
            .read()?
            .ok_or_else(|| IdentityError::Unreadable("it is gone".into()))?;
        if have.id() != &id {
            return Ok(0);
        }
        let id = id.as_str().to_string();
        let mut shown = match self.read_shown(&id)? {
            Some(shown) => shown,
            None => {
                let shown = Shown::caught_up(&have);
                self.keep_shown(&id, &shown)?;
                shown
            }
        };
        let client = Client::new(&device, Reach::default());
        let held = client.fetch(service, &have, self.now())?;
        if held.log.entries().len() > have.entries().len() {
            // Committing the same managed key: still an email account.
            self.write(&held.log)?;
            self.keep_managed(&held.log, &held.managed)?;
            let _ = self.logs.accept(held.log.entries());
        }
        let own = device_public(&device);
        // `notices` marks every join it gives; only those told are kept.
        let mut looked = shown.clone();
        let news = notices(&mut looked, &held.log, &held.admissions, &own);
        let mut told = 0;
        for computer in &news {
            if tell(computer) {
                shown.show(&computer.join, &own);
                told += 1;
            }
        }
        if told > 0 {
            self.keep_shown(&id, &shown)?;
        }
        Ok(told)
    }
}

/// A digest from its lowercase hexadecimal text.
fn from_hex(hex: &str) -> Option<[u8; 32]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, pair) in bytes.chunks(2).enumerate() {
        let text = std::str::from_utf8(pair).ok()?;
        out[i] = u8::from_str_radix(text, 16).ok()?;
    }
    Some(out)
}

fn device_public(device: &id_keys::StoredKey) -> id_core::PublicKey {
    id_core::Signer::public_key(device)
}

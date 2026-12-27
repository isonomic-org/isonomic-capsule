// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the recovery kit's calls give back: the kit given to the shell,
//! what a restore came to, and why either was refused. Read through
//! [`crate::kit`].

use std::path::Path;

use crate::kit::KitError;
use crate::secret::Words;

/// A kit given to the shell: the ID, the words to write down, and the
/// document to save (which does not hold them).
#[derive(Clone)]
pub struct Exported {
    pub id: String,
    pub words: Words,
    pub document: String,
}

/// What a restore came to: the same ID, and the new kit that replaces the
/// spent one; `kit_made` says when the kit that was used had been made, and
/// `note` says what the person must now do.
#[derive(Clone)]
pub struct Restored {
    pub id: String,
    pub words: Words,
    pub document: String,
    pub kit_made: u64,
    pub note: String,
}

/// The words never show in a debug print, so never in a panic message.
const HIDDEN: &str = "[24 words, hidden]";

impl std::fmt::Debug for Exported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Exported")
            .field("id", &self.id)
            .field("words", &HIDDEN)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Restored {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Restored")
            .field("id", &self.id)
            .field("words", &HIDDEN)
            .field("kit_made", &self.kit_made)
            .finish_non_exhaustive()
    }
}

/// What the person reads after a restore.
pub fn restored_note(kit_made: u64) -> String {
    let made = registry::check::stamp(kit_made);
    let day = format!("{}-{}-{}", &made[..4], &made[4..6], &made[6..8]);
    format!(
        "Your Isonomic ID is back on this Mac. The recovery kit you used (made {day}) is now \
         spent: save the new kit, then destroy the old one. If your ID changed on the old Mac \
         after {day}, those later changes are set aside."
    )
}

/// What a restore's note adds when the kit's status could not be kept
/// (`cause`): the new kit is given all the same, so it is saved now, and
/// showing the kit again afterwards gives the same words to confirm.
pub fn status_not_kept(cause: &str) -> String {
    format!(
        "Isonomic couldn't record that the new kit was given ({cause}). Save the new kit now; \
         afterwards, show your recovery kit again to confirm it is saved."
    )
}

/// Why export or restore was refused.
#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    #[error("The person must ask for their recovery kit before it is shown.")]
    NotAsked,
    #[error("There is no Isonomic ID on this Mac yet.")]
    NoId,
    #[error("There is no recovery kit to confirm yet: show the recovery kit first.")]
    NotExported,
    /// The kit was confirmed saved, and its seed is no longer kept.
    #[error(
        "Your recovery kit is saved, and this Mac no longer keeps its words, so it can't show \
         them again. Keep the kit you saved somewhere safe."
    )]
    Saved,
    #[error(transparent)]
    Kit(#[from] KitError),
    #[error(transparent)]
    Identity(#[from] crate::IdentityError),
    #[error("Isonomic couldn't keep the recovery kit's record ({0}).")]
    Save(String),
    /// A restore that set this Mac's unused ID aside failed, and the ID
    /// was put back: nothing was changed.
    #[error("{0} This Mac's own Isonomic ID is still in place.")]
    PutBack(crate::IdentityError),
    /// A restore, or setting this Mac's unused ID aside for it, failed
    /// part-way, and the ID's records could not all be put back: those not
    /// put back are in the folder named. None of them was deleted.
    #[error(
        "Isonomic couldn't restore the ID from this kit ({cause}), nor put all of this Mac's \
         own ID back ({back}). What was not put back is kept in {aside}; none of it was \
         deleted."
    )]
    NotPutBack {
        cause: String,
        back: String,
        aside: String,
    },
}

impl RecoveryError {
    pub(crate) fn not_put_back(cause: String, back: std::io::Error, aside: &Path) -> Self {
        Self::NotPutBack {
            cause,
            back: back.to_string(),
            aside: aside.display().to_string(),
        }
    }
}

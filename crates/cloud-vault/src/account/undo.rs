// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use id_backup::Root;

use crate::codec::Take;
use crate::error::Error;
use crate::keys::sha256;
use crate::wire::{body_digest, Checkpoint, Op, UndoArgs, UndoProof};

use super::{damaged, lock, Account};

impl Account {
    /// Whether the root's backup-auth key asked for the undo `proof` is
    /// of, for this record, after the newest head was signed.
    pub(super) fn undo_holds(
        &self,
        proof: Option<&UndoProof>,
        newest: &Checkpoint,
        live: u64,
    ) -> bool {
        proof.is_some_and(|proof| {
            let request = id_core::backup::Request::open(&proof.request);
            let leaf: id_core::Digest = self.session.finder.leaf().into();
            *proof.request.signer() == self.opening.auth
                && UndoArgs::from_bytes(&proof.args)
                    .is_ok_and(|args| args.names(&newest.stream, live))
                && request.is_ok_and(|request| {
                    request.op == Op::AccountUndo.signed_name()
                        && request.person == self.me.person
                        && request.leaf == leaf
                        && request.at >= newest.at
                        && request.body == body_digest(&proof.args, &sha256(&[]), 0)
                })
        })
    }

    /// Takes the record back to position `to` of its history, signed by
    /// the root's backup-auth key: nothing else may.
    pub fn undo(&self, root: &Root, to: u64) -> Result<(), Error> {
        self.refresh()?;
        let args = lock(&self.read)
            .undo_names
            .iter()
            .find(|args| args.to == to)
            .ok_or_else(|| damaged("the restore position is unavailable"))?
            .checked_bytes()?;
        self.by_root(root, Op::AccountUndo, &args)
    }
}

// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Each `backup.*` call. Folders and names were checked by `proto::auth`
//! before they come here.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use archive::{Destination as _, Folder, Head};
use isonomic_proto::backup::{
    Backup as State, Configure, Destination, Problem, Restore, RestoreReady, Snapshot, Snapshots,
    Work,
};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};

use crate::errors::{self, code};
use crate::progress::Progress;
use crate::{kept, key, Inner};

pub(crate) async fn answer(inner: Arc<Inner>, call: Call) -> Result<Reply, WireError> {
    match call {
        Call::BackupGet(_) => Ok(Reply::Backup(Box::new(inner.state()))),
        Call::BackupConfigure(change) => {
            configure(&inner, change).map(|b| Reply::Backup(Box::new(b)))
        }
        Call::BackupNow(now) => save(&inner, now.after).await.map(Reply::Snapshot),
        Call::BackupSnapshots(list) => snapshots(&inner, list.folder).await.map(Reply::Snapshots),
        Call::BackupRestore(restore) => fetch(&inner, restore).await.map(Reply::RestoreReady),
        Call::BackupRestoreCancel(_) => cancel(&inner).map(|()| Reply::Done {}),
        other => Err(broker::account::not_served(&other)),
    }
}

fn folder_of(destination: &Destination) -> Option<&str> {
    match destination {
        Destination::Folder { path } => Some(path),
        _ => None,
    }
}

fn configure(inner: &Arc<Inner>, change: Configure) -> Result<State, WireError> {
    let kept = inner.kept.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let moves = change
        .destination
        .as_ref()
        .is_some_and(|to| Some(to) != kept.destination.as_ref());
    if moves
        && inner
            .running
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
    {
        return Err(errors::running());
    }
    let has_destination = change.destination.is_some() || kept.destination.is_some();
    if change.automatic == Some(true) && !has_destination {
        return Err(errors::no_destination());
    }
    let now = inner.now();
    inner.keep(|kept| {
        if moves {
            kept.destination = change.destination;
            // The next save there starts from what that folder holds.
            kept.last = None;
            kept.problem = None;
        }
        if let Some(automatic) = change.automatic {
            if automatic && !kept.automatic {
                kept.since = Some(now);
            }
            kept.automatic = automatic;
        }
        if let Some(every) = change.every {
            kept.every = every;
        }
    })?;
    Ok(inner.state())
}

/// One save to the destination. `after` is the number of another
/// computer's snapshot the person chose to save on top of.
pub(crate) async fn save(inner: &Arc<Inner>, after: Option<u64>) -> Result<Snapshot, WireError> {
    let kept = inner.kept.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let destination = kept
        .destination
        .clone()
        .ok_or_else(errors::no_destination)?;
    let path = folder_of(&destination)
        .ok_or_else(|| code(ErrorCode::BackupFailed, "this engine cannot back up there"))?
        .to_string();
    let progress = Progress::start(inner, Work::Saving).ok_or_else(errors::running)?;
    let saved = saving(inner, &path, kept.last, after, Arc::new(progress)).await;
    let now = inner.now();
    let kept_now = match &saved {
        Ok(head) => {
            let head = head.clone();
            inner.keep(|kept| {
                kept.last = Some(head);
                kept.problem = None;
            })
        }
        Err(error) => {
            let problem = Problem {
                code: error.code,
                message: error.message.clone(),
                at: now,
            };
            inner.keep(|kept| kept.problem = Some(problem))
        }
    };
    let head = saved?;
    kept_now?;
    Ok(inner.snapshot(&inner.options.capsule_id, &head))
}

async fn saving(
    inner: &Arc<Inner>,
    path: &str,
    last: Option<Head>,
    after: Option<u64>,
    progress: Arc<Progress>,
) -> Result<Head, WireError> {
    let to = Folder::new(path);
    if !to.reachable() {
        return Err(errors::unreachable(path));
    }
    let id = inner.options.capsule_id.clone();
    let failed = |e: String| code(ErrorCode::BackupFailed, e);
    let last = match after {
        None => last,
        // Only that one: if yet another came since, it is a conflict again.
        Some(number) => Some(
            to.head_numbered(&id, number)
                .map_err(|e| failed(e.to_string()))?
                .ok_or_else(|| {
                    code(
                        ErrorCode::NotFound,
                        format!("there is no snapshot {number}"),
                    )
                })?,
        ),
    };
    let key = key::own(&inner.options.vault, &id).map_err(failed)?;
    inner.options.pause.pause().await.map_err(failed)?;
    let (paused, path) = (Arc::clone(inner), path.to_string());
    let saved = tokio::task::spawn_blocking(move || {
        let quiet = archive::Quiet::paused(&paused.options.paths)?;
        let (to, now) = (Folder::new(path), paused.now());
        let engine = &paused.options.engine;
        let saved =
            archive::save_watched(&quiet, &key, &to, last.as_ref(), engine, now, &*progress);
        saved.map(|saved| (saved, key))
    })
    .await;
    inner.options.pause.resume().await;
    let saved = saved.map_err(|e| code(ErrorCode::Internal, e.to_string()))?;
    let (saved, key) = saved.map_err(|e| errors::of_save(e, |head| inner.snapshot(&id, head)))?;
    keep_note(inner, &to, &id, &key);
    Ok(saved.head)
}

/// The key's copy for the person's kit, beside the snapshots. A save
/// without one still counts: only a restore elsewhere needs it.
fn keep_note(inner: &Inner, to: &Folder, id: &str, key: &archive::ArchiveKey) {
    let Some((kit, seal)) = inner.options.seal.current() else {
        capsule_core::log::line(
            "backup: no recovery kit on this computer yet, so the key was not left beside the \
             snapshots; another computer cannot open them until one is",
        );
        return;
    };
    let there = to.note(id).ok().flatten();
    if key::current(there.as_deref(), key, &kit) {
        return;
    }
    if let Err(e) = to.put_note(id, &key::seal(key, &kit, &seal, id)) {
        capsule_core::log::line(&format!(
            "backup: the key's sealed copy was not written ({e})"
        ));
    }
}

async fn snapshots(inner: &Arc<Inner>, folder: Option<String>) -> Result<Snapshots, WireError> {
    let (path, only) = match folder {
        Some(path) => (path, None),
        None => {
            let kept = inner.kept.lock().unwrap_or_else(|p| p.into_inner()).clone();
            match kept.destination.as_ref().and_then(folder_of) {
                Some(path) => (path.to_string(), Some(inner.options.capsule_id.clone())),
                None => return Ok(Snapshots::default()),
            }
        }
    };
    let inner = Arc::clone(inner);
    let listed = tokio::task::spawn_blocking(move || {
        let to = Folder::new(&path);
        if !to.reachable() {
            return Err(errors::unreachable(&path));
        }
        let failed = |e: archive::Refused| code(ErrorCode::BackupFailed, e.to_string());
        let names = match only {
            Some(own) => vec![own],
            None => to.backups().map_err(failed)?,
        };
        let mut items = Vec::new();
        for name in names {
            for head in to.snapshots(&name).map_err(failed)? {
                items.push(inner.snapshot(&name, &head));
            }
        }
        items.sort_by_key(|s| std::cmp::Reverse((s.made_at, s.number)));
        // A folder cannot prove which is the newest: no `as_of`.
        Ok(Snapshots { items, as_of: None })
    });
    listed
        .await
        .map_err(|e| code(ErrorCode::Internal, e.to_string()))?
}

async fn fetch(inner: &Arc<Inner>, restore: Restore) -> Result<RestoreReady, WireError> {
    let progress = Progress::start(inner, Work::Fetching).ok_or_else(errors::running)?;
    let fetched = fetching(inner, &restore, Arc::new(progress)).await;
    inner.changed();
    fetched
}

async fn fetching(
    inner: &Arc<Inner>,
    restore: &Restore,
    progress: Arc<Progress>,
) -> Result<RestoreReady, WireError> {
    let to = Folder::new(&restore.folder);
    if !to.reachable() {
        return Err(errors::unreachable(&restore.folder));
    }
    let failed = |e: archive::Refused| code(ErrorCode::BackupFailed, e.to_string());
    let head = to
        .head_numbered(&restore.backup, restore.number)
        .map_err(failed)?
        .ok_or_else(|| {
            code(
                ErrorCode::NotFound,
                "there is no such snapshot in that folder",
            )
        })?;
    let key = open_key(inner, &to, &restore.backup, &head)?;
    let (fetching, folder, at) = (Arc::clone(inner), restore.folder.clone(), head.clone());
    let fetched = tokio::task::spawn_blocking(move || {
        let to = Folder::new(folder);
        archive::fetch_watched(&fetching.options.paths, &key, &to, &at, &*progress)
    })
    .await
    .map_err(|e| code(ErrorCode::Internal, e.to_string()))?
    .map_err(errors::of_fetch)?;
    let ready = RestoreReady {
        snapshot: inner.snapshot(&restore.backup, &head),
        files: fetched.files as u64,
    };
    kept::write_waiting(inner.root(), &ready).map_err(|e| code(ErrorCode::BackupFailed, e))?;
    Ok(ready)
}

/// The key of `backup`: this Capsule's own, or the copy beside the
/// snapshots, opened with the person's kit.
fn open_key(
    inner: &Inner,
    to: &Folder,
    backup: &str,
    head: &Head,
) -> Result<archive::ArchiveKey, WireError> {
    if backup == inner.options.capsule_id {
        if let Some(own) =
            key::kept(&inner.options.vault, backup).filter(|k| k.epoch() == head.epoch)
        {
            return Ok(own);
        }
    }
    let note = to
        .note(backup)
        .map_err(|e| code(ErrorCode::BackupFailed, e.to_string()))?;
    key::open(note.as_deref(), inner.options.seal.as_ref(), backup).map_err(|why| match why {
        key::Unsealed::Missing => code(
            ErrorCode::BackupKeyMissing,
            "This computer does not have the key to this backup. Restore your recovery kit first, \
             then try again.",
        ),
        key::Unsealed::Damaged => code(
            ErrorCode::BackupRefused,
            "The key beside this backup is damaged or is not opened by your recovery kit.",
        ),
    })
}

fn cancel(inner: &Arc<Inner>) -> Result<(), WireError> {
    {
        let running = inner.running.lock().unwrap_or_else(|p| p.into_inner());
        match running.as_ref() {
            Some(run) if run.what == Work::Saving => return Err(errors::running()),
            Some(run) => {
                run.stop.store(true, Ordering::SeqCst);
                return Ok(());
            }
            None => {}
        }
    }
    archive::discard(&inner.options.paths)
        .map_err(|e| code(ErrorCode::BackupFailed, e.to_string()))?;
    kept::forget_waiting(inner.root());
    inner.changed();
    Ok(())
}

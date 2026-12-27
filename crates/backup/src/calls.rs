// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Each `backup.*` call. Places and names were checked by `proto::auth`
//! before they come here; each call opens its place ([`crate::place`]) and
//! works on it alone.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use archive::Head;
use isonomic_proto::backup::{
    Backup as State, Configure, Destination, ListSnapshots, Problem, Restore, RestoreReady,
    Snapshot, Snapshots, Work,
};
use isonomic_proto::{Call, ErrorCode, Reply, WireError};

use crate::errors::{self, code};
use crate::place::Store;
use crate::progress::Progress;
use crate::{kept, key, Inner};

pub(crate) async fn answer(inner: Arc<Inner>, call: Call) -> Result<Reply, WireError> {
    match call {
        Call::BackupGet(_) => Ok(Reply::Backup(Box::new(inner.state()))),
        Call::BackupConfigure(change) => configure(&inner, change)
            .await
            .map(|b| Reply::Backup(Box::new(b))),
        Call::BackupNow(now) => save(&inner, now.after).await.map(Reply::Snapshot),
        Call::BackupSnapshots(list) => snapshots(&inner, list).await.map(Reply::Snapshots),
        Call::BackupRestore(restore) => fetch(&inner, restore).await.map(Reply::RestoreReady),
        Call::BackupRestoreCancel(_) => cancel(&inner).map(|()| Reply::Done {}),
        other => Err(broker::account::not_served(&other)),
    }
}

async fn configure(inner: &Arc<Inner>, change: Configure) -> Result<State, WireError> {
    let _turn = inner.configuring.lock().await;
    // Vault is reached before it is kept as the destination; what runs
    // and what is kept are read after that wait.
    let leaving = |kept: &kept::Kept| {
        change
            .destination
            .as_ref()
            .is_some_and(|to| Some(to) != kept.destination.as_ref())
    };
    if let Some(to @ Destination::Vault {}) = change.destination.as_ref() {
        if leaving(&inner.kept.lock().unwrap_or_else(|p| p.into_inner())) {
            inner.open_off(to).await?;
        }
    }
    let kept = inner.kept.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let moves = leaving(&kept);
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
            // The next save there starts from what that place holds.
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
    let progress = Arc::new(Progress::start(inner, Work::Saving).ok_or_else(errors::running)?);
    let saved = match inner.open_off(&destination).await {
        Ok(to) => saving(inner, to, kept.last, after, Arc::clone(&progress)).await,
        Err(e) => Err(e),
    };
    let now = inner.now();
    // Kept only for the destination it was saved to: the person may have
    // chosen another meanwhile.
    let same = |kept: &kept::Kept| kept.destination.as_ref() == Some(&destination);
    let kept_now = match &saved {
        Ok(head) => inner.keep(|kept| {
            if same(kept) {
                kept.last = Some(head.clone());
                kept.problem = None;
            }
        }),
        Err(error) => {
            let problem = Problem {
                code: error.code,
                message: error.message.clone(),
                at: now,
            };
            inner.keep(|kept| {
                if same(kept) {
                    kept.problem = Some(problem);
                }
            })
        }
    };
    // It runs until its outcome is kept, so no other save starts from an
    // older head meanwhile.
    drop(progress);
    inner.changed();
    let head = saved?;
    kept_now?;
    Ok(inner.snapshot(&inner.options.capsule_id, &head))
}

/// A conflict or a place that went back, found before anything is
/// stopped. `archive::save` finds them again, in case one came since.
fn check(stored: Option<&Head>, last: Option<&Head>) -> Result<(), archive::Error> {
    match (stored, last) {
        (None, Some(_)) => Err(archive::Error::WentBack),
        (Some(theirs), Some(mine)) if theirs.number < mine.number => Err(archive::Error::WentBack),
        (Some(theirs), mine) if Some(theirs) != mine => {
            Err(archive::Error::Conflict(Box::new(theirs.clone())))
        }
        _ => Ok(()),
    }
}

async fn saving(
    inner: &Arc<Inner>,
    to: Arc<dyn Store>,
    last: Option<Head>,
    after: Option<u64>,
    progress: Arc<Progress>,
) -> Result<Head, WireError> {
    let failed = |e: String| code(ErrorCode::BackupFailed, e);
    let (looking, at) = (Arc::clone(inner), Arc::clone(&to));
    let looked = tokio::task::spawn_blocking(move || {
        let (id, to) = (&looking.options.capsule_id, &*at);
        let refused = |e: archive::Refused| failed(e.to_string());
        let stored = to.head(id).map_err(refused)?.map(|found| found.head);
        let epoch = stored.as_ref().map(|head| head.epoch);
        let key = key::own(&looking.options.vault, id, epoch).map_err(failed)?;
        let last = match after {
            None => last,
            // Only that one: if yet another came since, it is a conflict again.
            Some(number) => Some(to.head_numbered(id, number).map_err(refused)?.ok_or_else(
                || {
                    code(
                        ErrorCode::NotFound,
                        format!("there is no snapshot {number}"),
                    )
                },
            )?),
        };
        // A head this Capsule's key opens is its own: a save whose answer
        // was lost, or a folder chosen again. It goes on from there.
        let last = match &stored {
            Some(head) if after.is_none() && last.as_ref() != Some(head) => {
                match archive::sealed_by(&key, to, head) {
                    true => Some(head.clone()),
                    false => last,
                }
            }
            _ => last,
        };
        check(stored.as_ref(), last.as_ref())
            .map_err(|e| errors::of_save(e, |head| looking.snapshot(id, head)))?;
        Ok::<_, WireError>((last, key))
    });
    let (last, key) = looked
        .await
        .map_err(|e| code(ErrorCode::Internal, e.to_string()))??;

    let saving = Arc::clone(inner);
    let (answer, answered) = tokio::sync::oneshot::channel();
    let work: crate::Still = Box::new(move || {
        let to = &*to;
        let saved = archive::Quiet::paused(&saving.options.paths).and_then(|quiet| {
            let (now, engine) = (saving.now(), &saving.options.engine);
            archive::save_watched(&quiet, &key, to, last.as_ref(), engine, now, &*progress)
        });
        if saved.is_ok() {
            keep_note(&saving, to, &saving.options.capsule_id, &key);
        }
        let _ = answer.send(saved);
    });
    inner.options.pause.still(work).await.map_err(failed)?;
    let saved = answered
        .await
        .map_err(|_| code(ErrorCode::BackupFailed, "the save stopped before it ended"))?;
    let id = &inner.options.capsule_id;
    let saved = saved.map_err(|e| errors::of_save(e, |head| inner.snapshot(id, head)))?;
    Ok(saved.head)
}

/// The key's copy for the person's kit, beside the snapshots. A save
/// without one still counts: only a restore elsewhere needs it.
fn keep_note(inner: &Inner, to: &dyn Store, id: &str, key: &archive::ArchiveKey) {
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

async fn snapshots(inner: &Arc<Inner>, list: ListSnapshots) -> Result<Snapshots, WireError> {
    let (place, only) = match list.place()? {
        Some(place) => (place, None),
        None => {
            let kept = inner.kept.lock().unwrap_or_else(|p| p.into_inner()).clone();
            match kept.destination {
                Some(own) => (own, Some(inner.options.capsule_id.clone())),
                None => return Ok(Snapshots::default()),
            }
        }
    };
    let inner = Arc::clone(inner);
    let listed = tokio::task::spawn_blocking(move || {
        let to = inner.open(&place)?;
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
        // Neither a folder nor Vault proves which is the newest yet: no
        // `as_of`.
        Ok(Snapshots { items, as_of: None })
    });
    listed
        .await
        .map_err(|e| code(ErrorCode::Internal, e.to_string()))?
}

async fn fetch(inner: &Arc<Inner>, restore: Restore) -> Result<RestoreReady, WireError> {
    let progress = Arc::new(Progress::start(inner, Work::Fetching).ok_or_else(errors::running)?);
    let mut fetched = fetching(inner, &restore, Arc::clone(&progress)).await;
    // A cancel that came as the last pack was written still cancels.
    if fetched.is_ok() && archive::Watch::stopped(&*progress) {
        kept::forget_waiting(inner.root());
        let thrown = archive::discard(&inner.options.paths);
        fetched = Err(thrown.map_or_else(
            |e| code(ErrorCode::BackupFailed, e.to_string()),
            |_| errors::of_fetch(archive::Error::Stopped),
        ));
    }
    drop(progress);
    inner.changed();
    fetched
}

async fn fetching(
    inner: &Arc<Inner>,
    restore: &Restore,
    progress: Arc<Progress>,
) -> Result<RestoreReady, WireError> {
    let place = restore.place()?;
    let (fetching, restore) = (Arc::clone(inner), restore.clone());
    // Opening, finding the head and its key, and fetching may each block
    // on the network: all off the runtime.
    tokio::task::spawn_blocking(move || {
        let to = fetching.open(&place)?;
        let failed = |e: archive::Refused| code(ErrorCode::BackupFailed, e.to_string());
        let head = to
            .head_numbered(&restore.backup, restore.number)
            .map_err(failed)?
            .ok_or_else(|| code(ErrorCode::NotFound, "there is no such snapshot there"))?;
        let key = open_key(&fetching, &*to, &restore.backup, &head)?;
        let fetched =
            archive::fetch_watched(&fetching.options.paths, &key, &*to, &head, &*progress)
                .map_err(errors::of_fetch)?;
        let ready = RestoreReady {
            snapshot: fetching.snapshot(&restore.backup, &head),
            files: fetched.files as u64,
        };
        kept::write_waiting(fetching.root(), &ready)
            .map_err(|e| code(ErrorCode::BackupFailed, e))?;
        Ok(ready)
    })
    .await
    .map_err(|e| code(ErrorCode::Internal, e.to_string()))?
}

/// The key of `backup`: this Capsule's own, or the copy beside the
/// snapshots, opened with the person's kit.
fn open_key(
    inner: &Inner,
    to: &dyn Store,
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

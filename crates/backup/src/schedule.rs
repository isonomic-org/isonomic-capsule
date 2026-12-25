// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Backups on their own: one each `every` after the last, the first as
//! soon as they are turned on. A save that failed is tried again a while
//! later, never sooner than [`AGAIN`].

use std::sync::Arc;
use std::time::Duration;

use isonomic_proto::backup::Every;

use crate::kept::Kept;
use crate::Inner;

/// How long after a failed save the next one is tried, at the soonest.
pub(crate) const AGAIN: u64 = 15 * 60;

fn seconds(every: Every) -> u64 {
    match every {
        Every::Hourly => 3600,
        Every::Weekly => 7 * 86_400,
        _ => 86_400,
    }
}

/// When the next save runs on its own; none while they do not.
pub(crate) fn next_at(kept: &Kept) -> Option<u64> {
    if !kept.automatic || kept.destination.is_none() {
        return None;
    }
    let interval = seconds(kept.every);
    let since = kept.since.unwrap_or(0);
    let due = match &kept.last {
        Some(last) => (last.at + interval).max(since),
        None => since,
    };
    let retry = kept.problem.as_ref().map(|p| p.at + AGAIN.min(interval));
    Some(due.max(retry.unwrap_or(0)))
}

pub(crate) async fn run(inner: Arc<Inner>) {
    loop {
        let next = {
            let kept = inner.kept.lock().unwrap_or_else(|p| p.into_inner());
            next_at(&kept)
        };
        let wait = next.map(|at| Duration::from_secs(at.saturating_sub(inner.now())));
        let woken = inner.wake.notified();
        tokio::pin!(woken);
        match wait {
            // A minute at most at once: the computer may have slept.
            Some(wait) if wait > Duration::ZERO => tokio::select! {
                _ = tokio::time::sleep(wait.min(Duration::from_secs(60))) => {}
                _ = &mut woken => {}
            },
            Some(_) => {
                // Its outcome is kept as the backup's state.
                let _ = crate::calls::save(&inner, None).await;
                let next = next_at(&inner.kept.lock().unwrap_or_else(|p| p.into_inner()));
                // Not kept (one ran already, or the settings could not be
                // written): wait a while rather than stop the services again.
                let wait = match next {
                    Some(at) if at <= inner.now() => AGAIN,
                    _ => 1,
                };
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
                    _ = inner.wake.notified() => {}
                }
            }
            None => woken.await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use isonomic_proto::backup::{Destination, Problem};
    use isonomic_proto::ErrorCode;

    fn head(at: u64) -> archive::Head {
        let root = archive::PackId::of(b"list");
        archive::Head {
            number: 1,
            root,
            epoch: 1,
            bytes: 1,
            at,
        }
    }

    #[test]
    fn the_next_save_follows_the_last_and_a_failure_waits_a_while() {
        let mut kept = Kept {
            every: Every::Hourly,
            since: Some(100),
            ..Kept::default()
        };
        assert_eq!(next_at(&kept), None, "not on");
        kept.automatic = true;
        assert_eq!(next_at(&kept), None, "nowhere to go");
        kept.destination = Some(Destination::Folder { path: "/b".into() });
        assert_eq!(next_at(&kept), Some(100), "at once");
        kept.last = Some(head(1000));
        assert_eq!(next_at(&kept), Some(4600));
        kept.every = Every::Weekly;
        assert_eq!(next_at(&kept), Some(1000 + 7 * 86_400));
        kept.problem = Some(Problem {
            code: ErrorCode::BackupUnreachable,
            message: "no disk".into(),
            at: 2_000_000,
        });
        assert_eq!(next_at(&kept), Some(2_000_000 + AGAIN));
        // Turned on again after a long time off: the first at once.
        kept.problem = None;
        kept.since = Some(9_000_000);
        assert_eq!(next_at(&kept), Some(9_000_000));
    }
}

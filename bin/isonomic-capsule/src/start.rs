// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The first steps of a start, before any service: the engine's lock, the
//! Capsule's format, the engine's own log, and, once problem reports are
//! set up, the check of `registry.db`.

use std::time::Duration;

use capsule_core::{CapsulePaths, Clock, Marker};
use registry::check::{CheckError, SetAside};
use reports::{Component, Kind, Report, Reporter};

use crate::failures;
use crate::lifecycle::StopSignals;
use crate::{log, AnyError};

/// What the first steps give the rest of the start.
pub(crate) struct Opened {
    pub listener: broker::EngineSocket,
    pub marker: Marker,
}

/// Take the lock, accept the Capsule and install the log. `None` when
/// another engine serves this Capsule.
pub(crate) fn open(paths: &CapsulePaths) -> Result<Option<Opened>, AnyError> {
    // The socket and the lock that make this engine the only one on its
    // Capsule, taken before anything reads or moves its files: a second
    // engine leaves them to the first.
    let listener = match broker::bind(&paths.engine_socket()) {
        Ok(listener) => listener,
        // Not a failure: the engine the user wanted is up. Exiting cleanly
        // keeps the login agent from restarting a duplicate in a loop.
        Err(error @ broker::BindError::AlreadyRunning(_)) => {
            log(format!("{error}; exiting"));
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    // Before anything opens the data: a Capsule from a newer build, or on
    // another database major version, is refused and its data left as it
    // is (only the engine's lock and socket files are made).
    let marker = capsule_core::format::open(paths, env!("CARGO_PKG_VERSION"))?;
    log(format!(
        "capsule format {} (made by {}, opened by {})",
        marker.format, marker.created_by, marker.last_opened_by
    ));

    // The engine's own log, rotated, now that the Capsule is accepted.
    if let Err(e) = capsule_core::log::install(&paths.logs_dir()) {
        log(format!(
            "the engine log could not be opened: {e}; logging to standard error"
        ));
    }
    Ok(Some(Opened { listener, marker }))
}

/// The exit code of a start the registry check stopped.
pub(crate) const UNFINISHED_EXIT: u8 = 75;

/// A start stopped because a damaged registry could not be set aside, or
/// its set-aside did not finish.
#[derive(Debug)]
pub(crate) struct Unfinished {
    /// What happened and what a person can do, for the log and the report.
    pub message: String,
    /// How long to wait before exiting (see `failures`).
    pub wait: Duration,
}

impl std::fmt::Display for Unfinished {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Unfinished {}

/// Check the registry before anything opens it: a damaged one is set aside,
/// never deleted, so the engine still starts. One whose set-aside could not
/// begin or did not finish stops the start, counted in `failures`, reported
/// for the window.
pub(crate) fn check_registry(
    paths: &CapsulePaths,
    reporter: &Reporter,
    clock: &dyn Clock,
) -> Result<(), Unfinished> {
    let stamp = registry::check::stamp(u64::try_from(clock.now_unix()).unwrap_or(0));
    let checked = registry::check::check_or_set_aside(
        &paths.registry_db(),
        &paths.root().join("unreadable"),
        &stamp,
    );
    let counts = Counts {
        file: paths.run_dir().join(FAILURES),
        fallback: paths.root().join(LAST_STOP),
    };
    stopped(checked, &counts, reporter, clock)
}

/// What a check's result means for this start, counted in `counted`:
/// logged and carried on, or a stop, reported as `failures` says.
fn stopped(
    checked: Result<Option<SetAside>, CheckError>,
    counted: &Counts,
    reporter: &Reporter,
    clock: &dyn Clock,
) -> Result<(), Unfinished> {
    let key = match &checked {
        Err(e) => e.key(),
        Ok(_) => String::new(),
    };
    let message = match after_check(checked) {
        Ok(line) => {
            failures::clear(&counted.file, &counted.fallback);
            if let Some(line) = line {
                log(line);
            }
            return Ok(());
        }
        Err(message) => message,
    };
    let failures::Counted { count, report } =
        failures::record(&counted.file, &counted.fallback, &key, clock);
    if report {
        let report = Report::new(
            Kind::ServiceFailed,
            Component::Service {
                name: "registry".to_string(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                restarts: count,
                last_exit: None,
            },
            message.clone(),
        );
        match reporter.save(report) {
            Ok(_) => log("wrote a registry report for the window"),
            Err(e) => log(format!("could not write a registry report: {e}")),
        }
    }
    Err(Unfinished {
        message: format!("{message} (start {count} in a row to stop on this)"),
        wait: failures::backoff(count),
    })
}

/// The file `failures` counts in, in the run folder.
const FAILURES: &str = "registry-check.failures";
/// Where `failures` counts by time alone when the run folder cannot be
/// written: in the Capsule's root.
const LAST_STOP: &str = "registry-check.last-stop";

/// The files a stop is counted in.
struct Counts {
    file: std::path::PathBuf,
    fallback: std::path::PathBuf,
}

/// What the registry check means for the start: a line to log, or the
/// message that stops it. A registry known damaged that could not be set
/// aside, or a set-aside that did not finish, stops the engine before the
/// store opens a registry that is damaged or that the next start would
/// replace.
fn after_check(checked: Result<Option<SetAside>, CheckError>) -> Result<Option<String>, String> {
    match checked {
        Ok(None) => Ok(None),
        Ok(Some(set)) => Ok(Some(set.message())),
        Err(e @ CheckError::NotChecked(_)) => Ok(Some(e.to_string())),
        Err(e @ CheckError::NotBegun { .. }) => Err(format!(
            "{e}. The engine stops rather than open a registry it knows is damaged; \
             nothing in it is lost. {}",
            e.next_step().unwrap_or_default()
        )),
        Err(e @ CheckError::Unfinished { .. }) => Err(format!(
            "{e}. The engine stops so that its next start can finish it; nothing in the list \
             of apps and chats is lost. {}",
            e.next_step().unwrap_or_default()
        )),
    }
}

/// Stop a start the registry check stopped: the sockets go first, so the
/// window is not left waiting on it; then the wait, cut short by a stop
/// signal. The error, for the exit code; `None` when a stop signal ended
/// the wait, a deliberate stop the login item must not restart.
pub(crate) async fn stop(
    unfinished: Unfinished,
    listener: broker::EngineSocket,
    paths: &CapsulePaths,
    signals: &mut StopSignals,
) -> Option<AnyError> {
    // The files go while the lock is still held, so they are ours.
    for socket in [paths.window_socket(), paths.engine_socket()] {
        let _ = std::fs::remove_file(socket);
    }
    drop(listener);
    log(unfinished.message.clone());
    match wait_out(unfinished.wait, signals.received()).await {
        Some(why) => {
            log(format!("{why} while waiting; exiting as asked"));
            None
        }
        None => Some(Box::new(unfinished)),
    }
}

/// Wait `wait` out, unless `stopped` comes first: then what it said.
async fn wait_out(
    wait: Duration,
    stopped: impl std::future::Future<Output = &'static str>,
) -> Option<&'static str> {
    if wait.is_zero() {
        return None;
    }
    log(format!(
        "waiting {} s before exiting, so restarts are paced",
        wait.as_secs()
    ));
    tokio::select! {
        _ = tokio::time::sleep(wait) => None,
        why = stopped => Some(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_registry_not_checked_is_logged_and_one_damaged_or_not_set_aside_whole_stops_the_start() {
        let fault = || std::io::Error::other("the disk said no");
        let logged = after_check(Err(CheckError::NotChecked(fault()))).unwrap();
        assert!(logged.unwrap().contains("could not be checked"));
        let not_begun = CheckError::NotBegun {
            why: "file is not a database".into(),
            folder: "/c/unreadable".into(),
            error: fault(),
        };
        let stop = after_check(Err(not_begun)).unwrap_err();
        assert!(stop.contains("is damaged"), "{stop}");
        assert!(
            stop.contains("rather than open a registry it knows is damaged"),
            "{stop}"
        );
        assert!(
            stop.contains("check the permissions and free space of /c/unreadable."),
            "{stop}"
        );
        let full = CheckError::NotBegun {
            why: "file is not a database".into(),
            folder: "/c/unreadable".into(),
            error: std::io::Error::new(std::io::ErrorKind::StorageFull, "no space"),
        };
        let stop = after_check(Err(full)).unwrap_err();
        assert!(stop.contains("free some space"), "{stop}");
        let unfinished = CheckError::Unfinished {
            copy: "/c/unreadable/registry-x.db".into(),
            error: fault(),
        };
        let stop = after_check(Err(unfinished)).unwrap_err();
        assert!(stop.contains("next start can finish it"), "{stop}");
        assert!(
            stop.contains("check the permissions and free space of /c/unreadable"),
            "{stop}"
        );
        assert!(stop.contains("move /c/unreadable/registry-x.db*"), "{stop}");
        assert_eq!(after_check(Ok(None)).unwrap(), None);
    }

    use capsule_core::ManualClock;
    use reports::store::Store;
    use reports::{Build, System};

    struct Capsule {
        _dir: tempfile::TempDir,
        paths: CapsulePaths,
        reporter: Reporter,
        clock: ManualClock,
    }

    fn capsule() -> Capsule {
        let dir = tempfile::tempdir().unwrap();
        let paths = CapsulePaths::new(dir.path());
        std::fs::create_dir_all(paths.run_dir()).unwrap();
        let reporter = Reporter::new(
            Store::in_capsule(paths.root()),
            Build::default(),
            System::default(),
            None,
        )
        .with_now(Box::new(|| 1_000));
        Capsule {
            _dir: dir,
            paths,
            reporter,
            clock: ManualClock::at(1_800_000_000),
        }
    }

    impl Capsule {
        fn reports(&self) -> usize {
            self.reporter.store.pending().len()
        }

        fn stamp(&self) -> String {
            registry::check::stamp(self.clock.now_unix() as u64)
        }

        /// Stop on `error` as `check_registry` would: the stop's message.
        fn stop_on(&self, error: CheckError) -> String {
            self.stop(error).message
        }

        fn stop(&self, error: CheckError) -> Unfinished {
            stopped(Err(error), &self.counts(), &self.reporter, &self.clock).unwrap_err()
        }

        fn counts(&self) -> Counts {
            Counts {
                file: self.paths.run_dir().join(FAILURES),
                fallback: self.paths.root().join(LAST_STOP),
            }
        }

        /// A mark write that could not begin, as `set_aside` says it.
        fn mark_not_written(&self) -> CheckError {
            let folder = self.paths.root().join("unreadable");
            let mark = folder.join(format!("registry-{}.db.salvaging", self.stamp()));
            CheckError::NotBegun {
                why: "file is not a database".into(),
                error: std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!(
                        "writing {}: Permission denied (os error 13)",
                        mark.display()
                    ),
                ),
                folder,
            }
        }

        /// A move into a copy named for now that did not finish.
        fn move_not_finished(&self) -> CheckError {
            let copy = (self.paths.root().join("unreadable"))
                .join(format!("registry-{}.db", self.stamp()));
            CheckError::Unfinished {
                error: std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!(
                        "moving {} to {}: Permission denied (os error 13)",
                        self.paths.registry_db().display(),
                        copy.display()
                    ),
                ),
                copy,
            }
        }
    }

    #[test]
    fn a_set_aside_that_cannot_begin_is_counted_once_a_second_and_not_reported_each_time() {
        let c = capsule();
        let first = c.stop_on(c.mark_not_written());
        assert!(first.contains("(start 1 in a row"), "{first}");
        assert_eq!(c.reports(), 1);
        c.clock.advance(1);
        let second = c.stop_on(c.mark_not_written());
        assert_ne!(first, second, "the message names the copy of the moment");
        assert!(second.contains("(start 2 in a row"), "{second}");
        assert_eq!(c.reports(), 2, "the 1st and the 2nd are reported");
        c.clock.advance(1);
        let third = c.stop_on(c.mark_not_written());
        assert!(third.contains("(start 3 in a row"), "{third}");
        assert_eq!(c.reports(), 2, "the 3rd is not");
    }

    #[test]
    fn an_unfinished_set_aside_named_for_its_second_is_counted_and_a_start_past_it_clears_it() {
        let c = capsule();
        for n in 1..=3 {
            let stop = c.stop_on(c.move_not_finished());
            assert!(stop.contains(&format!("(start {n} in a row")), "{stop}");
            c.clock.advance(1);
        }
        // 1 and 2 are reported, 3 is not.
        assert_eq!(c.reports(), 2);
        stopped(Ok(None), &c.counts(), &c.reporter, &c.clock).unwrap();
        let stop = c.stop_on(c.move_not_finished());
        assert!(stop.contains("(start 1 in a row"), "{stop}");
        assert_eq!(c.reports(), 3);
    }

    #[test]
    fn a_failure_that_lasts_for_weeks_writes_a_few_reports_at_most() {
        let c = capsule();
        let mut last = Duration::ZERO;
        // Three weeks of starts, each after the wait the one before took.
        while c.clock.now_unix() < 1_800_000_000 + 21 * 86_400 {
            last = c.stop(c.mark_not_written()).wait;
            c.clock.advance(last.as_secs().max(1) as i64);
        }
        assert_eq!(last, failures::MOST_WAIT);
        assert_eq!(c.reports(), failures::MOST_REPORTS as usize);
    }

    #[test]
    fn a_file_where_the_folder_for_copies_goes_is_named_as_not_a_folder_and_counted() {
        let c = capsule();
        let registry = b"a registry whose disk failed".repeat(100);
        std::fs::write(c.paths.registry_db(), &registry).unwrap();
        let unreadable = c.paths.root().join("unreadable");
        std::fs::write(&unreadable, b"in the way").unwrap();
        let run = || {
            check_registry(&c.paths, &c.reporter, &c.clock)
                .unwrap_err()
                .message
        };
        let first = run();
        let named = format!("{} is not a folder", unreadable.display());
        assert!(first.contains(&named), "{first}");
        assert!(!first.contains("os error"), "{first}");
        assert!(first.contains("(start 1 in a row"), "{first}");
        c.clock.advance(1);
        let second = run();
        assert!(second.contains("(start 2 in a row"), "{second}");
        c.clock.advance(1);
        assert!(run().contains("(start 3 in a row"));
        assert_eq!(c.reports(), 2);
        assert_eq!(std::fs::read(c.paths.registry_db()).unwrap(), registry);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_signal_ends_the_wait_and_without_one_it_is_waited_out() {
        let stopped = wait_out(failures::MOST_WAIT, async { "received SIGTERM" }).await;
        assert_eq!(stopped, Some("received SIGTERM"));
        // The paused clock moves on by itself once nothing else can run.
        let start = tokio::time::Instant::now();
        let waited = wait_out(failures::MOST_WAIT, std::future::pending()).await;
        assert_eq!(waited, None);
        assert_eq!(start.elapsed(), failures::MOST_WAIT);
        assert_eq!(wait_out(Duration::ZERO, std::future::pending()).await, None);
    }
}

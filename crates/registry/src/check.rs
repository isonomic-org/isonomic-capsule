// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A damaged `registry.db` must not stop the engine. Before anything opens
//! it, and once this engine holds the Capsule's lock, the engine runs
//! SQLite's `quick_check`. Only SQLite saying the file is damaged counts:
//! a file that is busy or cannot be opened is an error, and is left where
//! it is. A file that fails is moved,
//! never deleted, into the Capsule's `unreadable/` folder with a timestamp
//! (its `-wal`, `-shm` and `-journal` files beside it). What can still be read from it
//! is copied into a new registry ([`crate::salvage`]), and the engine starts
//! on that.
//!
//! [`SetAside::message`] says plainly what came back and what did not.
//! Setting aside is resumed after a crash ([`crate::set_aside`]).

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, OpenFlags};

use crate::salvage::Salvage;
pub use crate::salvage::{Hook, Step};

/// A registry that failed its check and was moved aside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetAside {
    /// Where the damaged file went.
    pub to: PathBuf,
    /// What SQLite said.
    pub why: String,
    /// What was copied from it into the new registry.
    pub salvage: Salvage,
}

impl SetAside {
    /// What the engine logs, in words a person can act on.
    pub fn message(&self) -> String {
        let got = &self.salvage;
        let mut text = format!(
            "The list of apps and chats could not be read ({}). It was set aside in {}",
            self.why,
            self.to.display()
        );
        if let Some(error) = &got.failed {
            text.push_str(&format!(
                ", but copying what could still be read from it failed ({error}), so a new one \
                 was started. Apps must be approved again. Their data and files are kept; \
                 chats from before are in the set-aside copy and are not shown."
            ));
            return text;
        }
        if !got.readable {
            text.push_str(
                ", and nothing in it could be read, so a new one was started. Apps must be \
                 approved again. Their data and files are kept; chats from before are in the \
                 set-aside copy and are not shown.",
            );
            return text;
        }
        text.push_str(&format!(
            ", and what could still be read was copied into a new one: {}",
            count(got.chats, "chat", "chats")
        ));
        if got.chats_partial > 0 {
            text.push_str(&format!(
                " ({} missing part of their history)",
                got.chats_partial
            ));
        }
        text.push_str(" recovered");
        if got.chats_lost > 0 {
            text.push_str(&format!(", {} could not be read", got.chats_lost));
        }
        if got.uncounted.iter().any(|t| t == "sessions") {
            text.push_str(", and more may be in the set-aside copy");
        }
        text.push_str(". ");
        text.push_str(&match (got.apps, got.apps_lost) {
            (0, _) => "Apps must be approved again.".to_string(),
            (_, 0) if !got.uncounted.iter().any(|t| t == "grants") => {
                "Approved apps keep their approvals.".to_string()
            }
            (kept, _) => format!(
                "{} keep their approvals; any other must be approved again.",
                count(kept, "app", "apps")
            ),
        });
        text.push_str(" Their data and files are kept, and what was not recovered stays in the set-aside copy.");
        text
    }
}

fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Why `db` fails SQLite's quick check, or `None` when it passes, does
/// not exist yet, or could not be checked (see [`inspect`]).
pub fn damage(db: &Path) -> Option<String> {
    inspect(db, crate::store::schema::BUSY_TIMEOUT)
        .ok()
        .flatten()
}

/// Whether an error is SQLite saying the file is damaged, rather than that
/// it is busy, missing, or not ours to open.
fn is_damage(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

/// Why `db` fails SQLite's quick check: `Ok(None)` when it passes or does
/// not exist yet, an error when it could not be checked at all (busy for
/// longer than `busy`, or not openable), which is not damage.
pub fn inspect(db: &Path, busy: Duration) -> rusqlite::Result<Option<String>> {
    if !db.exists() {
        return Ok(None);
    }
    // Opened the way the engine opens it, so SQLite first finishes what a
    // crash interrupted: a rollback journal left mid-commit is rolled back,
    // and commits waiting in the write-ahead log are read. The main file
    // alone is not the database in either mode. Nothing is made if the file
    // is not there, and a write-ahead log is not folded into the main file
    // when the check closes, so a damaged registry is set aside as it was.
    let conn = match Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_WRITE) {
        Ok(conn) => conn,
        Err(e) if is_damage(&e) => return Ok(Some(e.to_string())),
        Err(e) => return Err(e),
    };
    conn.busy_timeout(busy)?;
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true);
    let rows: Result<Vec<String>, _> = conn
        .prepare("PRAGMA quick_check")
        .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect());
    match rows {
        Ok(rows) if rows.len() == 1 && rows[0] == "ok" => Ok(None),
        Ok(rows) => Ok(Some(
            rows.into_iter().take(3).collect::<Vec<_>>().join("; "),
        )),
        Err(e) if is_damage(&e) => Ok(Some(e.to_string())),
        Err(e) => Err(e),
    }
}

/// The files SQLite keeps beside a database: the write-ahead log and its
/// index, and the rollback journal of a database not yet in WAL mode.
pub(crate) const BESIDE: [&str; 4] = ["", "-wal", "-shm", "-journal"];

/// Why [`check_or_set_aside`] did not finish.
#[derive(Debug)]
pub enum CheckError {
    /// `registry.db` could not be checked (busy, or not openable), or the
    /// set-aside could not begin. Nothing was moved: the engine may open it.
    NotChecked(std::io::Error),
    /// A set-aside began and did not finish; its mark is still there. The
    /// registry must not be opened until a later start finishes it.
    Unfinished(std::io::Error),
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotChecked(e) => write!(f, "the registry could not be checked: {e}"),
            Self::Unfinished(e) => write!(f, "setting the registry aside did not finish: {e}"),
        }
    }
}

impl std::error::Error for CheckError {}

/// Check `db`; if it is damaged, move it (and its `-wal`, `-shm` and
/// `-journal`) into `unreadable` as `registry-<stamp>.db` and salvage it.
/// A set-aside a crash cut short is finished first. Call it only while
/// holding the engine's lock: it moves the files of any engine using them.
pub fn check_or_set_aside(
    db: &Path,
    unreadable: &Path,
    stamp: &str,
) -> Result<Option<SetAside>, CheckError> {
    check_or_set_aside_at(
        db,
        unreadable,
        stamp,
        crate::store::schema::BUSY_TIMEOUT,
        &|_| Ok(()),
    )
}

/// [`check_or_set_aside`], waiting `busy` for a busy file and calling `at`
/// at each step, for tests.
#[doc(hidden)]
pub fn check_or_set_aside_at(
    db: &Path,
    unreadable: &Path,
    stamp: &str,
    busy: Duration,
    at: Hook,
) -> Result<Option<SetAside>, CheckError> {
    let resumed = crate::set_aside::resume(db, unreadable, at);
    if let Some(resumed) = resumed.map_err(CheckError::Unfinished)? {
        return Ok(Some(resumed));
    }
    let why = match inspect(db, busy) {
        Ok(None) => return Ok(None),
        Ok(Some(why)) => why,
        Err(e) => return Err(CheckError::NotChecked(std::io::Error::other(e))),
    };
    crate::set_aside::begin(db, unreadable, stamp, &why, at).map(Some)
}

/// A UTC timestamp for a file name: `20261116T071508Z`.
pub fn stamp(unix_secs: u64) -> String {
    let (days, secs) = (unix_secs / 86_400, unix_secs % 86_400);
    let (y, m, d) = civil(days as i64);
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// Days since 1970-01-01 as a calendar date (proleptic Gregorian).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_healthy_or_missing_registry_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("registry.db");
        assert_eq!(
            check_or_set_aside(&db, &dir.path().join("unreadable"), "x").unwrap(),
            None
        );
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch("CREATE TABLE grants (app TEXT); INSERT INTO grants VALUES ('a');")
            .unwrap();
        drop(conn);
        std::fs::write(dir.path().join("registry.db-wal"), b"").unwrap();
        assert_eq!(
            check_or_set_aside(&db, &dir.path().join("unreadable"), "x").unwrap(),
            None
        );
        assert!(db.exists());
        assert!(
            dir.path().join("registry.db-wal").exists(),
            "the check touches nothing"
        );
    }

    #[test]
    fn a_damaged_registry_is_moved_aside_whole_and_never_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("registry.db");
        let garbage = b"this was a registry before the disk failed".repeat(200);
        std::fs::write(&db, &garbage).unwrap();
        std::fs::write(dir.path().join("registry.db-wal"), b"wal").unwrap();
        let unreadable = dir.path().join("unreadable");
        let set = check_or_set_aside(&db, &unreadable, "20261116T071508Z")
            .unwrap()
            .expect("set aside");
        assert!(!db.exists());
        assert_eq!(set.to, unreadable.join("registry-20261116T071508Z.db"));
        assert_eq!(
            std::fs::read(&set.to).unwrap(),
            garbage,
            "kept byte for byte"
        );
        assert!(unreadable.join("registry-20261116T071508Z.db-wal").exists());
        let message = set.message();
        assert!(!set.salvage.readable);
        assert!(message.contains("Apps must be approved again"), "{message}");
        assert!(message.contains("data and files are kept"), "{message}");
    }

    #[test]
    fn a_path_with_spaces_and_marks_is_checked_where_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Application Support #1 100%");
        std::fs::create_dir_all(&folder).unwrap();
        let db = folder.join("registry.db");
        Connection::open(&db)
            .unwrap()
            .execute_batch("CREATE TABLE t (x)")
            .unwrap();
        assert_eq!(damage(&db), None);
        std::fs::write(&db, b"not a database at all".repeat(100)).unwrap();
        assert!(damage(&db).is_some());
    }

    /// Copy a registry and what SQLite keeps beside it, as a crash would
    /// leave them.
    fn crash_copy(db: &Path, to: &Path) {
        for suffix in BESIDE {
            let from = format!("{}{suffix}", db.display());
            if Path::new(&from).exists() {
                std::fs::copy(&from, format!("{}{suffix}", to.display())).unwrap();
            }
        }
    }

    fn count(db: &Path) -> i64 {
        Connection::open(db)
            .unwrap()
            .query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn a_crash_mid_commit_in_the_older_journal_mode_is_rolled_back_not_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("live.db");
        let mut conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (id INTEGER PRIMARY KEY, meta TEXT NOT NULL);
             CREATE INDEX by_meta ON sessions (meta);",
        )
        .unwrap();
        let meta = "m".repeat(500);
        for i in 0..400 {
            conn.execute(
                "INSERT INTO sessions VALUES (?1, ?2)",
                (i, format!("{i}{meta}")),
            )
            .unwrap();
        }
        // A transaction too big for the page cache spills into the main
        // file before it commits; the journal holds the pages to put back.
        conn.pragma_update(None, "cache_size", 2).unwrap();
        let tx = conn.transaction().unwrap();
        tx.execute("UPDATE sessions SET meta = 'z' || meta", [])
            .unwrap();
        tx.execute("DELETE FROM sessions WHERE id % 3 = 0", [])
            .unwrap();
        let crashed = dir.path().join("registry.db");
        crash_copy(&db, &crashed);
        tx.rollback().unwrap();
        drop(conn);
        assert!(dir.path().join("registry.db-journal").exists());
        // The main file alone, as the check once read it, is torn.
        let alone = dir.path().join("alone.db");
        std::fs::copy(&crashed, &alone).unwrap();
        assert!(
            damage(&alone).is_some(),
            "the fixture is torn without its journal"
        );

        let unreadable = dir.path().join("unreadable");
        assert_eq!(
            check_or_set_aside(&crashed, &unreadable, "x").unwrap(),
            None
        );
        assert!(!unreadable.exists());
        assert_eq!(count(&crashed), 400, "back to the last commit");
        assert!(!dir.path().join("registry.db-journal").exists());
    }

    #[test]
    fn commits_still_in_the_write_ahead_log_are_checked_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("live.db");
        let conn = Connection::open(&db).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute_batch("CREATE TABLE sessions (id INTEGER PRIMARY KEY, meta TEXT NOT NULL);")
            .unwrap();
        for i in 0..50 {
            conn.execute("INSERT INTO sessions VALUES (?1, 'm')", [i])
                .unwrap();
        }
        let crashed = dir.path().join("registry.db");
        crash_copy(&db, &crashed);
        drop(conn);
        let wal = dir.path().join("registry.db-wal");
        let before = std::fs::read(&wal).unwrap();
        assert!(!before.is_empty());

        assert_eq!(
            check_or_set_aside(&crashed, &dir.path().join("unreadable"), "x").unwrap(),
            None
        );
        assert_eq!(
            std::fs::read(&wal).unwrap(),
            before,
            "the log is left as it was"
        );
        assert_eq!(count(&crashed), 50);
    }

    #[test]
    fn a_damaged_registry_takes_its_journal_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("registry.db");
        std::fs::write(&db, b"not a registry any more".repeat(300)).unwrap();
        // A journal SQLite has no use for (its header is cleared) stays
        // beside the file, and goes where the file goes.
        let journal = [0u8; 512];
        std::fs::write(dir.path().join("registry.db-journal"), journal).unwrap();
        let unreadable = dir.path().join("unreadable");
        let set = check_or_set_aside(&db, &unreadable, "x").unwrap().unwrap();
        assert!(!set.salvage.readable);
        assert!(!dir.path().join("registry.db-journal").exists());
        assert_eq!(
            std::fs::read(unreadable.join("registry-x.db-journal")).unwrap(),
            journal
        );
    }

    #[test]
    fn stamps_read_as_utc() {
        assert_eq!(stamp(0), "19700101T000000Z");
        assert_eq!(stamp(1_794_813_308), "20261116T071508Z");
        assert_eq!(stamp(951_782_400), "20000229T000000Z");
    }
}

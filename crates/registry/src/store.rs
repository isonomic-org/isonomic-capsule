// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The one way into `registry.db`.
//!
//! A [`Store`] owns the file's schema ([`schema`]), its settings (WAL, full
//! syncs, foreign keys, a busy timeout on every connection) and its
//! threads:
//!
//! - **one writer thread**, with the only connection that writes. Writes
//!   run one at a time in the order they were asked for, so no write ever
//!   waits on another's lock inside SQLite;
//! - **a few reader threads**, each with a read-only connection. In WAL
//!   mode a read never waits for the writer and sees every write that was
//!   committed before it began.
//!
//! SQLite never runs on the caller's thread. An async caller awaits the
//! answer ([`Store::write`], [`Store::read`]). A caller that cannot await
//! ([`Store::write_blocking`], [`Store::read_blocking`]) waits for it, and
//! on a multi-thread runtime first hands its worker's other tasks to
//! another thread, so a slow disk stalls only the call that needs it.
//!
//! Opening the same file twice in one process gives the same store, so
//! every crate that keeps a table here shares the one writer.

pub mod schema;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::thread::JoinHandle;

use rusqlite::{Connection, OpenFlags};

use schema::failure;

/// How many read-only connections a file gets.
const READERS: usize = 2;

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

std::thread_local! {
    /// Set on the store's own threads, to refuse a call that would wait on
    /// the thread it is running on.
    static ON_STORE_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A handle to the registry database. Cheap to clone.
#[derive(Clone)]
pub struct Store {
    inner: Arc<Inner>,
}

struct Inner {
    writer: Option<Sender<Job>>,
    /// `None` for an in-memory database, which has one connection: its
    /// reads go to the writer.
    readers: Option<Sender<Job>>,
    threads: Vec<JoinHandle<()>>,
    journal_mode: String,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // Closing the channels ends the threads; waiting for them means the
        // file is closed when the last handle is gone.
        self.writer = None;
        self.readers = None;
        if ON_STORE_THREAD.with(|on| on.get()) {
            return;
        }
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// The stores open in this process, by file.
fn open_stores() -> &'static Mutex<HashMap<PathBuf, Weak<Inner>>> {
    static OPEN: OnceLock<Mutex<HashMap<PathBuf, Weak<Inner>>>> = OnceLock::new();
    OPEN.get_or_init(Mutex::default)
}

/// `path` with its folder resolved, so two spellings of one file agree.
fn key(path: &Path) -> PathBuf {
    let folder = path.parent().filter(|p| !p.as_os_str().is_empty());
    let folder = folder.unwrap_or(Path::new("."));
    match (folder.canonicalize(), path.file_name()) {
        (Ok(folder), Some(name)) => folder.join(name),
        _ => path.to_path_buf(),
    }
}

fn run(
    name: &str,
    mut conn: Connection,
    jobs: impl Fn() -> Option<Job> + Send + 'static,
) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(move || {
            ON_STORE_THREAD.with(|on| on.set(true));
            while let Some(job) = jobs() {
                // A job that panics drops its answer, which its caller sees
                // as an error; the thread and its connection carry on.
                let run = std::panic::AssertUnwindSafe(|| job(&mut conn));
                let _ = std::panic::catch_unwind(run);
            }
        })
        .expect("the registry store's thread starts")
}

/// Make sure the database file at `path` is there, created user-only if
/// it is new, so it and its journal files are this user's only.
pub(crate) fn reserve(path: &Path) -> rusqlite::Result<()> {
    capsule_core::private::reserve_file(path)
        .map_err(|e| failure(format!("{}: {e}", path.display())))
}

fn stopped() -> rusqlite::Error {
    failure("the registry store did not answer")
}

/// Run `wait` where blocking is allowed: on a multi-thread runtime the
/// worker's other tasks move to another thread first.
fn off_runtime<T>(wait: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    match Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(wait)
        }
        _ => wait(),
    }
}

/// Whether the caller can await an answer from another thread. A
/// current-thread runtime (tests, with paused clocks) has no other worker
/// to keep busy meanwhile, and must not see its clock move while it waits.
fn can_await() -> bool {
    use tokio::runtime::{Handle, RuntimeFlavor};
    matches!(Handle::try_current(), Ok(h) if h.runtime_flavor() == RuntimeFlavor::MultiThread)
}

impl Store {
    /// The store for the database at `path`, made and migrated if need be.
    /// The same file opened again in this process is the same store.
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        if let Some(parent) = path.parent() {
            let _ = capsule_core::private::create_dir_all(parent);
        }
        let key = key(path);
        let mut open = open_stores().lock().unwrap_or_else(|p| p.into_inner());
        open.retain(|_, store| store.strong_count() > 0);
        if let Some(inner) = open.get(&key).and_then(Weak::upgrade) {
            return Ok(Self { inner });
        }
        // Made user-only before the first open; the database's journal
        // files take the same mode.
        reserve(path)?;
        let mut conn = Connection::open(path)?;
        let journal_mode = schema::configure_writer(&conn, true)?;
        schema::migrate(&mut conn)?;
        let (write, jobs) = mpsc::channel::<Job>();
        let mut threads = vec![run("registry-writer", conn, move || jobs.recv().ok())];
        let (read, jobs) = mpsc::channel::<Job>();
        let jobs = Arc::new(Mutex::new(jobs));
        for _ in 0..READERS {
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let conn = Connection::open_with_flags(path, flags)?;
            schema::configure_reader(&conn)?;
            let jobs = Arc::clone(&jobs);
            threads.push(run("registry-reader", conn, move || {
                jobs.lock().unwrap_or_else(|p| p.into_inner()).recv().ok()
            }));
        }
        let inner = Arc::new(Inner {
            writer: Some(write),
            readers: Some(read),
            threads,
            journal_mode,
        });
        open.insert(key, Arc::downgrade(&inner));
        Ok(Self { inner })
    }

    /// A store of its own in memory (tests): one connection, so reads take
    /// their turn with writes.
    pub fn in_memory() -> rusqlite::Result<Self> {
        let mut conn = Connection::open_in_memory()?;
        let journal_mode = schema::configure_writer(&conn, false)?;
        schema::migrate(&mut conn)?;
        let (write, jobs) = mpsc::channel::<Job>();
        let threads = vec![run("registry-writer", conn, move || jobs.recv().ok())];
        Ok(Self {
            inner: Arc::new(Inner {
                writer: Some(write),
                readers: None,
                threads,
                journal_mode,
            }),
        })
    }

    /// The journal mode the file is in: `wal`, unless another process held
    /// it in an older mode when it was opened (`memory` for a store in
    /// memory).
    pub fn journal_mode(&self) -> &str {
        &self.inner.journal_mode
    }

    /// Whether `other` is this same store.
    pub fn same_as(&self, other: &Store) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    fn lane(&self, write: bool) -> Option<&Sender<Job>> {
        let readers = self.inner.readers.as_ref().filter(|_| !write);
        readers.or(self.inner.writer.as_ref())
    }

    fn blocking<T, F>(&self, write: bool, work: F) -> rusqlite::Result<T>
    where
        F: FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
        T: Send + 'static,
    {
        if ON_STORE_THREAD.with(|on| on.get()) {
            return Err(failure("a registry call was made from inside another"));
        }
        let (answer, answered) = mpsc::sync_channel(1);
        let job: Job = Box::new(move |conn| {
            let _ = answer.send(work(conn));
        });
        self.lane(write)
            .ok_or_else(stopped)?
            .send(job)
            .map_err(|_| stopped())?;
        off_runtime(|| answered.recv()).unwrap_or_else(|_| Err(stopped()))
    }

    async fn awaited<T, F>(&self, write: bool, work: F) -> rusqlite::Result<T>
    where
        F: FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
        T: Send + 'static,
    {
        if !can_await() {
            return self.blocking(write, work);
        }
        let (answer, answered) = tokio::sync::oneshot::channel();
        let job: Job = Box::new(move |conn| {
            let _ = answer.send(work(conn));
        });
        self.lane(write)
            .ok_or_else(stopped)?
            .send(job)
            .map_err(|_| stopped())?;
        answered.await.unwrap_or_else(|_| Err(stopped()))
    }

    /// Run `work` on the writer thread and await its answer. Writes run in
    /// the order they were sent. The work is done even if the caller stops
    /// waiting.
    pub async fn write<T, F>(&self, work: F) -> rusqlite::Result<T>
    where
        F: FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
        T: Send + 'static,
    {
        self.awaited(true, work).await
    }

    /// Run `work` on a reader thread and await its answer. It sees every
    /// write that was answered before it was sent.
    pub async fn read<T, F>(&self, work: F) -> rusqlite::Result<T>
    where
        F: FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
        T: Send + 'static,
    {
        self.awaited(false, move |conn| work(conn)).await
    }

    /// [`Store::write`] for a caller that cannot await.
    pub fn write_blocking<T, F>(&self, work: F) -> rusqlite::Result<T>
    where
        F: FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
        T: Send + 'static,
    {
        self.blocking(true, work)
    }

    /// [`Store::read`] for a caller that cannot await.
    pub fn read_blocking<T, F>(&self, work: F) -> rusqlite::Result<T>
    where
        F: FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
        T: Send + 'static,
    {
        self.blocking(false, move |conn| work(conn))
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;

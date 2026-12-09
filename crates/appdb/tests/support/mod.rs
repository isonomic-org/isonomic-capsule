// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A fake database server that speaks the real wire protocol over a Unix
//! socket, for hermetic tests of the engine's side: enough of the start-up,
//! simple-query and extended-query messages for the engine's client, with
//! answers scripted by words in the statement's text:
//!
//! - `slow`: the answer waits until the test releases it, or until the
//!   client asks, on a connection of its own, to cancel it;
//! - `stale`: refused once as a kept statement whose result type changed,
//!   after the test arms it;
//! - `gone`: once the test arms it, refused as naming a table that does
//!   not exist, when run and when prepared;
//! - `syntax`: never prepared, a syntax error;
//! - `deallocate`: drops every statement prepared on the connection;
//! - `denied`: always refused for want of a privilege;
//! - `overtime`: stopped by the statement time limit;
//! - `cancelled`: stopped by a cancel request from elsewhere;
//! - `idle_ended`: the connection ended for a transaction left idle;
//! - `die`: the server drops the connection;
//! - `insert`, `update`, `delete`, `create`: a write, with no rows;
//! - the question which app's role owns a schema (`rolsuper`): the role
//!   the test set in `Seen::owner`, else no rows;
//! - a statement or plain query holding text the test set in
//!   `Seen::rows`: those rows, one text column each;
//! - any other catalogue read (`pg_`): no rows;
//!
//! A statement holding text set in `Seen::refuse` is refused, run or sent
//! as a plain command. Every statement run and every plain command is
//! recorded with the database it ran in (`Seen::ran_in`).
//! - anything else: one row with one text column.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{watch, Notify};

pub const PORT: u16 = 5432;
/// The start-up code of a request to cancel another connection's statement.
const CANCEL: i32 = 80877102;
const WROTE: &str = "txid_current_if_assigned";
const BOOL: i32 = 16;
const TEXT: i32 = 25;

#[derive(Default)]
pub struct Seen {
    /// Statements parsed, with the role that parsed them.
    pub parsed: Mutex<Vec<(String, String)>>,
    /// Statements run, with the role that ran them.
    pub ran: Mutex<Vec<(String, String)>>,
    /// Connections opened, by role.
    pub opened: Mutex<HashMap<String, usize>>,
    /// The start-up `options` each role's connections asked for.
    pub options: Mutex<HashMap<String, String>>,
    /// The role answered for the question which app's role owns a schema.
    pub owner: Mutex<Option<String>>,
    /// Rows answered for any statement holding the text; those in
    /// `rows_in_tx` only inside a transaction, and before `rows`.
    pub rows: Mutex<Vec<(String, Vec<String>)>>,
    pub rows_in_tx: Mutex<Vec<(String, Vec<String>)>>,
    /// Text that has a statement refused while it is set.
    pub refuse: Mutex<Option<String>>,
    /// Every statement run and plain command sent: role, database, text.
    pub ran_in: Mutex<Vec<(String, String, String)>>,
    /// Statements now waiting to be released, and every one that ever
    /// started to wait.
    pub waiting: AtomicUsize,
    pub started: AtomicUsize,
    /// Slow statements stopped by a request to cancel them.
    pub cancelled: AtomicUsize,
    /// Each open connection's way to cancel its statement, by its key.
    cancels: Mutex<HashMap<i32, Arc<Notify>>>,
    keys: AtomicUsize,
    pub stale: AtomicBool,
    pub gone: AtomicBool,
    /// Connections open now, and the most there have been at once.
    pub open: AtomicUsize,
    pub most_open: AtomicUsize,
}

pub struct FakeDatabase {
    pub seen: Arc<Seen>,
    release: watch::Sender<bool>,
    dir: PathBuf,
}

impl FakeDatabase {
    /// Listen in `dir`, on the socket the engine's client looks for.
    pub fn start(dir: &Path) -> Self {
        let listener = UnixListener::bind(dir.join(format!(".s.PGSQL.{PORT}"))).unwrap();
        let seen = Arc::new(Seen::default());
        let (release, released) = watch::channel(false);
        let all = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let conn = Conn {
                    key: 0,
                    cancel: Arc::default(),
                    stream,
                    seen: Arc::clone(&all),
                    released: released.clone(),
                    role: String::new(),
                    database: String::new(),
                    statements: HashMap::new(),
                    bound: None,
                    tx: Tx::Idle,
                    wrote: false,
                    skipping: false,
                };
                tokio::spawn(conn.serve());
            }
        });
        Self {
            seen,
            release,
            dir: dir.to_path_buf(),
        }
    }

    pub fn dir(&self) -> PathBuf {
        self.dir.clone()
    }

    /// Let every `slow` statement answer, now and from here on.
    pub fn release(&self) {
        self.release.send_replace(true);
    }

    pub fn parsed(&self, sql: &str) -> usize {
        let parsed = self.seen.parsed.lock().unwrap();
        parsed.iter().filter(|(_, s)| s == sql).count()
    }

    pub fn ran(&self, sql: &str) -> usize {
        let ran = self.seen.ran.lock().unwrap();
        ran.iter().filter(|(_, s)| s == sql).count()
    }

    pub fn opened(&self, role: &str) -> usize {
        let opened = self.seen.opened.lock().unwrap();
        opened.get(role).copied().unwrap_or(0)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Tx {
    Idle,
    Open,
    Failed,
}

struct Conn {
    /// What a request to cancel this connection's statement names.
    key: i32,
    cancel: Arc<Notify>,
    stream: UnixStream,
    seen: Arc<Seen>,
    released: watch::Receiver<bool>,
    role: String,
    database: String,
    statements: HashMap<String, String>,
    bound: Option<String>,
    tx: Tx,
    wrote: bool,
    /// After an error, extended-query messages are skipped up to Sync.
    skipping: bool,
}

fn message(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend(((body.len() + 4) as i32).to_be_bytes());
    out.extend(body);
    out
}

fn text(bytes: &[u8]) -> (String, &[u8]) {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    let rest = bytes.get(end + 1..).unwrap_or_default();
    (String::from_utf8_lossy(&bytes[..end]).into_owned(), rest)
}

fn error(code: &str, says: &str) -> Vec<u8> {
    severe("ERROR", code, says)
}

fn severe(severity: &str, code: &str, says: &str) -> Vec<u8> {
    let body = format!("S{severity}\0V{severity}\0C{code}\0M{says}\0\0");
    message(b'E', body.as_bytes())
}

fn is_write(sql: &str) -> bool {
    let sql = sql.trim_start().to_ascii_lowercase();
    ["insert", "update", "delete", "create"]
        .iter()
        .any(|verb| sql.starts_with(verb))
}

/// The columns a statement answers with: none for a write.
fn columns(sql: &str) -> Option<i32> {
    (!is_write(sql) && !sql.contains("deallocate")).then_some(TEXT)
}

fn row_description(kind: i32) -> Vec<u8> {
    let mut body = 1i16.to_be_bytes().to_vec();
    body.extend(b"v\0");
    body.extend(0i32.to_be_bytes());
    body.extend(0i16.to_be_bytes());
    body.extend(kind.to_be_bytes());
    body.extend((-1i16).to_be_bytes());
    body.extend((-1i32).to_be_bytes());
    body.extend(1i16.to_be_bytes());
    message(b'T', &body)
}

fn data_row(value: &[u8]) -> Vec<u8> {
    let mut body = 1i16.to_be_bytes().to_vec();
    body.extend((value.len() as i32).to_be_bytes());
    body.extend(value);
    message(b'D', &body)
}

impl Conn {
    fn record(&self, sql: &str) {
        let ran = (self.role.clone(), self.database.clone(), sql.to_string());
        self.seen.ran_in.lock().unwrap().push(ran);
    }

    /// The rows a test set for a statement holding their text.
    fn scripted(&self, sql: &str) -> Option<Vec<String>> {
        let in_tx = self.seen.rows_in_tx.lock().unwrap();
        let found = in_tx.iter().find(|(text, _)| sql.contains(text.as_str()));
        if let Some((_, rows)) = found.filter(|_| self.tx == Tx::Open) {
            return Some(rows.clone());
        }
        let rows = self.seen.rows.lock().unwrap();
        let found = rows.iter().find(|(text, _)| sql.contains(text.as_str()));
        found.map(|(_, rows)| rows.clone())
    }

    async fn answer(&mut self, rows: &[String]) -> std::io::Result<()> {
        for row in rows {
            self.send(data_row(row.as_bytes())).await?;
        }
        let tag = format!("SELECT {}\0", rows.len());
        self.send(message(b'C', tag.as_bytes())).await
    }

    fn refused(&self, sql: &str) -> bool {
        let refuse = self.seen.refuse.lock().unwrap();
        refuse
            .as_ref()
            .is_some_and(|text| sql.contains(text.as_str()))
    }

    async fn serve(mut self) {
        let Ok(startup) = self.startup().await else {
            return;
        };
        if startup.len() >= 12 && startup[..4] == CANCEL.to_be_bytes() {
            // A request to cancel: no connection of its own, no answer.
            let key = i32::from_be_bytes(startup[4..8].try_into().unwrap());
            let found = self.seen.cancels.lock().unwrap().get(&key).cloned();
            if let Some(cancel) = found {
                cancel.notify_waiters();
            }
            return;
        }
        let open = self.seen.open.fetch_add(1, Ordering::SeqCst) + 1;
        self.seen.most_open.fetch_max(open, Ordering::SeqCst);
        self.key = self.seen.keys.fetch_add(1, Ordering::SeqCst) as i32 + 1;
        let cancel = Arc::clone(&self.cancel);
        self.seen.cancels.lock().unwrap().insert(self.key, cancel);
        let _ = self.run(startup).await;
        self.seen.cancels.lock().unwrap().remove(&self.key);
        self.seen.open.fetch_sub(1, Ordering::SeqCst);
    }

    async fn startup(&mut self) -> std::io::Result<Vec<u8>> {
        let len = self.stream.read_i32().await? as usize;
        let mut startup = vec![0; len.saturating_sub(4)];
        self.stream.read_exact(&mut startup).await?;
        Ok(startup)
    }

    async fn send(&mut self, bytes: Vec<u8>) -> std::io::Result<()> {
        self.stream.write_all(&bytes).await
    }

    fn ready(&self) -> Vec<u8> {
        let status = match self.tx {
            Tx::Idle => b'I',
            Tx::Open => b'T',
            Tx::Failed => b'E',
        };
        message(b'Z', &[status])
    }

    async fn fail(&mut self, code: &str, says: &str) -> std::io::Result<()> {
        if self.tx == Tx::Open {
            self.tx = Tx::Failed;
        }
        self.skipping = true;
        self.send(error(code, says)).await
    }

    async fn run(&mut self, startup: Vec<u8>) -> std::io::Result<()> {
        let mut rest = &startup[4..];
        let mut options = String::new();
        while !rest.is_empty() && rest[0] != 0 {
            let (key, after) = text(rest);
            let (value, after) = text(after);
            if key == "user" {
                self.role = value;
            } else if key == "database" {
                self.database = value;
            } else if key == "options" {
                options = value;
            }
            rest = after;
        }
        let asked = (self.role.clone(), options);
        self.seen.options.lock().unwrap().insert(asked.0, asked.1);
        *self
            .seen
            .opened
            .lock()
            .unwrap()
            .entry(self.role.clone())
            .or_default() += 1;
        self.send(message(b'R', &0i32.to_be_bytes())).await?;
        let mut key = self.key.to_be_bytes().to_vec();
        key.extend(self.key.to_be_bytes());
        self.send(message(b'K', &key)).await?;
        self.send(self.ready()).await?;
        loop {
            let tag = self.stream.read_u8().await?;
            let len = self.stream.read_i32().await? as usize;
            let mut body = vec![0; len - 4];
            self.stream.read_exact(&mut body).await?;
            match tag {
                b'X' => return Ok(()),
                b'Q' => self.simple(&text(&body).0).await?,
                b'S' => {
                    self.skipping = false;
                    self.send(self.ready()).await?;
                }
                _ if self.skipping => {}
                b'P' => self.parse(&body).await?,
                b'D' => self.describe(&body).await?,
                b'B' => {
                    let (_, rest) = text(&body);
                    self.bound = self.statements.get(&text(rest).0).cloned();
                    match self.bound {
                        Some(_) => self.send(message(b'2', &[])).await?,
                        None => {
                            self.fail("26000", "prepared statement does not exist")
                                .await?
                        }
                    }
                }
                b'E' => {
                    if !self.execute().await? {
                        return Ok(());
                    }
                }
                b'C' => {
                    self.statements.remove(&text(&body[1..]).0);
                    self.send(message(b'3', &[])).await?;
                }
                _ => {}
            }
        }
    }

    /// The start and end of a transaction, the question whether it has
    /// written, and anything else as a plain command.
    async fn simple(&mut self, sql: &str) -> std::io::Result<()> {
        self.record(sql);
        let verb = sql.trim().to_ascii_uppercase();
        if verb == "BEGIN" || verb.starts_with("START TRANSACTION") {
            (self.tx, self.wrote) = (Tx::Open, false);
        } else if verb == "COMMIT" || verb == "ROLLBACK" {
            self.tx = Tx::Idle;
        } else if self.tx == Tx::Failed {
            let says = "current transaction is aborted";
            self.send(error("25P02", says)).await?;
            return self.send(self.ready()).await;
        }
        if self.refused(sql) {
            if self.tx == Tx::Open {
                self.tx = Tx::Failed;
            }
            self.send(error("XX000", "refused by the test")).await?;
            return self.send(self.ready()).await;
        }
        if let Some(rows) = self.scripted(sql) {
            self.send(row_description(TEXT)).await?;
            self.answer(&rows).await?;
        } else if sql.contains(WROTE) {
            self.send(row_description(BOOL)).await?;
            let answer = if self.wrote { b"t" } else { b"f" };
            self.send(data_row(answer)).await?;
            self.send(message(b'C', b"SELECT 1\0")).await?;
        } else {
            self.send(message(b'C', b"OK\0")).await?;
        }
        self.send(self.ready()).await
    }

    async fn parse(&mut self, body: &[u8]) -> std::io::Result<()> {
        if self.tx == Tx::Failed {
            return self.fail("25P02", "current transaction is aborted").await;
        }
        let (name, rest) = text(body);
        let (sql, _) = text(rest);
        if sql.matches(';').count() > 0 {
            return self.fail("42601", "cannot insert multiple commands").await;
        }
        if sql.contains("syntax") {
            return self
                .fail("42601", "syntax error at or near \"syntax\"")
                .await;
        }
        if sql.contains("gone") && self.seen.gone.load(Ordering::SeqCst) {
            return self.fail("42P01", "relation does not exist").await;
        }
        let parsed = (self.role.clone(), sql.clone());
        self.seen.parsed.lock().unwrap().push(parsed);
        self.statements.insert(name, sql);
        self.send(message(b'1', &[])).await
    }

    async fn describe(&mut self, body: &[u8]) -> std::io::Result<()> {
        let Some(sql) = self.statements.get(&text(&body[1..]).0).cloned() else {
            return self
                .fail("26000", "prepared statement does not exist")
                .await;
        };
        let params = (1..=9).filter(|n| sql.contains(&format!("${n}"))).count() as i16;
        let mut described = params.to_be_bytes().to_vec();
        for _ in 0..params {
            described.extend(TEXT.to_be_bytes());
        }
        self.send(message(b't', &described)).await?;
        match columns(&sql) {
            Some(kind) => self.send(row_description(kind)).await,
            None => self.send(message(b'n', &[])).await,
        }
    }

    /// Answer the bound statement; false when the connection is dropped.
    async fn execute(&mut self) -> std::io::Result<bool> {
        let sql = self.bound.take().unwrap_or_default();
        if self.tx == Tx::Failed {
            self.fail("25P02", "current transaction is aborted").await?;
            return Ok(true);
        }
        let ran = (self.role.clone(), sql.clone());
        self.seen.ran.lock().unwrap().push(ran);
        self.record(&sql);
        let scripted = self.scripted(&sql);
        if sql.contains("die") {
            return Ok(false);
        }
        if sql.contains("slow") {
            let cancel = Arc::clone(&self.cancel);
            let cancelled = cancel.notified();
            tokio::pin!(cancelled);
            cancelled.as_mut().enable();
            self.seen.waiting.fetch_add(1, Ordering::SeqCst);
            self.seen.started.fetch_add(1, Ordering::SeqCst);
            let stopped = tokio::select! {
                _ = self.released.wait_for(|released| *released) => false,
                _ = cancelled => true,
            };
            self.seen.waiting.fetch_sub(1, Ordering::SeqCst);
            if stopped {
                self.seen.cancelled.fetch_add(1, Ordering::SeqCst);
                let says = "canceling statement due to user request";
                self.fail("57014", says).await?;
                return Ok(true);
            }
        }
        if sql.contains("idle_ended") {
            let says = "terminating connection due to idle-in-transaction timeout";
            self.send(severe("FATAL", "25P03", says)).await?;
            return Ok(false);
        }
        if self.refused(&sql) {
            self.fail("XX000", "refused by the test").await?;
        } else if let Some(rows) = scripted {
            self.answer(&rows).await?;
        } else if sql.contains("denied") {
            self.fail("42501", "permission denied").await?;
        } else if sql.contains("overtime") {
            let says = "canceling statement due to statement timeout";
            self.fail("57014", says).await?;
        } else if sql.contains("cancelled") {
            let says = "canceling statement due to user request";
            self.fail("57014", says).await?;
        } else if sql.contains("gone") && self.seen.gone.load(Ordering::SeqCst) {
            self.fail("42P01", "relation does not exist").await?;
        } else if sql.contains("deallocate") {
            self.statements.clear();
            self.send(message(b'C', b"DEALLOCATE ALL\0")).await?;
        } else if sql.contains("stale") && self.seen.stale.swap(false, Ordering::SeqCst) {
            let says = "cached plan must not change result type";
            self.fail("0A000", says).await?;
        } else if is_write(&sql) {
            self.wrote = true;
            self.send(message(b'C', b"INSERT 0 1\0")).await?;
        } else if let Some(owner) = sql
            .contains("rolsuper")
            .then(|| self.seen.owner.lock().unwrap().clone())
            .flatten()
        {
            self.send(data_row(owner.as_bytes())).await?;
            self.send(message(b'C', b"SELECT 1\0")).await?;
        } else if sql.contains("pg_") {
            self.send(message(b'C', b"SELECT 0\0")).await?;
        } else {
            self.send(data_row(b"ok")).await?;
            self.send(message(b'C', b"SELECT 1\0")).await?;
        }
        Ok(true)
    }
}

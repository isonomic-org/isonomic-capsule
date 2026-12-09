// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The single-name system calls a change is made of, each relative to a
//! folder held open and never following a link: make a folder, make a new
//! file, remove one name, and move one name to another without replacing
//! what is there (the system's own no-replace rename, so a destination
//! that appears after it was looked at is never replaced).

use std::ffi::CString;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicU64, Ordering};

use cap_std::fs::Dir;

fn c(name: &str) -> io::Result<CString> {
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    CString::new(name).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

fn checked(r: libc::c_int) -> io::Result<()> {
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Make the folder `name` in `dir`.
pub fn mkdir_at(dir: &Dir, name: &str) -> io::Result<()> {
    let name = c(name)?;
    // SAFETY: `dir` is an open folder and `name` one NUL-terminated name.
    checked(unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o777) })
}

/// Remove the name `name` from `dir`: a file or link, or (`folder`) an
/// empty folder. A link is removed itself, never what it names.
pub fn unlink_at(dir: &Dir, name: &str, folder: bool) -> io::Result<()> {
    let name = c(name)?;
    let flags = if folder { libc::AT_REMOVEDIR } else { 0 };
    // SAFETY: as above.
    checked(unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), flags) })
}

/// Make the new file `name` in `dir` for writing, with `mode` (less the
/// process's mask). Fails if anything, a link included, is there.
pub fn create_new(dir: &Dir, name: &str, mode: u32) -> io::Result<File> {
    let name = c(name)?;
    let flags = libc::O_WRONLY
        | libc::O_CREAT
        | libc::O_EXCL
        | libc::O_NOFOLLOW
        | libc::O_CLOEXEC
        | libc::O_NOCTTY;
    // SAFETY: as above; the descriptor returned is owned here alone.
    let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags, mode as libc::c_uint) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` was just opened and is not owned anywhere else.
    Ok(File::from(unsafe { OwnedFd::from_raw_fd(fd) }))
}

/// Open the file `name` in `dir`, which this process just made, to add
/// to its end. Follows no link.
pub fn open_append(dir: &Dir, name: &str) -> io::Result<File> {
    let name = c(name)?;
    let flags =
        libc::O_WRONLY | libc::O_APPEND | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NOCTTY;
    // SAFETY: as above; the descriptor returned is owned here alone.
    let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` was just opened and is not owned anywhere else.
    Ok(File::from(unsafe { OwnedFd::from_raw_fd(fd) }))
}

/// Move `from` in `src` to `to` in `dst`. With `replace`, what is at `to`
/// is replaced in one step (the system's rename, which never follows a
/// link at either name). Without it, the move fails with `AlreadyExists`
/// if anything is at `to` at the moment of the move. A file system that
/// cannot move without replacing (the call answers `EINVAL`) fails it
/// with `Unsupported`: a plain rename is never used instead, since it
/// could replace what appeared at `to`.
pub fn rename_at(src: &Dir, from: &str, dst: &Dir, to: &str, replace: bool) -> io::Result<()> {
    let (from, to) = (c(from)?, c(to)?);
    let (s, d) = (src.as_raw_fd(), dst.as_raw_fd());
    if replace {
        // SAFETY: two open folders and two NUL-terminated names.
        return checked(unsafe { libc::renameat(s, from.as_ptr(), d, to.as_ptr()) });
    }
    no_replace(s, &from, d, &to)
}

fn unsupported(r: io::Result<()>) -> io::Result<()> {
    match r {
        Err(e) if e.raw_os_error() == Some(libc::EINVAL) => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this disk cannot move a file without risking replacing another",
        )),
        r => r,
    }
}

#[cfg(target_os = "linux")]
fn no_replace(s: libc::c_int, from: &CString, d: libc::c_int, to: &CString) -> io::Result<()> {
    let flags = libc::RENAME_NOREPLACE;
    // SAFETY: as above.
    unsupported(checked(unsafe {
        libc::renameat2(s, from.as_ptr(), d, to.as_ptr(), flags)
    }))
}

#[cfg(target_os = "macos")]
fn no_replace(s: libc::c_int, from: &CString, d: libc::c_int, to: &CString) -> io::Result<()> {
    let flags = libc::RENAME_EXCL;
    // SAFETY: as above.
    unsupported(checked(unsafe {
        libc::renameatx_np(s, from.as_ptr(), d, to.as_ptr(), flags)
    }))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn no_replace(_: libc::c_int, _: &CString, _: libc::c_int, _: &CString) -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// Make what was written to `dir` so far reach the disk.
pub fn sync_dir(dir: &Dir) -> io::Result<()> {
    // SAFETY: `dir` is an open folder.
    checked(unsafe { libc::fsync(dir.as_raw_fd()) })
}

/// A name for a temporary file beside `name` that no other is given:
/// random, and counted within the process.
pub fn temp_name(name: &str) -> String {
    use std::io::Read as _;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut random = [0u8; 8];
    let read = File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut random));
    if read.is_err() {
        // The count and the time still tell it apart; the file is made
        // only if nothing is at its name.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        random = now.map_or(0, |d| d.as_nanos() as u64).to_le_bytes();
    }
    let random = u64::from_le_bytes(random);
    let short: String = name.chars().take(64).collect();
    format!(".{short}.{random:016x}-{n}.isonomic-partial")
}

/// Write `bytes` to the new temporary file `name` in `dir`, and make it
/// reach the disk. With `mode`, the file gets exactly that mode (the one
/// of the file it replaces); without, the usual mode less the process's
/// mask. `after` is called once half is written (tests stop the engine
/// there). A failure removes it.
pub fn write_new(
    dir: &Dir,
    name: &str,
    mode: Option<u32>,
    bytes: &[u8],
    after: &dyn Fn(),
) -> io::Result<()> {
    let mut file = create_new(dir, name, mode.unwrap_or(0o666) & 0o777)?;
    let half = bytes.len() / 2;
    let written = (|| {
        if let Some(mode) = mode {
            // SAFETY: `file` is open.
            checked(unsafe { libc::fchmod(file.as_raw_fd(), mode as libc::mode_t) })?;
        }
        file.write_all(&bytes[..half])?;
        after();
        file.write_all(&bytes[half..])?;
        file.sync_all()
    })();
    if written.is_err() {
        let _ = unlink_at(dir, name, false);
    }
    written
}

/// What a name in a folder is, without following a link: its device and
/// file numbers and its kind. `None` when nothing is there.
pub fn id_at(dir: &Dir, name: &str) -> io::Result<Option<Id>> {
    use cap_std::fs::MetadataExt as _;
    match dir.symlink_metadata(name) {
        Ok(m) => Ok(Some(Id {
            dev: m.dev(),
            ino: m.ino(),
            dir: m.is_dir(),
            link: m.file_type().is_symlink(),
            changed: (m.mtime(), m.mtime_nsec(), m.size()),
        })),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Which file a name was: its device and file numbers, its kind, and
/// when its content last changed and its size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Id {
    pub dev: u64,
    pub ino: u64,
    pub dir: bool,
    pub link: bool,
    pub changed: (i64, i64, u64),
}

impl Id {
    /// The same file.
    pub fn same(&self, other: &Id) -> bool {
        self.dev == other.dev && self.ino == other.ino
    }

    /// The same file, its content untouched since: a file removed and
    /// another made may get the same numbers, but not the same time of
    /// writing. A folder's entries are not its content here.
    pub fn unchanged(&self, other: &Id) -> bool {
        self.same(other) && (self.dir || self.changed == other.changed)
    }
}

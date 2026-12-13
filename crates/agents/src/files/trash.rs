// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The system Trash. A trashed file or folder is moved there whole, never
//! deleted, and can be moved back.
//!
//! - On macOS: the person's Trash folder (`~/.Trash`), under a name no
//!   other item there has (`notes.md`, then `notes 2.md`, ...).
//! - On Linux: the home trash of the desktop's trash rules, under the
//!   person's data folder (`$XDG_DATA_HOME/Trash`, by default
//!   `~/.local/share/Trash`): the item goes to `files/` and a
//!   `.trashinfo` record of where it was and when to `info/`. The record
//!   is written first, made with a name no other has, as the rules say.
//!
//! Every move is the system's no-replace rename: nothing already in the
//! Trash is replaced. An item on another disk than the Trash is not moved
//! (the rename cannot cross disks), and never copied and deleted instead.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use cap_std::fs::Dir;

use super::sys::{create_new, id_at, rename_at, sync_dir, unlink_at, Id};

/// Where trashed items go.
#[derive(Clone, Debug)]
pub enum Trash {
    /// A Trash folder that items are moved into by name alone (macOS).
    Folder(PathBuf),
    /// The desktop trash rules' home trash, in this data folder (Linux).
    Desktop(PathBuf),
}

/// One item in the Trash: its name there, and its record's, if any.
#[derive(Clone, Debug)]
pub struct Trashed {
    pub name: String,
    pub info: Option<String>,
    pub id: Id,
}

/// The most names tried for one item.
const MAX_NAMES: usize = 10_000;

fn open(path: &Path) -> io::Result<Dir> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    Dir::open_ambient_dir(path, cap_std::ambient_authority())
}

/// `name`'s `n`th spelling: `name`, then `name 2`, `name 3`, before the
/// extension.
fn nth(name: &str, n: usize) -> String {
    if n == 1 {
        return name.to_owned();
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} {n}.{ext}"),
        _ => format!("{name} {n}"),
    }
}

/// A path as the trash rules record it: each byte outside the plain ones
/// escaped as `%XX`.
fn escaped(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt as _;
    let mut out = String::new();
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Seconds since the epoch as `YYYY-MM-DDThh:mm:ss`, in UTC.
pub fn stamp(unix: i64) -> String {
    let (days, secs) = (unix.div_euclid(86_400), unix.rem_euclid(86_400));
    // Days to a civil date (proleptic Gregorian).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}")
}

impl Trash {
    /// The Trash of the system the engine runs on, for a person whose
    /// home folder is `home` and whose data folder, if set, is `data`.
    pub fn of_system(home: &Path, data: Option<&Path>) -> Self {
        if cfg!(target_os = "macos") {
            return Trash::Folder(home.join(".Trash"));
        }
        let data = data.filter(|d| d.is_absolute());
        let data = data.map_or_else(|| home.join(".local/share"), Path::to_path_buf);
        Trash::Desktop(data.join("Trash"))
    }

    fn files(&self) -> io::Result<Dir> {
        match self {
            Trash::Folder(path) => open(path),
            Trash::Desktop(path) => open(&path.join("files")),
        }
    }

    fn info(&self) -> io::Result<Option<Dir>> {
        match self {
            Trash::Folder(_) => Ok(None),
            Trash::Desktop(path) => open(&path.join("info")).map(Some),
        }
    }

    /// Move `name` in `parent`, which is at `original`, to the Trash at
    /// `now`. `id` is what `name` was when it was checked: something else
    /// there now is not moved.
    pub fn put(
        &self,
        (parent, name): (&Dir, &str),
        original: &Path,
        id: Id,
        now: i64,
    ) -> io::Result<Trashed> {
        let files = self.files()?;
        let info = self.info()?;
        for n in 1..=MAX_NAMES {
            let candidate = nth(name, n);
            if id_at(&files, &candidate)?.is_some() {
                continue;
            }
            let record = match &info {
                Some(info) => {
                    let record = format!("{candidate}.trashinfo");
                    let text = format!(
                        "[Trash Info]\nPath={}\nDeletionDate={}\n",
                        escaped(original),
                        stamp(now)
                    );
                    match create_new(info, &record, 0o600) {
                        Ok(mut file) => {
                            let written = file
                                .write_all(text.as_bytes())
                                .and_then(|()| file.sync_all());
                            if let Err(e) = written {
                                // No record is left for an item never moved.
                                let _ = unlink_at(info, &record, false);
                                return Err(e);
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                        Err(e) => return Err(e),
                    }
                    Some(record)
                }
                None => None,
            };
            let forget = |record: &Option<String>| {
                if let (Some(info), Some(record)) = (&info, record) {
                    let _ = unlink_at(info, record, false);
                }
            };
            if !matches!(id_at(parent, name)?, Some(now) if now.same(&id)) {
                forget(&record);
                return Err(io::Error::from(io::ErrorKind::NotFound));
            }
            match rename_at(parent, name, &files, &candidate, false) {
                Ok(()) => {
                    let _ = sync_dir(&files);
                    let _ = sync_dir(parent);
                    // As it is now, in the Trash.
                    let id = match id_at(&files, &candidate) {
                        Ok(Some(now)) if now.same(&id) => now,
                        _ => id,
                    };
                    return Ok(Trashed {
                        name: candidate,
                        info: record,
                        id,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => forget(&record),
                Err(e) => {
                    forget(&record);
                    return Err(e);
                }
            }
        }
        Err(io::Error::from(io::ErrorKind::AlreadyExists))
    }

    /// Whether anything is still in the Trash under `item`'s name: none
    /// once the person has emptied it or taken the item out.
    pub fn has_name(&self, item: &Trashed) -> bool {
        let files = self.files();
        files.is_ok_and(|f| matches!(id_at(&f, &item.name), Ok(Some(_))))
    }

    /// Whether `item` is still in the Trash as it was put there.
    pub fn holds(&self, item: &Trashed) -> bool {
        let files = self.files();
        files.is_ok_and(|f| matches!(id_at(&f, &item.name), Ok(Some(id)) if id.unchanged(&item.id)))
    }

    /// Whether the very item `item` names is still in the Trash, changed
    /// there since or not.
    pub fn holds_same(&self, item: &Trashed) -> bool {
        let files = self.files();
        files.is_ok_and(|f| matches!(id_at(&f, &item.name), Ok(Some(id)) if id.same(&item.id)))
    }

    /// Move `item` back to `name` in `parent`, replacing nothing, and drop
    /// its record.
    pub fn take_back(&self, item: &Trashed, (parent, name): (&Dir, &str)) -> io::Result<()> {
        let files = self.files()?;
        rename_at(&files, &item.name, parent, name, false)?;
        let _ = sync_dir(parent);
        if let (Some(info), Some(record)) = (self.info()?, &item.info) {
            let _ = unlink_at(&info, record, false);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_paths_are_written_as_the_rules_say() {
        assert_eq!(stamp(0), "1970-01-01T00:00:00");
        assert_eq!(stamp(1_800_000_000), "2027-01-15T08:00:00");
        assert_eq!(stamp(951_782_400), "2000-02-29T00:00:00");
        assert_eq!(
            escaped(Path::new("/home/a b/ü%.md")),
            "/home/a%20b/%C3%BC%25.md"
        );
        assert_eq!(nth("notes.md", 1), "notes.md");
        assert_eq!(nth("notes.md", 3), "notes 3.md");
        assert_eq!(nth(".hidden", 2), ".hidden 2");
        assert_eq!(nth("folder", 2), "folder 2");
    }
}

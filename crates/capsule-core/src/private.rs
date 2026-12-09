// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! User-only directories and files that are never reached through a
//! symbolic link: the run directory, each service's socket directory and
//! the pid files beside them.
//!
//! A directory is created user-only, then opened without following a link
//! and checked to be a directory of this user's; its mode is set through
//! that handle, so what is checked is what is changed. A file is opened the
//! same way, so a link left in its place is refused, not written through.

use std::path::Path;

/// The error for a path that is refused, naming it and why.
fn refused(path: &Path, why: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        format!("{} {why}", path.display()),
    )
}

/// Make `dir` a user-only directory of this user's, creating it (and any
/// missing parent) if need be. A symbolic link, a file or a directory of
/// another user's in its place is refused and left as it is.
pub fn user_only_dir(dir: &Path) -> std::io::Result<()> {
    if let Some(parent) = dir.parent() {
        if !parent.as_os_str().is_empty() {
            builder().recursive(true).create(parent)?;
        }
    }
    match builder().create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    secure_dir(dir)
}

/// A directory builder that makes what it creates user-only.
pub(crate) fn builder() -> std::fs::DirBuilder {
    #[allow(unused_mut)]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
}

/// Make an existing `dir` user-only, through a handle opened without
/// following a link.
#[cfg(unix)]
pub(crate) fn secure_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(dir)
        .map_err(|e| match e.raw_os_error() {
            Some(libc::ELOOP) | Some(libc::ENOTDIR) => {
                refused(dir, "is not a directory of its own")
            }
            _ => e,
        })?;
    if handle.metadata()?.uid() != user_id() {
        return Err(refused(dir, "belongs to another user"));
    }
    handle.set_permissions(std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
pub(crate) fn secure_dir(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Replace the contents of the user-only file at `path`, creating it. A
/// link, or anything but a plain file of this user's, in its place is
/// refused and left as it is.
pub fn write_user_only_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = open_plain(path, &mut options)?;
    file.set_len(0)?;
    file.write_all(contents)
}

/// Read the plain file at `path`, refusing a link in its place.
pub fn read_plain_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = open_plain(path, std::fs::OpenOptions::new().read(true))?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text)
}

/// Open without following a link and without waiting on a pipe, then check
/// that what was opened is a plain file of this user's.
fn open_plain(path: &Path, options: &mut std::fs::OpenOptions) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        let file = options.open(path).map_err(|e| match e.raw_os_error() {
            Some(libc::ELOOP) => refused(path, "is a link, not a file of its own"),
            _ => e,
        })?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(refused(path, "is not a plain file"));
        }
        if meta.uid() != user_id() {
            return Err(refused(path, "belongs to another user"));
        }
        Ok(file)
    }
    #[cfg(not(unix))]
    options.open(path)
}

#[cfg(unix)]
pub(crate) fn user_id() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { libc::getuid() }
}

#[cfg(not(unix))]
pub(crate) fn user_id() -> u32 {
    0
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_directory_is_made_and_kept_user_only() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("run/cache");
        user_only_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        user_only_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
    }

    #[test]
    fn a_link_or_a_file_in_place_of_a_directory_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o755)).unwrap();
        let dir = tmp.path().join("cache");
        std::os::unix::fs::symlink(&elsewhere, &dir).unwrap();
        let error = user_only_dir(&dir).unwrap_err();
        assert!(
            error.to_string().contains("is not a directory of its own"),
            "{error}"
        );
        assert_eq!(
            mode(&elsewhere),
            0o755,
            "what the link points at is untouched"
        );
        std::fs::remove_file(&dir).unwrap();
        std::fs::write(&dir, b"").unwrap();
        assert!(user_only_dir(&dir).is_err());
    }

    #[test]
    fn a_file_is_written_user_only_and_read_back() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("service.pid");
        write_user_only_file(&path, b"1234\n5\n").unwrap();
        write_user_only_file(&path, b"42\n").unwrap();
        assert_eq!(read_plain_file(&path).unwrap(), "42\n");
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn a_link_in_place_of_a_file_is_neither_written_nor_read() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("target");
        std::fs::write(&target, b"kept").unwrap();
        let path = tmp.path().join("service.pid");
        std::os::unix::fs::symlink(&target, &path).unwrap();
        let error = write_user_only_file(&path, b"42\n").unwrap_err();
        assert!(error.to_string().contains("is a link"), "{error}");
        assert!(read_plain_file(&path).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"kept");
        // A dangling one creates nothing where it points.
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("nowhere"), &path).unwrap();
        assert!(write_user_only_file(&path, b"42\n").is_err());
        assert!(!tmp.path().join("nowhere").exists());
    }
}

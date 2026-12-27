// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Free space on the volume that holds a folder: read before a download
//! starts, and watched after a service stopped on a full disk.

use std::path::Path;

/// How much space the volume holding a directory has for this user.
pub trait DiskSpace: Send + Sync {
    /// Bytes available, or `None` when it cannot be read.
    fn available(&self, dir: &Path) -> Option<u64>;
}

/// The volume's own figure (`statvfs`: blocks available to this user),
/// read at the directory or, while it does not exist yet (a first
/// download), at its nearest parent that does.
pub struct SystemDisk;

impl DiskSpace for SystemDisk {
    #[cfg(unix)]
    fn available(&self, dir: &Path) -> Option<u64> {
        use std::os::unix::ffi::OsStrExt;
        let dir = dir.ancestors().find(|p| p.exists())?;
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `path` is a valid C string and `stat` a writable statvfs.
        if unsafe { libc::statvfs(path.as_ptr(), &mut stat) } != 0 {
            return None;
        }
        #[allow(clippy::unnecessary_cast)] // The field widths differ by system.
        Some(stat.f_bavail as u64 * stat.f_frsize as u64)
    }

    /// Not read off Unix yet: nothing is refused or waited for on it.
    #[cfg(not(unix))]
    fn available(&self, _: &Path) -> Option<u64> {
        None
    }
}

/// A fixed figure, for tests.
pub struct FixedDisk(pub u64);

impl DiskSpace for FixedDisk {
    fn available(&self, _: &Path) -> Option<u64> {
        Some(self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_real_volume_can_be_read() {
        let dir = tempfile::tempdir().unwrap();
        // Only that it can be read: the amount is the machine's.
        assert!(SystemDisk.available(dir.path()).is_some());
    }

    #[test]
    fn a_folder_not_made_yet_is_read_at_its_nearest_parent() {
        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join("capsule").join("models");
        assert_eq!(
            SystemDisk.available(&models).is_some(),
            SystemDisk.available(dir.path()).is_some()
        );
        assert!(SystemDisk.available(&models).is_some());
        assert!(!models.exists(), "reading made the folder");
    }
}

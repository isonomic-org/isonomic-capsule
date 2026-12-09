// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Entry points for the fuzz targets, behind the `fuzzing` feature: the
//! crate's own unpacking, unchanged, for inputs no test thought of. Not
//! part of the API.

use std::path::Path;

/// Unpack a gzipped tar archive into the empty folder `dest`, as a
/// download is unpacked.
pub fn unpack_tar_gz(payload: &[u8], dest: &Path) -> Result<(), String> {
    crate::unpack::unpack_tar_gz(payload, dest)
}

/// Whether every symbolic link below `dest` leads inside it.
pub fn links_stay_inside(dest: &Path) -> Result<(), String> {
    crate::unpack::links_stay_inside(dest)
}

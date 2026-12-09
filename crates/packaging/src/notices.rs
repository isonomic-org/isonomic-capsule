// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The notice the app ships for the programs it redistributes.
//!
//! The database, the cache and the model server are bundled in the app
//! (the database and the cache as our own builds), and each one's licence
//! asks that its copyright notice and licence text come with every copy.
//! Each install keeps the licence text from its own archive or source tree
//! (`install::LICENSE`); this gathers them into one file beside the
//! installs, `NOTICES.txt`, which the app bundle carries.
//!
//! The engine is also built with the identity library, under the GNU GPL
//! version 3 or later, which asks the same of every copy: its copyright
//! notice and licence text are compiled in from the pinned checkout and
//! follow the programs in the notice.

use std::path::{Path, PathBuf};

use crate::install::{destination, LICENSE};
use crate::manifest::Manifest;

/// The notice's file name, in the manifest's output directory.
pub const NOTICE_FILE: &str = "NOTICES.txt";

const OPENING: &str = "Isonomic includes the following programs and libraries, each \
under its own licence. Each licence asks that its copyright notice and licence text \
come with every copy, so they are reproduced here in full.\n";

/// The identity library the engine is built with, at its pinned commit.
const IDENTITY: Library = Library {
    name: "Isonomic ID (the identity library)",
    license: "GPL-3.0-or-later",
    source: "https://github.com/isonomic-org/isonomic-account",
    commit: include_str!("../../../ID_REF"),
    notice: include_str!("../../../../isonomic-id/NOTICE"),
    text: include_str!("../../../../isonomic-id/LICENSE"),
};

/// A library compiled into the engine whose licence asks for its notice
/// and text to come with every copy.
struct Library {
    name: &'static str,
    license: &'static str,
    source: &'static str,
    commit: &'static str,
    notice: &'static str,
    text: &'static str,
}

impl Library {
    fn section(&self) -> String {
        format!(
            "\n{rule}\n{} ({})\nFrom {} at commit {}\n{rule}\n\n{}\n\n{}\n",
            self.name,
            self.license,
            self.source,
            self.commit.trim(),
            self.notice.trim_end(),
            self.text.trim_end(),
            rule = "=".repeat(72),
        )
    }
}

/// The notice for every installed program the manifest bundles, and the
/// names of installed programs with no licence text: a release build must
/// not go out with any (`fetch-sidecars` fails). A program installed for no
/// target is not in this build, and is not named.
pub fn notice(root: &Path, manifest: &Manifest) -> (String, Vec<String>) {
    let mut text = String::from(OPENING);
    let mut missing = Vec::new();
    for sidecar in &manifest.sidecars {
        if sidecar.is_deferred() || sidecar.is_draft() {
            continue;
        }
        let installed = sidecar
            .targets
            .keys()
            .any(|triple| destination(root, manifest, &sidecar.name, triple).is_dir());
        if !installed {
            continue;
        }
        let found = sidecar.targets.keys().find_map(|triple| {
            let dest = destination(root, manifest, &sidecar.name, triple);
            let licence = std::fs::read_to_string(dest.join(LICENSE)).ok()?;
            let url = sidecar.target(triple).map(|t| t.url).unwrap_or_default();
            Some((licence, url))
        });
        let Some((licence, url)) = found else {
            missing.push(sidecar.name.clone());
            continue;
        };
        text.push_str(&format!(
            "\n{rule}\n{} {} ({})\nFrom {url}\n{rule}\n\n{}\n",
            sidecar.name,
            sidecar.version,
            sidecar.license,
            licence.trim_end(),
            rule = "=".repeat(72),
        ));
    }
    text.push_str(&IDENTITY.section());
    (text, missing)
}

/// Write the notice beside the installs; where it went, and what is missing.
pub fn write_notice(root: &Path, manifest: &Manifest) -> std::io::Result<(PathBuf, Vec<String>)> {
    let (text, missing) = notice(root, manifest);
    let path = root.join(&manifest.out_dir).join(NOTICE_FILE);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, text)?;
    Ok((path, missing))
}

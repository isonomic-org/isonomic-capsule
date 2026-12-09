// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A program whose archive carries no licence text: the text is its own
//! pinned download. Archives are built in memory; no network. The
//! repository's own manifest is checked where the engine names its
//! programs (`bin/isonomic-capsule/tests/vector_bundled.rs`).

use std::collections::BTreeMap;

use serde_json::json;

use crate::install::{destination, install_one, sha256_hex, Downloader, InstallError, Outcome};
use crate::install::{LICENSE, STAMP};
use crate::manifest::Manifest;

const X86: &str = "x86_64-apple-darwin";
const ARM: &str = "aarch64-apple-darwin";
const LINUX: &str = "x86_64-unknown-linux-gnu";
const PROGRAM_URL: &str = "https://example.test/vector.tar.gz";
const LICENCE_URL: &str = "https://example.test/LICENSE";
const LICENCE: &[u8] = b"Licensed to you. Copyright the vector database's authors";

/// Each address answers with its own bytes; anything else is an error.
struct Site(BTreeMap<&'static str, Vec<u8>>);

impl Downloader for Site {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        self.0.get(url).cloned().ok_or(format!("GET {url} -> 404"))
    }
}

/// The release archive: the program and nothing else.
fn archive() -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    let body = b"#!/bin/sh\n";
    let mut header = tar::Header::new_gnu();
    header.set_size(body.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    tar.append_data(&mut header, "vector", body.as_slice())
        .unwrap();
    tar.into_inner().unwrap().finish().unwrap()
}

fn manifest(program_sha: &str, licence_sha: &str) -> Manifest {
    let target = json!({ "url": PROGRAM_URL, "sha256": program_sha,
        "archive": "tar.gz", "pathInArchive": "vector" });
    serde_json::from_value(json!({ "version": 1, "outDir": "sidecars", "sidecars": [{
        "name": "vector", "version": "1", "license": "Apache-2.0",
        "licenseUrl": LICENCE_URL, "licenseSha256": licence_sha,
        "targets": { ARM: target.clone(), X86: target.clone(), LINUX: target } }] }))
    .unwrap()
}

fn site(licence: &[u8]) -> Site {
    Site(BTreeMap::from([
        (PROGRAM_URL, archive()),
        (LICENCE_URL, licence.to_vec()),
    ]))
}

#[test]
fn a_licence_outside_the_archive_is_fetched_verified_and_in_the_notice() {
    let root = tempfile::tempdir().unwrap();
    let mut manifest = manifest(&sha256_hex(&archive()), &sha256_hex(LICENCE));
    manifest.validate(true).unwrap();
    let outcome = install_one(root.path(), &mut manifest, 0, LINUX, false, &site(LICENCE));
    assert_eq!(outcome.unwrap(), Outcome::Installed);
    let dest = destination(root.path(), &manifest, "vector", LINUX);
    assert!(dest.join("vector").is_file());
    assert_eq!(std::fs::read(dest.join(LICENSE)).unwrap(), LICENCE);

    let (notice, missing) = crate::notices::notice(root.path(), &manifest);
    assert!(missing.is_empty(), "{missing:?}");
    assert!(notice.contains("vector 1 (Apache-2.0)"), "{notice}");
    assert!(notice.contains("Copyright the vector database's authors"));

    // Current now: nothing is downloaded again.
    let nothing = Site(BTreeMap::new());
    let again = install_one(root.path(), &mut manifest, 0, LINUX, false, &nothing);
    assert_eq!(again.unwrap(), Outcome::AlreadyCurrent);
}

#[test]
fn a_licence_that_does_not_match_its_pin_is_refused_and_the_install_is_not_current() {
    let root = tempfile::tempdir().unwrap();
    let mut manifest = manifest(&sha256_hex(&archive()), &sha256_hex(LICENCE));
    let tampered = site(b"another text");
    let refused = install_one(root.path(), &mut manifest, 0, LINUX, false, &tampered).unwrap_err();
    assert!(
        matches!(&refused, InstallError::ChecksumMismatch { label, .. } if label.contains("licence")),
        "{refused}"
    );
    let dest = destination(root.path(), &manifest, "vector", LINUX);
    assert!(!dest.join(LICENSE).exists());
    assert!(!dest.join(STAMP).exists(), "no stamp, so never current");

    // A licence that cannot be downloaded stops the install as well.
    let gone = Site(BTreeMap::from([(PROGRAM_URL, archive())]));
    let failed = install_one(root.path(), &mut manifest, 0, LINUX, false, &gone).unwrap_err();
    assert!(matches!(failed, InstallError::Download(_)), "{failed}");

    // The right text installs it.
    let outcome = install_one(root.path(), &mut manifest, 0, LINUX, false, &site(LICENCE));
    assert_eq!(outcome.unwrap(), Outcome::Installed);
    assert!(dest.join(LICENSE).is_file());
}

#[test]
fn an_install_whose_licence_went_missing_is_done_again() {
    let root = tempfile::tempdir().unwrap();
    let mut manifest = manifest(&sha256_hex(&archive()), &sha256_hex(LICENCE));
    install_one(root.path(), &mut manifest, 0, LINUX, false, &site(LICENCE)).unwrap();
    let dest = destination(root.path(), &manifest, "vector", LINUX);
    std::fs::remove_file(dest.join(LICENSE)).unwrap();
    assert_eq!(crate::notices::notice(root.path(), &manifest).1, ["vector"]);
    let again = install_one(root.path(), &mut manifest, 0, LINUX, false, &site(LICENCE));
    assert_eq!(again.unwrap(), Outcome::Installed);
    assert!(dest.join(LICENSE).is_file());
}

#[test]
fn a_licence_download_must_be_https_and_pinned() {
    let sha = sha256_hex(LICENCE);
    let check = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut value = serde_json::to_value(manifest(&sha, &sha)).unwrap();
        edit(&mut value["sidecars"][0]);
        let manifest: Manifest = serde_json::from_value(value).unwrap();
        manifest.validate(true).map_err(|e| e.to_string())
    };
    assert!(check(&|_| {}).is_ok());
    let plain = check(&|s| s["licenseUrl"] = json!("http://example.test/LICENSE"));
    assert!(plain.unwrap_err().contains("licenseUrl must be https://"));
    let unpinned = check(&|s| {
        s.as_object_mut().unwrap().remove("licenseSha256");
    });
    assert!(unpinned.unwrap_err().contains("go together"));
    let short = check(&|s| s["licenseSha256"] = json!("abc"));
    assert!(short.unwrap_err().contains("64 lowercase hex"));
    let alone = check(&|s| {
        s.as_object_mut().unwrap().remove("licenseUrl");
    });
    assert!(alone.unwrap_err().contains("go together"));
}

#[test]
fn a_changed_licence_pin_installs_again_with_the_new_text() {
    let root = tempfile::tempdir().unwrap();
    let program = sha256_hex(&archive());
    let mut old = manifest(&program, &sha256_hex(LICENCE));
    install_one(root.path(), &mut old, 0, LINUX, false, &site(LICENCE)).unwrap();
    let dest = destination(root.path(), &old, "vector", LINUX);

    // The same program pin, a new licence pin: not current any more.
    const NEWER: &[u8] = b"Licensed to you, on newer terms.";
    let mut new = manifest(&program, &sha256_hex(NEWER));
    let stale = install_one(root.path(), &mut new, 0, LINUX, false, &site(LICENCE)).unwrap_err();
    assert!(
        matches!(&stale, InstallError::ChecksumMismatch { label, .. } if label.contains("licence")),
        "the old text is not accepted for the new pin: {stale}"
    );
    assert!(!dest.join(STAMP).exists(), "no stamp, so never current");
    let outcome = install_one(root.path(), &mut new, 0, LINUX, false, &site(NEWER));
    assert_eq!(outcome.unwrap(), Outcome::Installed);
    assert_eq!(std::fs::read(dest.join(LICENSE)).unwrap(), NEWER);
    let (notice, _) = crate::notices::notice(root.path(), &new);
    assert!(notice.contains("on newer terms"), "{notice}");

    // Current under the new pin, and stale again under the old one.
    let nothing = Site(BTreeMap::new());
    let again = install_one(root.path(), &mut new, 0, LINUX, false, &nothing);
    assert_eq!(again.unwrap(), Outcome::AlreadyCurrent);
    let back = install_one(root.path(), &mut old, 0, LINUX, false, &site(LICENCE));
    assert_eq!(back.unwrap(), Outcome::Installed);
    assert_eq!(std::fs::read(dest.join(LICENSE)).unwrap(), LICENCE);
}

#[test]
fn the_notice_carries_the_identity_library_in_full() {
    let root = tempfile::tempdir().unwrap();
    // Nothing installed: the programs are left out, the library never is.
    let sha = sha256_hex(LICENCE);
    let (notice, missing) = crate::notices::notice(root.path(), &manifest(&sha, &sha));
    assert!(missing.is_empty());
    assert!(notice.contains("Isonomic ID (the identity library) (GPL-3.0-or-later)"));
    assert!(notice.contains("Copyright 2026 Anud Inc."));
    assert!(notice.contains("GNU GENERAL PUBLIC LICENSE"));
    assert!(notice.contains("Version 3, 29 June 2007"));
    // The whole text, to its last section.
    assert!(notice.contains("END OF TERMS AND CONDITIONS"));
    let commit = include_str!("../../../ID_REF").trim();
    assert!(notice.contains(&format!("at commit {commit}")), "{commit}");
}

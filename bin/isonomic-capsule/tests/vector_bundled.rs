// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The repository's manifest bundles the program the engine runs as its
//! vector database: pinned for both Macs and Linux, not deferred, under the
//! name and program the engine looks for, with its licence text pinned too.

use std::path::Path;

use packaging::Manifest;
use supervisor::vector;

#[test]
fn the_vector_database_is_bundled_for_both_macs_and_linux() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sidecars.json");
    let manifest = Manifest::read(&path).unwrap();
    manifest.validate(true).unwrap();
    let bundled = manifest
        .sidecars
        .iter()
        .find(|sidecar| sidecar.name == vector::SIDECAR)
        .expect("the vector database's entry");
    assert_eq!(bundled.version, "1.20.1");
    assert!(!bundled.is_deferred() && !bundled.is_draft());
    assert!(bundled.names_a_licence());
    assert_eq!(bundled.license_sha256.as_deref().map(str::len), Some(64));
    for triple in [
        "aarch64-apple-darwin",
        "x86_64-apple-darwin",
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
    ] {
        let target = bundled.target(triple).expect(triple);
        assert_eq!(target.sha256.len(), 64, "{triple} is pinned");
        assert!(target.url.contains("/v1.20.1/"), "{}", target.url);
        assert_eq!(bundled.program(&target), vector::PROGRAM);
    }
}

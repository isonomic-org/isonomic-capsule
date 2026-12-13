// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Every manifest rule, each broken once.

use serde_json::json;

use super::*;

fn target(sha: &str) -> Value {
    json!({ "url": "https://example.test/a.tar.gz", "sha256": sha, "archive": "tar.gz", "pathInArchive": "a" })
}

const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn base() -> Value {
    json!({
        "$note": "kept on rewrite",
        "version": 1,
        "outDir": "sidecars",
        "sidecars": [{
            "name": "postgres",
            "version": "18.4.0",
            "license": "PostgreSQL",
            "install": "directory",
            "binaryInDir": "bin/postgres",
            "keepInBin": ["postgres", "initdb"],
            "targets": { "aarch64-apple-darwin": target(SHA), "x86_64-apple-darwin": target(SHA) }
        }]
    })
}

fn check(edit: impl FnOnce(&mut Value), require_hashes: bool) -> Result<(), String> {
    let mut value = base();
    edit(&mut value);
    let manifest: Manifest = serde_json::from_value(value).map_err(|e| e.to_string())?;
    manifest.validate(require_hashes).map_err(|e| e.to_string())
}

fn rejects(edit: impl FnOnce(&mut Value), needle: &str) {
    let error = check(edit, true).expect_err("should be rejected");
    assert!(error.contains(needle), "expected {needle:?} in {error:?}");
}

#[test]
fn a_complete_manifest_passes_and_survives_a_rewrite() {
    check(|_| {}, true).unwrap();
    let manifest: Manifest = serde_json::from_value(base()).unwrap();
    let rewritten: Value =
        serde_json::from_str(&serde_json::to_string(&manifest).unwrap()).unwrap();
    assert_eq!(rewritten, base());
}

#[test]
fn structural_rules() {
    rejects(|m| m["version"] = json!(2), "unsupported manifest version");
    rejects(|m| m["outDir"] = json!(""), "outDir");
    rejects(
        |m| m["sidecars"][0]["name"] = json!("Post_gres"),
        "kebab-case",
    );
    rejects(
        |m| {
            let copy = m["sidecars"][0].clone();
            m["sidecars"].as_array_mut().unwrap().push(copy);
        },
        "duplicate sidecar",
    );
    rejects(
        |m| m["sidecars"][0]["version"] = json!(""),
        "version is required",
    );
    rejects(
        |m| m["sidecars"][0]["license"] = json!(""),
        "license is required",
    );
    rejects(
        |m| m["sidecars"][0]["install"] = json!("folder"),
        "install must be",
    );
    rejects(
        |m| {
            m["sidecars"][0]
                .as_object_mut()
                .unwrap()
                .remove("binaryInDir");
        },
        "binaryInDir is required",
    );
    rejects(
        |m| {
            m["sidecars"][0].as_object_mut().unwrap().remove("install");
        },
        "binaryInDir only applies",
    );
    // A tree may be built from source: the build leaves the installed tree.
    check(
        |m| m["sidecars"][0]["build"] = json!({ "command": "make", "producesPath": "x" }),
        true,
    )
    .unwrap();
    // One target's own build, in place of the sidecar's.
    rejects(
        |m| {
            m["sidecars"][0]["targets"]["x86_64-apple-darwin"]["build"] =
                json!({ "command": "make" })
        },
        "producesPath is required",
    );
    rejects(
        |m| m["minimumMacos"] = json!("thirteen"),
        "minimumMacos must be a macOS version",
    );
    check(|m| m["minimumMacos"] = json!("13.3"), true).unwrap();
}

#[test]
fn target_rules() {
    rejects(
        |m| {
            m["sidecars"][0]["targets"]
                .as_object_mut()
                .unwrap()
                .remove("x86_64-apple-darwin");
        },
        "the macOS build is universal",
    );
    rejects(
        |m| m["sidecars"][0]["targets"]["universal-apple-darwin"] = target(SHA),
        "do not declare",
    );
    rejects(
        |m| m["sidecars"][0]["targets"]["x86_64-apple-darwin"]["url"] = json!("http://x"),
        "must be https://",
    );
    rejects(
        |m| m["sidecars"][0]["targets"]["x86_64-apple-darwin"]["archive"] = json!("rar"),
        "archive must be one of",
    );
    rejects(
        |m| m["sidecars"][0]["targets"]["x86_64-apple-darwin"]["archive"] = json!("none"),
        "bare download",
    );
    rejects(
        |m| {
            m["sidecars"][0]["targets"]["x86_64-apple-darwin"]
                .as_object_mut()
                .unwrap()
                .remove("pathInArchive");
        },
        "pathInArchive is required",
    );
    rejects(
        |m| m["sidecars"][0]["targets"]["x86_64-apple-darwin"]["sha256"] = json!("ABC"),
        "64 lowercase hex",
    );
}

#[test]
fn a_missing_hash_fails_closed_unless_draft_or_recording() {
    let unpin =
        |m: &mut Value| m["sidecars"][0]["targets"]["x86_64-apple-darwin"]["sha256"] = json!("");
    rejects(unpin, "sha256 is empty");
    check(unpin, false).unwrap(); // recording mode
    check(
        |m| {
            unpin(m);
            m["sidecars"][0]["draft"] = json!(true);
        },
        true,
    )
    .unwrap();
}

#[test]
fn pinning_fills_a_target_and_reports_completeness() {
    let mut value = base();
    value["sidecars"][0]["targets"]["x86_64-apple-darwin"]["sha256"] = json!("");
    let mut manifest: Manifest = serde_json::from_value(value).unwrap();
    let sidecar = &mut manifest.sidecars[0];
    assert!(!sidecar.fully_pinned());
    sidecar.pin("x86_64-apple-darwin", SHA);
    assert!(sidecar.fully_pinned());
    assert_eq!(sidecar.target("x86_64-apple-darwin").unwrap().sha256, SHA);
}

#[test]
fn every_path_stays_inside_its_folder() {
    let inside = "must be a relative path inside its folder";
    let nul = ["a", "b"].join("\0");
    let bad_paths = [
        "/abs",
        "../up",
        "a/../../b",
        "a//b",
        "./a",
        "a/./b",
        "a\\b",
        &nul,
        "",
    ];
    for bad in bad_paths {
        let bad = json!(bad);
        if bad != json!("") {
            rejects(|m| m["outDir"] = bad.clone(), inside);
        }
        rejects(
            |m| m["sidecars"][0]["binaryInDir"] = bad.clone(),
            "binaryInDir",
        );
        rejects(
            |m| m["sidecars"][0]["keepInBin"] = json!([bad.clone()]),
            "keepInBin",
        );
        rejects(
            |m| m["sidecars"][0]["licenseFiles"] = json!([bad.clone()]),
            "licenseFiles",
        );
        rejects(
            |m| m["sidecars"][0]["targets"]["x86_64-apple-darwin"]["pathInArchive"] = bad.clone(),
            "pathInArchive",
        );
    }
    for bad in ["/abs", "../up", "a/../../b", &nul] {
        rejects(
            |m| {
                m["sidecars"][0]["build"] = json!({ "command": "make", "producesPath": bad });
            },
            inside,
        );
        rejects(
            |m| {
                m["sidecars"][0]["targets"]["x86_64-apple-darwin"]["build"] =
                    json!({ "command": "make", "producesPath": bad });
            },
            inside,
        );
    }
    rejects(
        |m| m["sidecars"][0]["keepInBin"] = json!(["sub/postgres"]),
        "entries are names in bin/",
    );
    // Nested names are fine where a path is meant.
    check(
        |m| m["sidecars"][0]["licenseFiles"] = json!(["share/doc/COPYRIGHT"]),
        true,
    )
    .unwrap();
}

#[test]
fn the_pinned_manifest_passes_its_path_rules() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sidecars.json");
    Manifest::read(&root).unwrap().validate(true).unwrap();
}

/// Every bundled service is declared for both Linux targets the engine
/// resolves at run time, and no Linux build takes the Mac's flags.
#[test]
fn the_pinned_manifest_covers_linux_without_apple_flags() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sidecars.json");
    let manifest = Manifest::read(&root).unwrap();
    let bundled = manifest
        .sidecars
        .iter()
        .filter(|s| !s.is_deferred() && !s.is_draft());
    for sidecar in bundled {
        for triple in ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"] {
            let name = &sidecar.name;
            let target = sidecar
                .target(triple)
                .unwrap_or_else(|| panic!("{name}: no {triple} target"));
            let Some(build) = sidecar.build_for(&target) else {
                continue;
            };
            let recipe = build.to_string();
            for apple in ["-arch", "macosx", "MACOSX_DEPLOYMENT_TARGET", "clang"] {
                assert!(
                    !recipe.contains(apple),
                    "{name}[{triple}] builds with {apple}"
                );
            }
        }
    }
}

#[test]
fn a_target_is_one_plain_name() {
    for bad in [
        "x/../../../../somewhere",
        "..",
        ".",
        "a b",
        "a\\b",
        "..-apple-darwin",
        "x86_64/apple",
        "",
    ] {
        rejects(
            |m| m["sidecars"][0]["targets"][bad] = target(SHA),
            "one plain name",
        );
    }
    for good in [
        "x86_64-unknown-linux-gnu",
        "aarch64-apple-darwin",
        "armv7-unknown-linux-gnueabihf",
    ] {
        assert!(check_triple(good).is_ok(), "{good}");
    }
}

#[test]
fn a_build_output_is_checked_with_its_architecture_filled_in() {
    let built = |m: &mut Value| {
        let build = json!({ "command": "make", "producesPath": "{arch}/out" });
        m["sidecars"][0]["targets"]["aarch64-apple-darwin"]["build"] = build.clone();
        m["sidecars"][0]["targets"]["x86_64-apple-darwin"]["build"] = build;
    };
    check(built, true).unwrap();
    // An architecture that is `..` would put the output outside: refused,
    // here as a target that is not one plain name.
    rejects(
        |m| {
            built(m);
            let build = json!({ "command": "make", "producesPath": "{arch}/out" });
            m["sidecars"][0]["targets"]["..-apple-darwin"] = target(SHA);
            m["sidecars"][0]["targets"]["..-apple-darwin"]["build"] = build;
        },
        "one plain name",
    );
}

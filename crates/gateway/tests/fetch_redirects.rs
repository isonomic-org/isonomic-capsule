// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A model file's fetch through a catalogue address that sends it on:
//! a few hops are followed, too many are not, nor a hop to an address
//! in the clear or one with a user name or password; and a file larger
//! than the catalogue says is refused wherever it is sent on to. Against
//! a scripted loopback server; nothing goes past this computer.

use std::sync::Arc;

use gateway::fetch::{fetch, part_path, FetchError, Stall};
use gateway::redirects::{download_client, Refused, MAX_REDIRECTS};
use isonomic_model_library::ModelSpec;
use sha2::{Digest, Sha256};
use test_support::provider::{Answer, ScriptedProvider};

const BODY: &str = "a model file of a few bytes, as the catalogue lists it";

fn spec(server: &ScriptedProvider, path: &str) -> ModelSpec {
    ModelSpec {
        file_name: "model.gguf".into(),
        url: format!("http://127.0.0.1:{}{path}", server.port()),
        sha256_hex: Sha256::digest(BODY)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
        size_bytes: BODY.len() as u64,
    }
}

/// A stall wait that never ends: every transfer here is short.
fn never() -> Stall {
    Arc::new(|| Box::pin(std::future::pending()))
}

/// A server whose `/hop/<n>` sends the download on to `/hop/<n-1>`, and
/// whose `/hop/0` is the file.
fn server(hops: usize) -> ScriptedProvider {
    let server = ScriptedProvider::start();
    let base = format!("http://127.0.0.1:{}", server.port());
    for n in 1..=hops {
        let next = format!("{base}/hop/{}", n - 1);
        server.script(&format!("/hop/{n}"), &[Answer::Redirect(302, next)]);
    }
    server.route("/hop/0", 200, BODY);
    server
}

async fn run(server: &ScriptedProvider, path: &str) -> (tempfile::TempDir, Result<(), FetchError>) {
    let dir = tempfile::tempdir().unwrap();
    let spec = spec(server, path);
    let mut progress = |_: u64, _: Option<u64>| {};
    let result = fetch(
        &download_client(),
        &spec,
        dir.path(),
        &never(),
        &mut progress,
    )
    .await;
    (dir, result.map(|_| ()))
}

fn nothing_written(dir: &tempfile::TempDir) {
    let entries = std::fs::read_dir(dir.path()).unwrap().count();
    assert_eq!(entries, 0, "a refused download left a file");
}

#[tokio::test]
async fn a_few_hops_are_followed_to_the_file() {
    let server = server(MAX_REDIRECTS);
    let (dir, result) = run(&server, &format!("/hop/{MAX_REDIRECTS}")).await;
    result.unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("model.gguf")).unwrap(),
        BODY
    );
    assert_eq!(server.requests(), MAX_REDIRECTS + 1);
}

#[tokio::test]
async fn too_many_hops_are_refused() {
    let hops = MAX_REDIRECTS + 1;
    let server = server(hops);
    let (dir, result) = run(&server, &format!("/hop/{hops}")).await;
    let error = result.unwrap_err();
    assert!(
        matches!(error, FetchError::Redirect(Refused::TooMany)),
        "{error}"
    );
    nothing_written(&dir);
    // The last hop was never asked for.
    assert_eq!(server.requests(), hops);
    assert!(server.seen("GET /hop/0").is_empty());
}

#[tokio::test]
async fn a_hop_in_the_clear_or_with_credentials_is_refused() {
    let server = server(0);
    let port = server.port();
    let cases = [
        // Away from this computer, unencrypted.
        (
            "/away",
            "http://192.0.2.1/model.gguf".to_string(),
            Refused::Unencrypted,
        ),
        (
            "/credentials",
            format!("http://user:secret@127.0.0.1:{port}/hop/0"),
            Refused::Credentials,
        ),
        (
            "/user",
            format!("http://user@127.0.0.1:{port}/hop/0"),
            Refused::Credentials,
        ),
    ];
    for (path, location, refused) in cases {
        server.script(path, &[Answer::Redirect(301, location)]);
        let (dir, result) = run(&server, path).await;
        let error = result.unwrap_err();
        assert!(
            matches!(&error, FetchError::Redirect(r) if *r == refused),
            "{path}: {error}"
        );
        assert!(error.to_string().contains("nothing was downloaded"));
        nothing_written(&dir);
    }
    assert!(
        server.seen("GET /hop/0").is_empty(),
        "a refused hop was followed"
    );
}

#[tokio::test]
async fn a_file_larger_than_listed_is_refused_after_a_hop() {
    let server = server(0);
    let longer = format!("{BODY} and then some more");
    server.route("/longer", 200, &longer);
    let next = format!("http://127.0.0.1:{}/longer", server.port());
    server.script("/start", &[Answer::Redirect(302, next)]);
    let (dir, result) = run(&server, "/start").await;
    let error = result.unwrap_err();
    assert!(
        matches!(error, FetchError::Offered { offered, expected }
            if offered == longer.len() as u64 && expected == BODY.len() as u64),
        "{error}"
    );
    nothing_written(&dir);

    // Sent with no length announced, it is cut off where it goes past.
    server.script("/longer", &[Answer::Cut(longer.clone())]);
    let (dir, result) = run(&server, "/start").await;
    let error = result.unwrap_err();
    assert!(matches!(error, FetchError::Size { .. }), "{error}");
    let spec = spec(&server, "/start");
    assert!(!part_path(dir.path(), &spec).exists());
    assert!(!dir.path().join("model.gguf").exists());
}

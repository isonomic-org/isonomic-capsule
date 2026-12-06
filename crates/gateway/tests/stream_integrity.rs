// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `models.stream` over a real socket: a reply the model server did not
//! finish ends with `stop: error`, never `end`. Against a scripted model
//! server and a stand-in worker program.

mod support;

use isonomic_proto::models::StopReason;
use isonomic_proto::ErrorCode;
use support::{hello, shell};
use test_support::model_server::{ScriptedModelServer, HELLO, WORLD_AND_FINISH};

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_with_no_finish_reason_ends_in_an_error_not_an_end() {
    let dir = tempfile::tempdir().unwrap();
    // The server writes the start of a reply and closes the connection.
    let server = ScriptedModelServer::start(&[HELLO]);
    let shell = shell(dir.path(), server.port()).await;

    let mut stream = shell.models().stream(hello()).await.unwrap();
    let (mut text, mut stops, mut failure) = (String::new(), Vec::new(), None);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.unwrap();
        text.push_str(&chunk.text);
        stops.extend(chunk.stop);
        failure = failure.or(chunk.error);
    }
    assert_eq!(text, "Hello");
    assert_eq!(
        stops,
        [StopReason::Error],
        "a cut-off reply ended as complete"
    );
    let failure = failure.expect("the last chunk says why");
    assert_eq!(failure.code, ErrorCode::ModelUnavailable);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_reply_still_ends_with_end() {
    let dir = tempfile::tempdir().unwrap();
    let whole = format!("{HELLO}{WORLD_AND_FINISH}");
    let server = ScriptedModelServer::start(&[&whole]);
    let shell = shell(dir.path(), server.port()).await;

    let mut stream = shell.models().stream(hello()).await.unwrap();
    let (mut text, mut stops) = (String::new(), Vec::new());
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.unwrap();
        text.push_str(&chunk.text);
        stops.extend(chunk.stop);
    }
    assert_eq!(text, "Hello world");
    assert_eq!(stops, [StopReason::End]);
}

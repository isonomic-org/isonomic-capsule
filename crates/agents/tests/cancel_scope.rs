// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `sessions.cancel` reaches only the caller's own sessions. Another app's
//! session, or one that does not exist, answers not found, and the stop
//! the model server shares between every session is not set off.

mod support;

use isonomic_client::ClientError;
use isonomic_proto::agents::SessionId;
use isonomic_proto::ErrorCode;
use support::*;

fn not_found(result: Result<(), ClientError>) {
    match result {
        Err(ClientError::Engine(e)) => assert_eq!(e.code, ErrorCode::NotFound, "{e:?}"),
        other => panic!("expected not found, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_callers_own_session_can_be_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    // Nothing is sent, so no model server is asked: the port is unused.
    let (shell, _host, gateway) = engine_and_gateway(dir.path(), 9, None).await;
    let chat = shell.scoped(shell.grant(chat_manifest()).await.unwrap());
    let other = isonomic_proto::Manifest {
        id: "com.isonomic.notes".into(),
        name: "Notes".into(),
        ..chat_manifest()
    };
    let notes = shell.scoped(shell.grant(other).await.unwrap());
    let stops = gateway.stops();
    let before = *stops.borrow();

    let session = chat.agents().create("chat").await.unwrap();
    not_found(notes.agents().cancel(&session).await);
    not_found(notes.agents().cancel(&SessionId::from("made-up")).await);
    not_found(chat.agents().cancel(&SessionId::from("made-up")).await);
    assert_eq!(*stops.borrow(), before, "no reply was told to stop");

    // The owner's cancel goes through; with no turn open it stops nothing.
    chat.agents().cancel(&session).await.unwrap();
    assert_eq!(*stops.borrow(), before);
}

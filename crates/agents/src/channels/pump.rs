// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The delivery pump: hands every pending delivery to the host, in channel
//! and `seq` order, whenever something is posted.

use std::sync::{Arc, Weak};

use harness_host::{HostError, Input};
use tokio::sync::Notify;

use super::store::Owed;
use super::types::{content, DeliveryState};
use super::{caller, Inner};

/// Run until the channels are dropped.
pub(crate) async fn run(inner: Weak<Inner>, kick: Arc<Notify>) {
    loop {
        kick.notified().await;
        let Some(inner) = inner.upgrade() else {
            return;
        };
        pass(&inner).await;
    }
}

/// Whether a refusal is for good. A store or model failure outside a turn
/// may pass: the delivery waits for the next post or start.
fn final_refusal(e: &HostError) -> bool {
    !matches!(e, HostError::Store(_) | HostError::Model(_))
}

fn reason(e: &HostError) -> String {
    match e {
        HostError::NotFound | HostError::Unauthorized => "the session is not reachable".into(),
        HostError::SessionFailed => "the session failed and takes no more input".into(),
        other => format!("the host refused it: {other:?}"),
    }
}

async fn pass(inner: &Inner) {
    let owed = match inner.store.owed(&["pending"]) {
        Ok(owed) => owed,
        Err(e) => {
            capsule_core::log::line(&format!("channels: deliveries unread: {e}"));
            return;
        }
    };
    for Owed {
        message,
        session,
        owner,
    } in owed
    {
        let input = Input {
            content: content(&message),
            client_ref: Some(format!("{}/{}", message.channel, message.seq)),
        };
        let sent = inner.host.send(&caller(&owner), &session, input);
        match sent.await {
            // Queued behind a running turn, or a turn opened on it. The
            // relay marks it delivered once its `user` event is logged,
            // which may already have happened; delivered stays delivered.
            Ok(_) => inner.set_state(&message, &session, DeliveryState::Handed),
            Err(e) if final_refusal(&e) => {
                inner.set_state(&message, &session, DeliveryState::Failed(reason(&e)));
            }
            Err(e) => {
                // Keep each session's order: stop here, retry later.
                capsule_core::log::line(&format!(
                    "channels: {} message {} to {session} waits: {e:?}",
                    message.channel, message.seq
                ));
                return;
            }
        }
    }
}

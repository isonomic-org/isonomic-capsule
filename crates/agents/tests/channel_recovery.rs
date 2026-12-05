// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Channels across an engine that stops without warning: a message the
//! host only held in memory is handed again and answered once, and a
//! restart after that posts nothing twice.

mod channels_support;

use std::sync::Arc;

use agents::channels::{Author, ChannelUpdate, DeliveryState};
use channels_support::{rig, NumberedModel};
use harness_host::{AppKind, Caller, Input};

const CHAT: &str = "com.isonomic.chat";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn a_message_held_only_in_memory_is_delivered_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("registry.db");

    // First run: the session is busy, so the message waits in the host's
    // inbox; the engine stops before the turn ends.
    let first = runtime();
    let (session, channel) = first.block_on(async {
        let model = Arc::new(NumberedModel::default());
        let mut rig = rig(&db, Arc::clone(&model)).await;
        let session = rig.session(Some(CHAT)).await;
        let channel = rig.channels.create(CHAT, "Kept").unwrap().id;
        rig.channels.join(None, &channel, &session).await.unwrap();
        let _held = model.hold();
        let direct = Input {
            content: vec![harness_core::Block::text("A direct question.")],
            client_ref: None,
        };
        let who = Caller::app(CHAT, AppKind::FirstParty);
        rig.host().send(&who, &session, direct).await.unwrap();
        rig.channels.post(None, &channel, "Remember me.").unwrap();
        loop {
            if let ChannelUpdate::Delivery(d) = rig.next().await {
                assert_eq!(d.state, DeliveryState::Handed);
                break;
            }
        }
        std::mem::forget(rig);
        (session, channel)
    });
    first.shutdown_background();

    // Second run: the host seals the open turn, the inbox is gone, and the
    // channels hand the message again.
    let second = runtime();
    second.block_on(async {
        let mut rig = rig(&db, Arc::new(NumberedModel::default())).await;
        let answer = rig.message(|m| m.author != Author::Person).await;
        assert_eq!(answer.reply_to, Some(1));
        let header = format!("[channel {channel} message 1 ");
        let inputs = rig.inputs(&session).await;
        let copies = inputs.iter().filter(|t| t.starts_with(&header)).count();
        assert_eq!(copies, 1, "{inputs:?}");
        let state = &rig.channels.deliveries(None, &channel, 1).unwrap()[0].state;
        assert_eq!(state, &DeliveryState::Delivered);
        std::mem::forget(rig);
    });
    second.shutdown_background();

    // Third run: nothing is owed and the answer is not posted again; a new
    // message is answered as usual.
    let third = runtime();
    third.block_on(async {
        let mut rig = rig(&db, Arc::new(NumberedModel::default())).await;
        rig.channels.post(None, &channel, "Still there?").unwrap();
        let answer = rig.message(|m| m.author != Author::Person).await;
        assert_eq!((answer.seq, answer.reply_to), (4, Some(3)));
        let all = rig.channels.read(None, &channel, 0, 10).unwrap();
        assert_eq!(all.len(), 4, "{all:?}");
        let header = format!("[channel {channel} message 1 ");
        let inputs = rig.inputs(&session).await;
        assert_eq!(inputs.iter().filter(|t| t.starts_with(&header)).count(), 1);
    });
}

// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Agent channels over the real harness host and the engine's SQLite log:
//! a message wakes an idle agent, waits behind a running turn, comes back
//! as an answer, goes between agents within the hop limit, and stays in
//! its owner's reach.

mod channels_support;

use std::sync::Arc;

use agents::channels::{Author, ChannelError, ChannelUpdate, DeliveryState, MAX_HOPS};
use channels_support::{rig, NumberedModel};
use harness_host::{Caller, Input};

const CHAT: &str = "com.isonomic.chat";

fn chat() -> Caller {
    Caller::app(CHAT, harness_host::AppKind::FirstParty)
}

#[tokio::test]
async fn a_message_wakes_an_idle_agent_and_its_answer_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(NumberedModel::default());
    let mut rig = rig(&dir.path().join("registry.db"), model).await;
    let session = rig.session(Some(CHAT)).await;
    let channel = rig.channels.create(CHAT, "Trip").unwrap().id;
    rig.channels.join(None, &channel, &session).await.unwrap();

    let posted = rig
        .channels
        .post(None, &channel, "Plan one day in Lisbon.")
        .unwrap();
    assert_eq!((posted.seq, posted.hops), (1, 0));
    // Persist, then publish: the first thing anyone hears is the message.
    assert_eq!(rig.next().await, ChannelUpdate::Message(posted.clone()));

    let answer = rig.message(|m| m.author != Author::Person).await;
    assert_eq!(answer.author, Author::Session(session.clone()));
    assert_eq!((answer.seq, answer.hops, answer.reply_to), (2, 1, Some(1)));
    assert_eq!(answer.text, "reply 1");
    assert_eq!(answer.at, 1_800_000_000, "the injected clock");

    let inputs = rig.inputs(&session).await;
    assert_eq!(
        inputs,
        [format!(
            "[channel {channel} message 1 from the person]\nPlan one day in Lisbon."
        )]
    );
    let delivered = rig.channels.deliveries(None, &channel, 1).unwrap();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].state, DeliveryState::Delivered);
    // The person is the only other party: an answer is owed to no session.
    assert!(rig
        .channels
        .deliveries(None, &channel, 2)
        .unwrap()
        .is_empty());
    let all = rig.channels.read(None, &channel, 0, 10).unwrap();
    assert_eq!(all, [posted, answer]);
}

#[tokio::test]
async fn a_message_to_a_running_agent_waits_for_its_turn() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(NumberedModel::default());
    let mut rig = rig(&dir.path().join("registry.db"), Arc::clone(&model)).await;
    let session = rig.session(Some(CHAT)).await;
    let channel = rig.channels.create(CHAT, "Busy").unwrap().id;
    rig.channels.join(None, &channel, &session).await.unwrap();

    // The person talks to the session directly; its reply is held.
    let gate = model.hold();
    let direct = Input {
        content: vec![harness_core::Block::text("A direct question.")],
        client_ref: None,
    };
    let accepted = rig.host().send(&chat(), &session, direct).await.unwrap();
    assert!(!accepted.queued);

    rig.channels
        .post(None, &channel, "From the channel.")
        .unwrap();
    loop {
        if let ChannelUpdate::Delivery(d) = rig.next().await {
            assert_eq!(d.state, DeliveryState::Handed, "queued, not yet in the log");
            break;
        }
    }
    assert_eq!(rig.inputs(&session).await, ["A direct question."]);

    gate.notify_one();
    let answer = rig.message(|m| m.author != Author::Person).await;
    // The direct turn's reply stays in the session; the channel's turn
    // answers the channel.
    assert_eq!(answer.text, "reply 2");
    assert_eq!(answer.reply_to, Some(1));
    let inputs = rig.inputs(&session).await;
    assert_eq!(inputs.len(), 2);
    assert!(inputs[1].starts_with(&format!("[channel {channel} message 1 ")));
    assert_eq!(rig.channels.read(None, &channel, 0, 10).unwrap().len(), 2);
}

#[tokio::test]
async fn agents_answer_each_other_until_the_hop_limit() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(NumberedModel::default());
    let mut rig = rig(&dir.path().join("registry.db"), model).await;
    let (a, b) = (rig.session(Some(CHAT)).await, rig.session(Some(CHAT)).await);
    let channel = rig.channels.create(CHAT, "Pair").unwrap().id;
    rig.channels.join(None, &channel, &a).await.unwrap();
    rig.channels.join(None, &channel, &b).await.unwrap();

    rig.channels
        .post(None, &channel, "Agree on a plan.")
        .unwrap();
    let last = rig.message(|m| m.hops == MAX_HOPS).await;
    assert!(rig
        .channels
        .deliveries(None, &channel, last.seq)
        .unwrap()
        .is_empty());

    let all = rig.channels.read(None, &channel, 0, 100).unwrap();
    assert!(all.iter().all(|m| m.hops <= MAX_HOPS), "{all:?}");
    for agent in [&a, &b] {
        assert!(all
            .iter()
            .any(|m| m.author == Author::Session(agent.clone())));
    }
    // Every agent message below the limit went to the other agent only.
    for m in all.iter().filter(|m| m.hops < MAX_HOPS) {
        let to: Vec<_> = rig.channels.deliveries(None, &channel, m.seq).unwrap();
        let expected = match &m.author {
            Author::Person => 2,
            Author::Session(from) => {
                assert!(to.iter().all(|d| &d.session != from));
                1
            }
        };
        assert_eq!(to.len(), expected, "message {}", m.seq);
    }
}

#[tokio::test]
async fn a_channel_stays_in_its_owners_reach() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(NumberedModel::default());
    let rig = rig(&dir.path().join("registry.db"), model).await;
    let channels = &rig.channels;
    let theirs = channels.create(CHAT, "Chat's").unwrap().id;
    let other = Some("com.isonomic.notes");
    assert_eq!(
        channels.post(other, &theirs, "x"),
        Err(ChannelError::NotFound)
    );
    assert_eq!(
        channels.read(other, &theirs, 0, 9),
        Err(ChannelError::NotFound)
    );
    // The shell reaches every channel.
    assert!(channels.read(None, &theirs, 0, 9).is_ok());

    // An app's channel takes only that app's sessions.
    let shells = rig.session(None).await;
    let chats = rig.session(Some(CHAT)).await;
    let refused = channels.join(Some(CHAT), &theirs, &shells).await;
    assert_eq!(refused, Err(ChannelError::NotFound));
    channels.join(Some(CHAT), &theirs, &chats).await.unwrap();
    assert_eq!(
        channels.members(None, &theirs).unwrap(),
        std::slice::from_ref(&chats)
    );

    let long = "x".repeat(agents::channels::MAX_TEXT + 1);
    assert!(matches!(
        channels.post(None, &theirs, &long),
        Err(ChannelError::BadInput(_))
    ));
    assert!(matches!(
        channels.post(None, &theirs, " \n"),
        Err(ChannelError::BadInput(_))
    ));
    channels.leave(Some(CHAT), &theirs, &chats).unwrap();
    let again = channels.leave(Some(CHAT), &theirs, &chats);
    assert_eq!(again, Err(ChannelError::NotAMember));
}

#[tokio::test]
async fn a_purged_session_fails_its_delivery_and_the_channel_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(NumberedModel::default());
    let mut rig = rig(&dir.path().join("registry.db"), model).await;
    let (gone, kept) = (rig.session(Some(CHAT)).await, rig.session(Some(CHAT)).await);
    let channel = rig.channels.create(CHAT, "Two").unwrap().id;
    rig.channels
        .join(Some(CHAT), &channel, &gone)
        .await
        .unwrap();
    rig.channels
        .join(Some(CHAT), &channel, &kept)
        .await
        .unwrap();
    // Purging takes every session of the app; make a new one to keep.
    rig.host().purge(&chat(), &CHAT.into()).await.unwrap();
    let fresh = rig.session(Some(CHAT)).await;
    rig.channels
        .join(Some(CHAT), &channel, &fresh)
        .await
        .unwrap();

    rig.channels
        .post(Some(CHAT), &channel, "Anyone there?")
        .unwrap();
    let answer = rig.message(|m| m.author != Author::Person).await;
    assert_eq!(answer.author, Author::Session(fresh.clone()));
    let states: Vec<_> = rig
        .channels
        .deliveries(None, &channel, 1)
        .unwrap()
        .into_iter()
        .map(|d| (d.session, d.state))
        .collect();
    for (session, state) in states {
        if session == fresh {
            assert_eq!(state, DeliveryState::Delivered);
        } else {
            assert!(
                matches!(state, DeliveryState::Failed(_)),
                "{session}: {state:?}"
            );
            assert!(session == gone || session == kept);
        }
    }
}

// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Live queries follow their app's current approval.

use std::sync::Arc;

use appdb::StandIn;
use isonomic_proto::manifest::{Schema, SqlAccess};
use isonomic_proto::sql::Column;
use isonomic_proto::{Call, Capabilities, Event, Manifest, Rows, ServerMessage, SqlValue};

use super::{Answer, Sql};
use test_support::bound::within;

const QUERY: &str = "select count(*) as n from items";

/// An app that owns `own` and may read `reads`.
fn manifest(name: &str, own: &[&str], reads: &[&str]) -> Manifest {
    Manifest {
        id: format!("com.isonomic.{name}"),
        name: name.into(),
        version: "0.1.0".into(),
        icon: "sparkle".into(),
        capabilities: Capabilities {
            sql: Some(SqlAccess {
                schemas: reads.iter().map(|s| s.to_string()).collect(),
            }),
            ..Default::default()
        },
        schemas: own
            .iter()
            .map(|s| Schema {
                name: s.to_string(),
            })
            .collect(),
    }
}

fn count(n: i64) -> Rows {
    Rows {
        columns: vec![Column {
            name: "n".into(),
            kind: "int8".into(),
        }],
        rows: vec![vec![SqlValue::Int(n)]],
    }
}

async fn subscribe(sql: &Sql, manifest: &Manifest, schema: &str) -> super::LiveQuery {
    let call = Call::SqlSubscribe {
        sql: QUERY.into(),
        params: vec![],
        schema: Some(schema.into()),
    };
    match sql.answer(Some(manifest), call).await {
        Ok(Answer::Live(_, live)) => *live,
        Ok(_) => panic!("a subscribe answered without a live query"),
        Err(error) => panic!("the subscribe was refused: {error:?}"),
    }
}

/// How many times the live query's text has run so far.
fn runs(db: &StandIn) -> usize {
    db.ran().iter().filter(|(_, _, sql)| sql == QUERY).count()
}

#[tokio::test]
async fn a_live_query_ends_when_its_app_may_no_longer_read_the_schema() {
    let db = Arc::new(StandIn::default());
    let sql = Sql::new(db.clone());
    let reader = manifest("reader", &["reader"], &["notes"]);
    let live = subscribe(&sql, &reader, "notes").await;
    let (tx, mut rx) = crate::Outbox::new(1 << 20);
    let task = live.start(1, tx);

    // The new approval lists no `notes`: the live query ends at once,
    // without waiting for a write.
    sql.granted(&manifest("reader", &["reader"], &[]));
    within("the live query to end", task).await.unwrap();
    let rest = within("the outbox to close", rx.recv()).await;
    assert!(rest.is_none(), "the ended live query sent more");
    let before = runs(&db);

    // A later write runs nothing as the app in that schema.
    db.respond(QUERY, count(2));
    let writer = manifest("notes", &["notes"], &[]);
    let write = Call::SqlExecute {
        sql: "insert into items default values".into(),
        params: vec![],
        schema: None,
    };
    assert!(sql.answer(Some(&writer), write).await.is_ok());
    tokio::task::yield_now().await;
    assert_eq!(runs(&db), before);
}

#[tokio::test]
async fn a_live_query_runs_again_under_the_new_approval() {
    let db = Arc::new(StandIn::default());
    let sql = Sql::new(db.clone());
    let reader = manifest("reader", &["reader"], &["notes"]);
    db.respond(QUERY, count(1));
    let live = subscribe(&sql, &reader, "notes").await;
    let (tx, mut rx) = crate::Outbox::new(1 << 20);
    let _task = live.start(1, tx);

    // Approved again, still reading `notes` and now `inbox` too.
    let again = manifest("reader", &["reader"], &["notes", "inbox"]);
    sql.granted(&again);
    db.respond(QUERY, count(2));
    let writer = manifest("notes", &["notes"], &[]);
    let write = Call::SqlExecute {
        sql: "insert into items default values".into(),
        params: vec![],
        schema: None,
    };
    assert!(sql.answer(Some(&writer), write).await.is_ok());

    let Some(ServerMessage::Event {
        subscription,
        event,
    }) = within("the live query to run again", rx.recv()).await
    else {
        panic!("the live query ended");
    };
    assert_eq!(subscription, 1);
    assert_eq!(event, Event::RowsChanged(count(2)));
    // Every run after the first used the approval as it stands now.
    let used: Vec<_> = db
        .ran()
        .into_iter()
        .zip(db.approvals())
        .filter(|((_, _, text), _)| text == QUERY)
        .map(|(_, approval)| approval)
        .collect();
    assert_eq!(used.first(), Some(&Some(reader)));
    assert!(used.len() >= 2);
    assert!(used[1..].iter().all(|a| a.as_ref() == Some(&again)));
}

#[tokio::test]
async fn a_query_opened_under_an_old_approval_follows_the_new_one() {
    let db = Arc::new(StandIn::default());
    let sql = Sql::new(db.clone());
    let old = manifest("reader", &["reader"], &["notes"]);
    sql.granted(&old);
    // The approval changes between the call being resolved and the live
    // query starting: the live query still ends.
    let live = subscribe(&sql, &old, "notes").await;
    sql.granted(&manifest("reader", &["reader"], &[]));
    let (tx, _rx) = crate::Outbox::new(1 << 20);
    live.start(1, tx).await.unwrap();
}

/// A write by `writer` in its own schema.
async fn write(sql: &Sql, writer: &Manifest) {
    let write = Call::SqlExecute {
        sql: "insert into items default values".into(),
        params: vec![],
        schema: None,
    };
    assert!(sql.answer(Some(writer), write).await.is_ok());
}

/// The next result a live query sent.
async fn next(rx: &mut crate::OutboxReceiver) -> Rows {
    match within("a live query's next result", rx.recv()).await {
        Some(ServerMessage::Event {
            event: Event::RowsChanged(rows),
            ..
        }) => rows,
        other => panic!("expected new rows, got {other:?}"),
    }
}

#[tokio::test]
#[ignore = "scoped reruns are off (appdb::SCOPED_RERUNS) until readers through grants are followed"]
async fn a_write_reruns_only_the_live_queries_that_may_read_it() {
    let db = Arc::new(StandIn::default());
    let sql = Sql::new(db.clone());
    let a = manifest("a", &["a"], &[]);
    let b = manifest("b", &["b"], &[]);
    let reader = manifest("reader", &["reader"], &["a"]);
    db.respond(QUERY, count(1));
    let (tx_b, mut rx_b) = crate::Outbox::new(1 << 20);
    let _b = subscribe(&sql, &b, "b").await.start(1, tx_b);
    let (tx_r, mut rx_r) = crate::Outbox::new(1 << 20);
    let _r = subscribe(&sql, &reader, "a").await.start(2, tx_r);
    let ran = |db: &StandIn, app: &Manifest| {
        let ran = db.ran();
        ran.iter()
            .filter(|(who, _, text)| who.as_deref() == Some(app.id.as_str()) && text == QUERY)
            .count()
    };

    // A's write reruns the reader of A's schema, not B's query over B's own.
    db.respond(QUERY, count(2));
    write(&sql, &a).await;
    assert_eq!(next(&mut rx_r).await, count(2));

    // B's own writes rerun B's query: once each, and never for A's write
    // queued ahead of them.
    write(&sql, &b).await;
    assert_eq!(next(&mut rx_b).await, count(2));
    db.respond(QUERY, count(3));
    write(&sql, &b).await;
    assert_eq!(next(&mut rx_b).await, count(3));
    assert_eq!(
        ran(&db, &b),
        3,
        "the first run and one for each of B's writes"
    );
    // Nor did the reader run for B's writes: by A's next write, queued
    // after them, it has run once for each of A's.
    db.respond(QUERY, count(4));
    write(&sql, &a).await;
    assert_eq!(next(&mut rx_r).await, count(4));
    assert_eq!(ran(&db, &reader), 3);
    assert_eq!(ran(&db, &b), 3);
}

#[tokio::test]
async fn the_windows_live_query_runs_again_after_any_apps_write() {
    let db = Arc::new(StandIn::default());
    let sql = Sql::new(db.clone());
    db.respond(QUERY, count(1));
    let call = Call::SqlSubscribe {
        sql: QUERY.into(),
        params: vec![],
        schema: Some("notes".into()),
    };
    let Ok(Answer::Live(_, live)) = sql.answer(None, call).await else {
        panic!("the window's subscribe was refused");
    };
    let (tx, mut rx) = crate::Outbox::new(1 << 20);
    let _task = live.start(1, tx);
    // An app that owns nothing the window named, and lists nothing.
    db.respond(QUERY, count(2));
    write(&sql, &manifest("elsewhere", &["elsewhere"], &[])).await;
    assert_eq!(next(&mut rx).await, count(2));
}

#[tokio::test]
async fn a_live_query_that_fell_behind_still_sends_the_latest_result() {
    let db = Arc::new(StandIn::default());
    let sql = Sql::new(db.clone());
    let a = manifest("a", &["a"], &[]);
    db.respond(QUERY, count(1));
    let (tx, mut rx) = crate::Outbox::new(1 << 20);
    let _task = subscribe(&sql, &a, "a").await.start(1, tx);

    // More writes than the signal holds, before the live query's task has
    // had a turn (the stand-in answers without yielding): it falls behind,
    // and its next result is the latest.
    for n in 0..100 {
        db.respond(QUERY, count(n + 2));
        write(&sql, &a).await;
    }
    assert_eq!(next(&mut rx).await, count(101));
    // A later write still reaches it, after the runs for the writes it
    // fell behind on, which change nothing and send nothing.
    db.respond(QUERY, count(200));
    write(&sql, &a).await;
    assert_eq!(next(&mut rx).await, count(200));
}

#[tokio::test]
async fn while_scoped_reruns_are_off_every_write_reruns_every_live_query() {
    const { assert!(!appdb::SCOPED_RERUNS) };
    let db = Arc::new(StandIn::default());
    let sql = Sql::new(db.clone());
    let (a, b) = (manifest("a", &["a"], &[]), manifest("b", &["b"], &[]));
    db.respond(QUERY, count(1));
    let (tx, mut rx) = crate::Outbox::new(1 << 20);
    let _b = subscribe(&sql, &b, "b").await.start(1, tx);
    // A's write, in a schema B neither owns nor lists: B's query runs again.
    db.respond(QUERY, count(2));
    write(&sql, &a).await;
    assert_eq!(next(&mut rx).await, count(2));
}

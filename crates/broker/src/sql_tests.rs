// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Live queries follow their app's current approval.

use std::sync::Arc;

use appdb::StandIn;
use isonomic_proto::manifest::{Schema, SqlAccess};
use isonomic_proto::sql::Column;
use isonomic_proto::{Call, Capabilities, Event, Manifest, Rows, ServerMessage, SqlValue};

use super::{Answer, Sql};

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
    task.await.unwrap();
    assert!(rx.recv().await.is_none(), "the ended live query sent more");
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
    }) = rx.recv().await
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

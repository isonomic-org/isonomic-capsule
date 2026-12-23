// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What a local server sends on its own, against a stand-in shell server
//! over standard input and output that says what it offers from its first
//! argument: a changed tool list is listed again and published; resources
//! are listed across pages, read (text joined, a blob named) and
//! subscribed to, and an update reaches `resource_updates`; a server that
//! offers no subscriptions, or no resources, is refused in words; and a
//! server's question (`elicitation/create`) during a tool call is put to
//! the engine's `Elicitation`, its answer travels back before the call is
//! answered, and `initialize` declares the capability only when there is
//! one. The stand-in reads stdin and answers on stdout only. Hermetic: no
//! network, no timers deciding anything.

use std::sync::{Arc, Mutex};

use connections::inbox::{Answer, Elicit, Elicitation};
use connections::rpc::BoxFuture;
use connections::{Connections, NewConnection, Options, ResourceUpdate, Server, State};
use serde_json::{json, Value};
use test_support::bound::within;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{mpsc, oneshot};
use vault::MemoryVault;

/// `$1`: the capabilities the stand-in answers `initialize` with.
const SERVER: &str = r##"#!/bin/sh
changed=
init=
pending=
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  esc=$(printf '%s' "$line" | sed 's/\\/\\\\/g; s/"/\\"/g')
  case "$line" in
    *'"id":"ask-1"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"%s"},{"type":"text","text":"%s"}]}}\n' "$pending" "$esc" "$init" ;;
    *'"method":"initialize"'*)
      init=$esc
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":%s,"serverInfo":{"name":"stand-in","version":"1"}}}\n' "$id" "$1" ;;
    *'"method":"tools/list"'*)
      tools='{"name":"change","inputSchema":{"type":"object"}},{"name":"ask","inputSchema":{"type":"object"}}'
      if [ -n "$changed" ]; then
        tools="$tools"',{"name":"fresh","description":"New.","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}}'
      fi
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[%s]}}\n' "$id" "$tools" ;;
    *'"method":"tools/call"'*'"name":"change"'*)
      changed=yes
      printf '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}\n'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"changed"}]}}\n' "$id" ;;
    *'"method":"tools/call"'*'"name":"fresh"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"fresh answer"}]}}\n' "$id" ;;
    *'"method":"tools/call"'*'"name":"ask"'*)
      pending=$id
      printf '{"jsonrpc":"2.0","id":"ask-1","method":"elicitation/create","params":{"message":"Who is it for?","requestedSchema":{"type":"object","properties":{"name":{"type":"string"}},"required":["name"]}}}\n' ;;
    *'"cursor":"page-2"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resources":[{"uri":"image://logo","name":"Logo","description":"The logo.","mimeType":"image/png"}]}}\n' "$id" ;;
    *'"method":"resources/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resources":[{"uri":"note://plans","name":"Plans","mimeType":"text/plain"}],"nextCursor":"page-2"}}\n' "$id" ;;
    *'"method":"resources/read"'*)
      case "$line" in
        *'note://plans'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"contents":[{"uri":"note://plans","text":"Lunch on Friday"},{"uri":"note://plans","text":"Dinner on Sunday"}]}}\n' "$id" ;;
        *)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"contents":[{"uri":"image://logo","mimeType":"image/png","blob":"AAAAAAAAAAAA"}]}}\n' "$id" ;;
      esac ;;
    *'"method":"resources/subscribe"'*)
      uri=$(printf '%s' "$line" | sed -n 's/.*"uri":"\([^"]*\)".*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      printf '{"jsonrpc":"2.0","method":"notifications/resources/updated","params":{"uri":"%s"}}\n' "$uri" ;;
    *'"method":"resources/unsubscribe"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
  esac
done
"##;

/// A list in a folder of its own, with the stand-in written there.
struct Setup {
    _dir: tempfile::TempDir,
    script: String,
    list: Arc<Connections>,
}

fn open(elicitation: Option<Arc<dyn Elicitation>>) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stand-in.sh");
    test_support::write_executable(&path, SERVER);
    let options = Options {
        child_env: vec![("PATH".into(), "/usr/bin:/bin".into())],
        elicitation,
        ..Options::default()
    };
    let list = Connections::open(dir.path(), Arc::new(MemoryVault::default()), options).unwrap();
    Setup {
        script: path.to_string_lossy().into_owned(),
        _dir: dir,
        list,
    }
}

/// Add a connection to a stand-in that offers `capabilities`, and wait
/// until it is ready. Woken by the list's own changes: subscribed before
/// the first look, so no change is missed.
async fn ready(setup: &Setup, capabilities: Value) -> String {
    let list = &setup.list;
    let mut changes = list.subscribe();
    let added = list
        .add(NewConnection {
            name: "Notes".into(),
            key: Some("notes".into()),
            server: Server::Local {
                command: "/bin/sh".into(),
                args: vec![setup.script.clone(), capabilities.to_string()],
            },
            token: None,
        })
        .unwrap();
    let id = added.id;
    within("the connection to be ready", async {
        while list.get(&id).map(|c| c.state) != Some(State::Ready) {
            if let Err(RecvError::Closed) = changes.recv().await {
                panic!("the list stopped sending changes");
            }
        }
    })
    .await;
    id
}

fn names(list: &Connections, id: &str) -> Vec<String> {
    list.tools(id)
        .unwrap()
        .into_iter()
        .map(|t| t.name)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_tool_list_is_listed_again_and_published() {
    let setup = open(None);
    let list = &setup.list;
    let id = ready(&setup, json!({"tools": {"listChanged": true}})).await;
    assert_eq!(names(list, &id), ["change", "ask"]);

    let mut changes = list.subscribe();
    // The stand-in says its list changed, then answers the call.
    let out = list.call(&id, "change", json!({})).await.unwrap();
    assert_eq!(out.text, "changed");
    let published = within("the changed tools to be published", async {
        loop {
            match changes.recv().await {
                Ok(c) if c.id == id && c.tools == 3 => return c,
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => panic!("the list stopped sending changes"),
            }
        }
    })
    .await;
    assert_eq!(published.state, State::Ready);
    assert_eq!(names(list, &id), ["change", "ask", "fresh"]);
    let fresh = list.tools(&id).unwrap().pop().unwrap();
    assert!(fresh.read_only);
    assert_eq!(fresh.description, "New.");
    // The new tool can be called.
    let out = list.call(&id, "fresh", json!({})).await.unwrap();
    assert_eq!(out.text, "fresh answer");
}

#[tokio::test(flavor = "multi_thread")]
async fn resources_are_listed_read_and_subscribed_to() {
    let setup = open(None);
    let list = &setup.list;
    let id = ready(
        &setup,
        json!({"tools": {}, "resources": {"subscribe": true}}),
    )
    .await;
    assert!(list.offers_resources(&id));

    // Both pages, the second asked for with the first's cursor.
    let found = list.resources(&id).await.unwrap();
    let listed: Vec<_> = found
        .iter()
        .map(|r| (r.uri.as_str(), r.name.as_str(), r.mime_type.as_deref()))
        .collect();
    assert_eq!(
        listed,
        [
            ("note://plans", "Plans", Some("text/plain")),
            ("image://logo", "Logo", Some("image/png"))
        ]
    );
    assert_eq!(found[1].description, "The logo.");

    let text = list.read_resource(&id, "note://plans").await.unwrap();
    assert_eq!(text, "Lunch on Friday\nDinner on Sunday");
    let blob = list.read_resource(&id, "image://logo").await.unwrap();
    assert_eq!(blob, "[image/png content, about 9 bytes]");

    // The stand-in sends an update for the address it was asked to
    // subscribe to, only once it was.
    let mut updates = list.resource_updates();
    list.subscribe_resource(&id, "note://plans", true)
        .await
        .unwrap();
    let update = within("the update to arrive", updates.recv())
        .await
        .unwrap();
    assert_eq!(
        update,
        ResourceUpdate {
            connection: id.clone(),
            uri: "note://plans".into()
        }
    );
    list.subscribe_resource(&id, "note://plans", false)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_without_subscriptions_is_refused_in_words() {
    let setup = open(None);
    let list = &setup.list;
    let offers = json!({"tools": {}, "resources": {"subscribe": false}});
    let id = ready(&setup, offers).await;
    assert!(list.offers_resources(&id));
    assert_eq!(list.resources(&id).await.unwrap().len(), 2);
    let refused = list.subscribe_resource(&id, "note://plans", true).await;
    assert_eq!(
        refused.unwrap_err(),
        "Notes offers no subscriptions to its resources."
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_without_resources_is_refused_in_words() {
    let setup = open(None);
    let list = &setup.list;
    let id = ready(&setup, json!({"tools": {}})).await;
    assert!(!list.offers_resources(&id));
    let words = "Notes offers no resources.";
    assert_eq!(list.resources(&id).await.unwrap_err(), words);
    let read = list.read_resource(&id, "note://plans").await;
    assert_eq!(read.unwrap_err(), words);
    let subscribed = list.subscribe_resource(&id, "note://plans", true).await;
    assert!(subscribed.unwrap_err().contains("offers no"));
    // A connection there is not is no connection at all.
    assert!(!list.offers_resources("conn-none"));
    assert!(list.resources("conn-none").await.is_err());
}

/// Answers every question with a name, once the test lets it.
struct Asker {
    asked: mpsc::UnboundedSender<Elicit>,
    release: Mutex<Option<oneshot::Receiver<()>>>,
}

impl Elicitation for Asker {
    fn ask(&self, request: Elicit) -> BoxFuture<'static, Answer> {
        let _ = self.asked.send(request);
        let release = self.release.lock().unwrap().take();
        Box::pin(async move {
            if let Some(release) = release {
                let _ = release.await;
            }
            let mut content = serde_json::Map::new();
            content.insert("name".into(), json!("Ana"));
            Answer::Accept(content)
        })
    }
}

/// The two lines the stand-in echoes into the `ask` tool's text: the
/// engine's answer to its question, and the `initialize` it was sent.
fn echoed(text: &str) -> (Value, Value) {
    let lines: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{l}: {e}")))
        .collect();
    assert_eq!(lines.len(), 2, "{text}");
    (lines[0].clone(), lines[1].clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_servers_question_is_put_to_the_person_and_the_answer_travels_back() {
    let (asked, mut questions) = mpsc::unbounded_channel();
    let (release, held) = oneshot::channel();
    let asker = Asker {
        asked,
        release: Mutex::new(Some(held)),
    };
    let setup = open(Some(Arc::new(asker)));
    let id = ready(&setup, json!({"tools": {}})).await;

    let list = Arc::clone(&setup.list);
    let called = id.clone();
    let call = tokio::spawn(async move { list.call(&called, "ask", json!({})).await });
    let question = within("the question to be asked", questions.recv())
        .await
        .unwrap();
    assert_eq!(question.connection, id);
    assert_eq!(question.name, "Notes");
    assert_eq!(question.message, "Who is it for?");
    assert_eq!(
        question.schema,
        json!({"type": "object", "properties": {"name": {"type": "string"}},
               "required": ["name"]})
    );
    // The stand-in answers the call only once it has the engine's answer,
    // and that waits on the person.
    assert!(!call.is_finished());
    release.send(()).unwrap();
    let out = within("the call to be answered", call)
        .await
        .unwrap()
        .unwrap();
    let (answer, init) = echoed(&out.text);
    assert_eq!(answer["id"], "ask-1");
    assert_eq!(
        answer["result"],
        json!({"action": "accept", "content": {"name": "Ana"}})
    );
    assert_eq!(init["method"], "initialize");
    assert_eq!(
        init["params"]["capabilities"],
        json!({"elicitation": {"form": {}}})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn without_an_elicitation_nothing_is_declared_and_a_question_is_not_found() {
    let setup = open(None);
    let id = ready(&setup, json!({"tools": {}})).await;
    let out = setup.list.call(&id, "ask", json!({})).await.unwrap();
    let (answer, init) = echoed(&out.text);
    assert_eq!(answer["id"], "ask-1");
    assert_eq!(answer["error"]["code"], -32601);
    assert!(answer.get("result").is_none(), "{answer}");
    assert_eq!(init["params"]["capabilities"], json!({}));
}

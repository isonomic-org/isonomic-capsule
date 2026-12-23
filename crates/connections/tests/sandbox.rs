// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A local tool server runs confined. A stand-in script tries what a
//! server might (the files of a stand-in person in a temporary folder,
//! its own folder, a file named on its command line, its private home, a
//! loopback listener this test bound) and writes what happened into its
//! home, where the test reads it once the server has answered. On a
//! kernel that cannot confine a server, every test checks instead that
//! nothing was started, in plain words. Hermetic: loopback only.
#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use connections::rpc::{Failure, Transport};
use connections::sandbox::{self, Profile, REFUSAL};
use connections::stdio::StdioServer;
use connections::{Connections, Options, Sandbox, State};
use serde_json::json;
use vault::MemoryVault;

const SERVER: &str = r#"#!/bin/sh
named=$1
tried() {
  name=$1; shift
  if ( "$@" ) >/dev/null 2>&1; then echo "$name=yes"; else echo "$name=no"; fi
}
write_to() { echo x > "$1"; }
inet() {
  perl -MSocket -e 'socket(my $s, PF_INET, SOCK_STREAM, 0) or do { print "socket ", $!+0; exit };
    connect($s, sockaddr_in($ENV{ISONOMIC_PORT}, inet_aton("127.0.0.1"))) or do { print "connect ", $!+0; exit };
    print "connected"'
}
unix_socket() {
  perl -MSocket -e 'socket(my $s, PF_UNIX, SOCK_STREAM, 0) or do { print "socket ", $!+0; exit };
    connect($s, sockaddr_un($ENV{ISONOMIC_BUS})) or do { print "connect ", $!+0; exit };
    print "connected"'
}
socket_pair() {
  perl -MSocket -e 'socketpair(my $a, my $b, AF_UNIX, SOCK_STREAM, PF_UNSPEC) or exit 1'
}
{
  tried read_person cat "$ISONOMIC_PERSON/secret.txt"
  tried list_person ls "$ISONOMIC_PERSON"
  tried write_person write_to "$ISONOMIC_PERSON/new"
  tried read_own cat "$0"
  tried write_own write_to "$0.new"
  tried read_named cat "$named"
  tried write_named write_to "$named.new"
  tried write_home write_to "$HOME/note"
  tried write_tmp write_to "$TMPDIR/tmp"
  tried write_here write_to here
  tried socket_pair socket_pair
  if read -r _ < "/proc/$$/status"; then echo "proc_own=yes"; else echo "proc_own=no"; fi
  tried proc_engine cat "/proc/$ISONOMIC_ENGINE/environ"
  tried proc_first cat /proc/1/cmdline
  tried proc_system cat /proc/meminfo
  tried read_package cat "$ISONOMIC_PACKAGE"
  echo "unix_socket=$(unix_socket)"
  echo "inet=$(inet)"
  echo "home=$HOME"
  echo "tmp=$TMPDIR"
  echo "cwd=$(pwd -P)"
} > "$HOME/report" 2>/dev/null
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"stand-in","version":"1"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[]}}\n' "$id" ;;
    *'"id":'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
  esac
done
"#;

/// A stand-in person's folder with a secret, a folder with a file to
/// name on the command line, the server's script in a folder of its own,
/// a loopback listener, and a stand-in message bus listening on a Unix
/// socket outside every profile.
struct Scene {
    _dir: tempfile::TempDir,
    root: PathBuf,
    listener: TcpListener,
    _bus: std::os::unix::net::UnixListener,
}

impl Scene {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for folder in ["person", "named", "server", "home", "capsule"] {
            std::fs::create_dir(root.join(folder)).unwrap();
        }
        // A program's own folder: a file in it is named, and what it
        // loads from beside that file is read too.
        std::fs::create_dir_all(root.join("program/build")).unwrap();
        std::fs::create_dir_all(root.join("program/node_modules/dep")).unwrap();
        std::fs::write(root.join("program/package.json"), "{}").unwrap();
        std::fs::write(root.join("program/build/index.js"), "").unwrap();
        std::fs::write(root.join("program/node_modules/dep/index.js"), "dep").unwrap();
        std::fs::write(root.join("person/secret.txt"), "a secret").unwrap();
        std::fs::write(root.join("named/data.txt"), "named").unwrap();
        test_support::write_executable(&root.join("server/stand-in.sh"), SERVER);
        let bus = std::os::unix::net::UnixListener::bind(root.join("bus")).unwrap();
        Self {
            _dir: dir,
            root,
            listener: TcpListener::bind("127.0.0.1:0").unwrap(),
            _bus: bus,
        }
    }

    fn at(&self, name: &str) -> String {
        self.root.join(name).display().to_string()
    }

    /// The environment a server starts with. Its `HOME` names the
    /// person's folder: the server must not get it.
    fn env(&self) -> Vec<(String, String)> {
        let port = self.listener.local_addr().unwrap().port();
        vec![
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("HOME".into(), self.at("person")),
            ("ISONOMIC_PERSON".into(), self.at("person")),
            ("ISONOMIC_PORT".into(), port.to_string()),
            ("ISONOMIC_BUS".into(), self.at("bus")),
            ("ISONOMIC_ENGINE".into(), std::process::id().to_string()),
            (
                "ISONOMIC_PACKAGE".into(),
                self.at("program/node_modules/dep/index.js"),
            ),
        ]
    }

    /// Start the server with `sandbox` from its record, wait until it
    /// answers and read what it wrote; `None` on a kernel that cannot
    /// confine it, once it was checked that nothing started.
    async fn run(&self, sandbox: Option<&Sandbox>) -> Option<HashMap<String, String>> {
        let (command, args, env) = (
            self.at("server/stand-in.sh"),
            [self.at("named/data.txt"), self.at("program/build/index.js")],
            self.env(),
        );
        let home = self.root.join("home");
        let mut profile = Profile::new(&home, &command, &args, &env);
        if let Some(sandbox) = sandbox {
            profile = profile.with(sandbox);
        }
        let started = StdioServer::start(&command, &args, &env, &profile);
        if !sandbox::available() {
            let failure = started.err().expect("a server started unconfined");
            assert_eq!(failure, Failure::Failed(REFUSAL.into()));
            return None;
        }
        let server = started.unwrap_or_else(|e| panic!("the server did not start: {e:?}"));
        let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
        let answered = tokio::time::timeout(Duration::from_secs(30), server.request(ping));
        answered.await.expect("the server never answered").unwrap();
        server.close().await;
        Some(report(&home))
    }
}

/// What the server in `home` wrote, line by line.
fn report(home: &Path) -> HashMap<String, String> {
    let text = std::fs::read_to_string(home.join("report")).unwrap();
    text.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

fn expect(report: &HashMap<String, String>, wanted: &[(&str, &str)]) {
    for (name, value) in wanted {
        let got = report.get(*name).map(String::as_str);
        assert_eq!(got, Some(*value), "{name} in {report:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_reads_its_folder_and_what_was_named_and_writes_only_its_home() {
    let scene = Scene::new();
    let Some(report) = scene.run(None).await else {
        return;
    };
    let home = scene.at("home");
    expect(
        &report,
        &[
            ("read_person", "no"),
            ("list_person", "no"),
            ("write_person", "no"),
            ("read_own", "yes"),
            ("write_own", "no"),
            ("read_named", "yes"),
            ("write_named", "no"),
            ("write_home", "yes"),
            ("write_tmp", "yes"),
            ("write_here", "yes"),
            // Of /proc: its own entry and the system's, no other process's.
            ("proc_own", "yes"),
            ("proc_engine", "no"),
            ("proc_first", "no"),
            ("proc_system", "yes"),
            ("read_package", "yes"),
            // Its home, its temporary folder and where it starts are its
            // private home, whatever the environment said.
            ("home", &home),
            ("tmp", &home),
            ("cwd", &home),
        ],
    );
    assert!(!scene.root.join("person/new").exists());
    assert!(!scene.root.join("server/stand-in.sh.new").exists());
    assert!(!scene.root.join("named/data.txt.new").exists());
    assert!(scene.root.join("home/here").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_reaches_the_network_unless_its_record_says_not() {
    let scene = Scene::new();
    let Some(report) = scene.run(None).await else {
        return;
    };
    // Never a Unix socket (13: permission denied), so not the stand-in
    // message bus listening outside its profile; a pair of its own still.
    expect(
        &report,
        &[
            ("inet", "connected"),
            ("unix_socket", "socket 13"),
            ("socket_pair", "yes"),
        ],
    );

    let quiet = Scene::new();
    let off = Sandbox {
        network: false,
        read: Vec::new(),
        write: Vec::new(),
    };
    let report = quiet.run(Some(&off)).await.unwrap();
    // No internet socket at all (13: permission denied), and no Unix one.
    expect(
        &report,
        &[
            ("inet", "socket 13"),
            ("unix_socket", "socket 13"),
            ("socket_pair", "yes"),
        ],
    );
    expect(&report, &[("read_person", "no"), ("write_home", "yes")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_records_paths_are_added_to_what_the_server_may_read_and_write() {
    let scene = Scene::new();
    let more = Sandbox {
        network: true,
        // A path that is not absolute counts for nothing.
        read: vec![scene.at("person"), "person".into()],
        write: vec![scene.at("named")],
    };
    let Some(report) = scene.run(Some(&more)).await else {
        return;
    };
    expect(
        &report,
        &[
            ("read_person", "yes"),
            ("list_person", "yes"),
            ("write_person", "no"),
            ("write_named", "yes"),
            ("write_own", "no"),
            ("inet", "connected"),
        ],
    );
}

async fn until(connections: &Connections, id: &str, state: State) {
    // Woken by the list's own changes; the timeout only bounds a failing
    // test.
    let mut changes = connections.subscribe();
    let wait = async {
        while connections.get(id).map(|c| c.state) != Some(state) {
            if let Err(tokio::sync::broadcast::error::RecvError::Closed) = changes.recv().await {
                panic!("the list stopped sending changes");
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .unwrap_or_else(|_| panic!("{id} never became {state:?}: {:?}", connections.get(id)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_connection_runs_in_a_home_of_its_own_deleted_when_it_is_removed() {
    let scene = Scene::new();
    let capsule = scene.root.join("capsule");
    let server = json!({
        "kind": "local",
        "command": scene.at("server/stand-in.sh"),
        "args": [scene.at("named/data.txt")]
    });
    // A file from before records could say anything about a sandbox, and
    // one whose record turns the network off.
    let file = json!({"version": 1, "connections": [
        {"id": "conn-old", "name": "Old", "server": server},
        {"id": "conn-quiet", "name": "Quiet", "server": server,
         "sandbox": {"network": false}}
    ]});
    let path = capsule.join("connections.json");
    std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
    let options = Options {
        child_env: scene.env(),
        ..Options::default()
    };
    let list = Connections::open(&capsule, Arc::new(MemoryVault::default()), options).unwrap();
    let home = |id: &str| capsule.join("local-servers").join(id);
    if !sandbox::available() {
        // Not started, the home folder made for it left empty.
        for id in ["conn-old", "conn-quiet"] {
            until(&list, id, State::Failed).await;
            assert_eq!(list.get(id).unwrap().error.as_deref(), Some(REFUSAL));
            assert!(!home(id).join("report").exists());
        }
        return;
    }
    for id in ["conn-old", "conn-quiet"] {
        until(&list, id, State::Ready).await;
        let mode = std::fs::metadata(home(id)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "{id}'s home is not the person's only");
        let own = home(id).display().to_string();
        let report = report(&home(id));
        expect(&report, &[("read_person", "no"), ("write_home", "yes")]);
        expect(&report, &[("home", &own), ("tmp", &own), ("cwd", &own)]);
        let inet = match id {
            "conn-old" => "connected",
            _ => "socket 13",
        };
        expect(&report, &[("inet", inet)]);
    }

    // Removed: its home goes, the other's stays, and the list is saved
    // with the sandbox only where a record had one.
    list.remove("conn-old").await.unwrap();
    assert!(!home("conn-old").exists());
    assert!(home("conn-quiet").join("report").exists());
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        saved["connections"],
        json!([{"id": "conn-quiet", "name": "Quiet", "server": server,
                "sandbox": {"network": false}}])
    );
    list.remove("conn-quiet").await.unwrap();
    assert!(!home("conn-quiet").exists());
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["connections"], json!([]));
}

#[tokio::test]
async fn a_command_by_a_relative_path_is_refused_in_plain_words() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::new(home.path(), "bin/server", &[], &[]);
    let refused = StdioServer::start("bin/server", &[], &[], &profile).err();
    assert_eq!(
        refused,
        Some(Failure::failed(
            "The tool server bin/server did not start: give its full path"
        ))
    );
}

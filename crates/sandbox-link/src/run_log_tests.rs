// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::Arc;

use capsule_core::ManualClock;

use super::*;

fn run(at: i64, call: &str) -> RunEntry {
    RunEntry::Command(CommandRun {
        at,
        session: "ses_1".into(),
        call: call.into(),
        program: "sh".into(),
        args: 2,
        placement: Placement::Here,
        for_device: None,
        outcome: Outcome {
            exit_code: Some(0),
            ..Outcome::default()
        },
    })
}

#[test]
fn an_entry_is_on_disk_before_a_subscriber_hears_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agents/runs.jsonl");
    let log = RunLog::open(path.clone(), Arc::new(ManualClock::at(5))).unwrap();
    let mut heard = log.subscribe();
    log.append(run(log.now(), "call_1")).unwrap();
    let entry = heard.try_recv().unwrap();
    // By the time it is heard, the file has it.
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text.lines().count(), 1);
    assert_eq!(
        serde_json::from_str::<RunEntry>(text.trim()).unwrap(),
        entry
    );
    assert_eq!(log.entries().unwrap(), [run(5, "call_1")]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn an_entry_that_cannot_be_written_is_told_to_no_one() {
    let dir = tempfile::tempdir().unwrap();
    // The log's path is a folder, so no line can be appended to it.
    let path = dir.path().join("runs.jsonl");
    std::fs::create_dir(&path).unwrap();
    let log = RunLog::open(path, Arc::new(ManualClock::at(5))).unwrap();
    let mut heard = log.subscribe();
    assert!(log.append(run(5, "call_1")).is_err());
    assert!(heard.try_recv().is_err());
}

#[test]
fn a_command_line_keeps_no_output_and_counts_arguments() {
    let line = serde_json::to_value(run(7, "call_9")).unwrap();
    assert_eq!(
        line,
        serde_json::json!({
            "kind": "command", "at": 7, "session": "ses_1", "call": "call_9",
            "program": "sh", "args": 2, "placement": {"on": "here"},
            "outcome": {"exit_code": 0, "timed_out": false},
        })
    );
}

#[test]
fn the_log_moves_aside_when_full_and_reads_back_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("runs.jsonl");
    let log = RunLog::open(path.clone(), Arc::new(ManualClock::at(1)))
        .unwrap()
        .with_rotate_at(300);
    for i in 0..4 {
        log.append(run(i, &format!("call_{i}"))).unwrap();
    }
    assert!(dir.path().join("runs.jsonl.1").is_file());
    let kept: Vec<i64> = log
        .entries()
        .unwrap()
        .into_iter()
        .map(|e| match e {
            RunEntry::Command(c) => c.at,
            RunEntry::Sandbox(s) => s.at,
        })
        .collect();
    // Only the two newest files are kept; what they hold is in order.
    assert!(kept.windows(2).all(|w| w[0] < w[1]), "{kept:?}");
    assert_eq!(kept.last(), Some(&3));
    // A line cut short by a crash is passed over.
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"{\"kind\":\"comm")
        .unwrap();
    assert_eq!(log.entries().unwrap().len(), kept.len());
}

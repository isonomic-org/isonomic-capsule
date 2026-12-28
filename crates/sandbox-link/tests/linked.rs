// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The linked library's backend through the engine's contract, on this
//! machine's kernel. Where it cannot hold a command (no backend, or one
//! that lets a command signal the engine or leave its group) the engine
//! offers no commands, and there is nothing here to run.

#![cfg(unix)]

use std::path::Path;
use std::time::Duration;

use sandbox_link::{platform, ChildEnv, Command, Exit, Network, Policy, Sandbox};

/// The backend, when this machine has one that holds a command.
fn holding() -> Option<std::sync::Arc<dyn Sandbox>> {
    match platform() {
        Ok(linked) if linked.sandbox.holds_the_group() && linked.sandbox.confines_signals() => {
            Some(linked.sandbox)
        }
        Ok(linked) => {
            eprintln!(
                "skipped: {} does not hold a command",
                linked.sandbox.summary()
            );
            None
        }
        Err(e) => {
            eprintln!("skipped: {e}");
            None
        }
    }
}

fn policy(workspace: &Path) -> Policy {
    let mut write = sandbox_link::system_writes();
    write.push(workspace.to_path_buf());
    Policy {
        read: sandbox_link::system_reads(),
        write,
        network: Network::Off,
        env: ChildEnv::minimal().with("HOME", workspace.to_string_lossy()),
        limits: Default::default(),
    }
}

fn shell(script: &str, cwd: &Path) -> Command {
    Command::new("/bin/sh", cwd).arg("-c").arg(script)
}

async fn run(sandbox: &dyn Sandbox, command: &Command, policy: &Policy) -> sandbox_link::Output {
    let running = sandbox.spawn(command, policy).expect("spawn");
    let deadline = Box::pin(tokio::time::sleep(Duration::from_secs(30)));
    running.output_until(4096, deadline).await.expect("output")
}

#[tokio::test]
async fn a_command_runs_in_its_workspace_and_nowhere_else() {
    let Some(sandbox) = holding() else { return };
    let (workspace, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (ws, out) = (workspace.path(), outside.path());
    let script = format!(
        "echo hi > here && cat here && echo x > {}/there; exit 3",
        out.display()
    );
    let done = run(&*sandbox, &shell(&script, ws), &policy(ws)).await;
    assert_eq!(String::from_utf8_lossy(&done.stdout), "hi\n");
    assert_eq!(done.status, Some(Exit::Code(3)));
    assert!(!done.timed_out && !done.truncated);
    assert!(ws.join("here").exists());
    assert!(!out.join("there").exists(), "wrote outside its workspace");
}

#[tokio::test]
async fn a_command_ends_at_its_deadline_with_its_group() {
    let Some(sandbox) = holding() else { return };
    let workspace = tempfile::tempdir().unwrap();
    let ws = workspace.path();
    let running = sandbox
        .spawn(&shell("sleep 60 & echo started; wait", ws), &policy(ws))
        .expect("spawn");
    let deadline = Box::pin(tokio::time::sleep(Duration::from_millis(300)));
    let done = running.output_until(4096, deadline).await.expect("output");
    assert!(done.timed_out);
    assert_eq!(done.status, None);
    assert_eq!(String::from_utf8_lossy(&done.stdout), "started\n");
}

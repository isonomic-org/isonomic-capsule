// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `cargo xtask model-server-standin <dir> [--reply=<file>]`: a bundle
//! folder for a test of the whole engine, with the stand-in model server
//! (`test-support`'s `model-server-standin`) in place of the model server.
//!
//! The stand-in is built and copied to `<dir>/llama-server-<triple>/
//! llama-server`; every other service fetched into `sidecars/` by
//! `cargo xtask fetch-sidecars` is linked in beside it, so `sidecars/`
//! itself is never changed. `--reply` copies a script beside the stand-in
//! (`standin-reply.json`). The engine is then started with
//! `ISONOMIC_BUNDLE_DIR=<dir>`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const PROGRAM: &str = "model-server-standin";
const SCRIPT: &str = "standin-reply.json";

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    let usage = "usage: cargo xtask model-server-standin <dir> [--reply=<file>]";
    let (dir, reply) = parse(args).map_err(|e| format!("{e}\n{usage}"))?;
    let reply = reply.as_deref();
    let triple = packaging::host_triple().ok_or("this platform has no bundled services")?;
    let program = build(root)?;
    let dir = std::path::absolute(&dir).map_err(|e| format!("{dir}: {e}"))?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let own = format!("llama-server-{triple}");
    let linked = link_sidecars(&root.join("sidecars"), &dir, &own)?;
    let server_dir = dir.join(&own);
    if server_dir.is_symlink() {
        std::fs::remove_file(&server_dir).map_err(|e| e.to_string())?;
    }
    std::fs::create_dir_all(&server_dir).map_err(|e| e.to_string())?;
    let dest = server_dir.join("llama-server");
    // A new file, never written through an older one a process may run.
    let _ = std::fs::remove_file(&dest);
    std::fs::copy(&program, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    if let Some(reply) = reply {
        std::fs::copy(reply, server_dir.join(SCRIPT)).map_err(|e| format!("{reply}: {e}"))?;
    }
    println!("{}", dest.display());
    for name in linked {
        println!("  linked {name}");
    }
    println!(
        "start the engine with ISONOMIC_BUNDLE_DIR={}",
        dir.display()
    );
    Ok(())
}

/// Build the stand-in and answer where cargo put it.
fn build(root: &Path) -> Result<PathBuf, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .current_dir(root)
        .args([
            "build",
            "--quiet",
            "--package",
            "test-support",
            "--bin",
            PROGRAM,
        ])
        .args(["--message-format=json-render-diagnostics"])
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("cargo build: {e}"))?;
    if !output.status.success() {
        return Err(format!("building {PROGRAM} failed"));
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|m| m["reason"] == "compiler-artifact" && m["target"]["name"] == PROGRAM)
        .find_map(|m| m["executable"].as_str().map(PathBuf::from))
        .ok_or_else(|| format!("cargo did not say where it built {PROGRAM}"))
}

/// Link every entry of `sidecars` but `own` and hidden ones into `dir`, replacing older
/// links; an entry `dir` already holds as a folder or file is left.
fn link_sidecars(sidecars: &Path, dir: &Path, own: &str) -> Result<Vec<String>, String> {
    let Ok(entries) = std::fs::read_dir(sidecars) else {
        return Ok(Vec::new());
    };
    let mut linked = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == own || name.starts_with('.') {
            continue;
        }
        let link = dir.join(&name);
        if link.is_symlink() {
            std::fs::remove_file(&link).map_err(|e| e.to_string())?;
        } else if link.exists() {
            continue;
        }
        std::os::unix::fs::symlink(entry.path(), &link)
            .map_err(|e| format!("{}: {e}", link.display()))?;
        linked.push(name);
    }
    linked.sort();
    Ok(linked)
}

/// The folder and the optional reply script; anything else is refused.
fn parse(args: &[String]) -> Result<(String, Option<String>), String> {
    let (mut dir, mut reply) = (None, None);
    for arg in args {
        if let Some(file) = arg.strip_prefix("--reply=") {
            if file.is_empty() || reply.replace(file.to_string()).is_some() {
                return Err("--reply takes one file, as --reply=<file>".into());
            }
        } else if arg.starts_with('-') {
            return Err(format!("unknown argument {arg}"));
        } else if dir.replace(arg.clone()).is_some() {
            return Err(format!("one folder only, and {arg} is a second"));
        }
    }
    Ok((dir.ok_or("no folder given")?, reply))
}

#[cfg(test)]
mod tests {
    use super::parse;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn the_folder_and_a_reply_are_read() {
        let read = parse(&args(&["out", "--reply=r.json"])).unwrap();
        assert_eq!(read, ("out".to_string(), Some("r.json".to_string())));
        assert_eq!(parse(&args(&["out"])).unwrap(), ("out".to_string(), None));
    }

    #[test]
    fn anything_else_is_refused() {
        for list in [
            &["out", "--reply", "r.json"][..],
            &["out", "--rpely=r.json"],
            &["out", "--reply="],
            &["out", "--reply=a", "--reply=b"],
            &["out", "more"],
            &["--reply=r.json"],
            &[],
        ] {
            assert!(parse(&args(list)).is_err(), "{list:?}");
        }
    }
}

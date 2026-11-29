// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The warm grant check reads nothing from disk (capsule issue 88). This
//! file holds one test that runs, so nothing else in its process reads
//! while it counts.
//!
//! The cost of a check is measured with:
//!
//!     cargo test --release -p identity --test permissions_warm -- --ignored --nocapture

mod support;

use std::time::Instant;

use isonomic_proto::agents::kits::{GrantAnswer, Remember};
use isonomic_proto::agents::AppId;
use isonomic_proto::permissions::FolderAccess;
use support::*;

/// A Capsule with one folder linked for reading and writing, and one
/// session approval; the three checks a files call makes, and their answers.
fn warmed() -> (World, identity::permissions::Permissions, String) {
    let world = World::new();
    let p = world.service().permissions();
    let held = link(&p, CHAT, &world.folder("Design"), FolderAccess::ReadWrite).unwrap();
    let design = held.folders[0].id.clone();
    let scope = folder_scope(&design);
    p.remember(
        &AppId::from(CHAT),
        &session("s1"),
        &WRITE,
        &scope,
        &Remember::Session,
    );
    (world, p, design)
}

fn round(p: &identity::permissions::Permissions, design: &str) {
    assert_eq!(check(p, CHAT, "s1", &READ, design), GrantAnswer::Allow);
    assert_eq!(check(p, CHAT, "s1", &WRITE, design), GrantAnswer::Allow);
    assert_eq!(check(p, CHAT, "s2", &WRITE, design), GrantAnswer::Ask);
    assert!(denied(check(p, CHAT, "s1", &READ, "folder-999")));
}

/// Bytes this process has asked the system to read, from the kernel's own
/// count. It includes every read call, from a file or a database page.
#[cfg(target_os = "linux")]
fn bytes_read() -> u64 {
    let io = std::fs::read_to_string("/proc/self/io").unwrap();
    let line = io.lines().find(|l| l.starts_with("rchar:")).unwrap();
    line["rchar:".len()..].trim().parse().unwrap()
}

#[test]
fn a_warm_check_reads_nothing_from_disk() {
    let (world, p, design) = warmed();
    round(&p, &design);
    // Reading the count is itself a read of a fixed size; measure it.
    #[cfg(target_os = "linux")]
    let (own, before) = {
        let first = bytes_read();
        let second = bytes_read();
        (second - first, second)
    };
    for _ in 0..1_000 {
        round(&p, &design);
    }
    #[cfg(target_os = "linux")]
    assert_eq!(bytes_read() - before, own, "a warm check read from disk");
    // And with the Capsule's files out of reach, the answers are the same:
    // nothing is opened either.
    let away = world.dir.path().join("capsule-away");
    std::fs::rename(world.capsule(), &away).unwrap();
    for _ in 0..10 {
        round(&p, &design);
    }
    std::fs::rename(&away, world.capsule()).unwrap();
}

#[test]
#[ignore = "a measurement, not a check"]
fn the_cost_of_a_grant_check() {
    let (_world, p, design) = warmed();
    let first = Instant::now();
    round(&p, &design);
    let cold = first.elapsed() / 4;
    let n = 100_000u32;
    let warm = Instant::now();
    for _ in 0..n {
        round(&p, &design);
    }
    let each = warm.elapsed() / (n * 4);
    println!(
        "grant check: first {:.1} µs, then {:.2} µs a check (allow, allow by session approval, ask, deny)",
        cold.as_secs_f64() * 1e6,
        each.as_secs_f64() * 1e6
    );
}

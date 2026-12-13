// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The planner on named cases: the design's worked example, each filter,
//! pins, unloading and the session's host.

mod common;

use common::*;
use mesh_plan::{
    default_reserve, fit, plan, Availability, Else, Fit, Keep, Memory, Pin, Plan, Power, Reason,
    Thermal, Where, GIB,
};

fn placed(plan: Plan) -> mesh_plan::Placement {
    match plan {
        Plan::Place(p) => p,
        other => panic!("expected a placement, got {other:?}"),
    }
}

fn reasons(plan: Plan) -> Vec<(String, Reason)> {
    match plan {
        Plan::Unavailable { reasons } => reasons,
        other => panic!("expected no placement, got {other:?}"),
    }
}

#[test]
fn the_default_reserve_is_eight_gib_or_a_quarter_and_nothing_when_dedicated() {
    assert_eq!(default_reserve(16 * GIB, false), 8 * GIB);
    assert_eq!(default_reserve(64 * GIB, false), 16 * GIB);
    assert_eq!(default_reserve(64 * GIB, true), 0);
}

#[test]
fn a_model_that_fits_only_the_desktop_goes_there() {
    // A 22.36 GB file needs about 27.4 GB: more than the laptop's budget
    // and the accelerator's 24 GB.
    let call = request("qwen-35b", 22_360_000_000);
    let hosts = [laptop(), desktop(), gpu_box()];
    assert_eq!(fit(&hosts[0], &call), Fit::NoFit);
    assert_eq!(fit(&hosts[2], &call), Fit::NoFit);
    let p = placed(plan(&call, &hosts));
    assert_eq!(p.host, "desktop");
    assert!(p.load && p.fetch && p.unload.is_empty());
}

#[test]
fn the_only_fit_asleep_answers_a_reason_per_host() {
    let call = request("qwen-35b", 22_360_000_000);
    let mut away = desktop();
    away.availability = Availability::Leaving;
    let got = reasons(plan(&call, &[laptop(), away, gpu_box()]));
    assert_eq!(
        got,
        vec![
            ("laptop".into(), Reason::NoFit),
            ("desktop".into(), Reason::Leaving),
            ("gpu".into(), Reason::NoFit),
        ]
    );
}

#[test]
fn of_two_hosts_that_fit_the_faster_one_wins_and_present_weights_break_a_near_tie() {
    let call = request("gemma-26b", 14_440_000_000);
    let (mut desk, mut gpu) = (desktop(), gpu_box());
    desk.rates.push(("gemma-26b".into(), rate(30.0)));
    gpu.rates.push(("gemma-26b".into(), rate(60.0)));
    assert_eq!(
        placed(plan(&call, &[laptop(), desk.clone(), gpu.clone()])).host,
        "gpu"
    );

    // Same speed: the host that already holds the weights saves a transfer.
    gpu.rates = desk.rates.clone();
    desk.weights.push("gemma-26b".into());
    let p = placed(plan(&call, &[laptop(), desk, gpu]));
    assert_eq!(p.host, "desktop");
    assert!(p.load && !p.fetch);
}

#[test]
fn a_loaded_instance_with_a_free_slot_wins_outright() {
    let call = request("small", 2 * GIB);
    let mut slow = desktop();
    slow.residents.push(resident("small", 3 * GIB));
    slow.rates.push(("small".into(), rate(1.0)));
    let mut fast = gpu_box();
    fast.weights.push("small".into());
    fast.rates.push(("small".into(), rate(500.0)));
    let p = placed(plan(&call, &[fast, slow]));
    assert_eq!(p.host, "desktop");
    assert!(!p.load && !p.wait);
}

#[test]
fn the_origin_is_preferred_for_small_and_latency_critical_calls() {
    let mut call = request("tiny", GIB);
    let mut here = laptop();
    here.power = Power::Mains;
    here.weights.push("tiny".into());
    let mut there = desktop();
    there.weights.push("tiny".into());
    assert_eq!(
        placed(plan(&call, &[here.clone(), there.clone()])).host,
        "laptop"
    );

    // A larger model, not latency-critical: no bonus, so the faster host
    // wins; marked latency-critical, the origin wins again.
    call = request("mid", 5 * GB);
    here.weights.push("mid".into());
    there.weights.push("mid".into());
    there.rates.push(("mid".into(), rate(15.0)));
    assert_eq!(
        placed(plan(&call, &[here.clone(), there.clone()])).host,
        "desktop"
    );
    call.latency_critical = true;
    assert_eq!(placed(plan(&call, &[here, there])).host, "laptop");
}

#[test]
fn each_filter_refuses_with_its_reason() {
    let call = request("m", GIB);
    type Change = Box<dyn Fn(&mut mesh_plan::Host)>;
    let cases: Vec<(Change, Reason)> = vec![
        (
            Box::new(|h| h.availability = Availability::Unreachable),
            Reason::Unreachable,
        ),
        (
            Box::new(|h| h.availability = Availability::Leaving),
            Reason::Leaving,
        ),
        (Box::new(|h| h.role = false), Reason::NoRole),
        (Box::new(|h| h.allowed = false), Reason::NotAllowed),
        (
            Box::new(|h| h.formats = vec!["other".into()]),
            Reason::NoRuntime,
        ),
        (Box::new(|h| h.power = Power::Battery), Reason::OnBattery),
        (Box::new(|h| h.power = Power::Unknown), Reason::OnBattery),
        (Box::new(|h| h.thermal = Thermal::Serious), Reason::Thermal),
        (Box::new(|h| h.thermal = Thermal::Critical), Reason::Thermal),
        (
            Box::new(|h| {
                h.pins.push((
                    "m".into(),
                    Pin {
                        place: Where::NotHere,
                        keep: Keep::OnDemand,
                        otherwise: Else::Auto,
                    },
                ))
            }),
            Reason::PinnedAway,
        ),
    ];
    for (change, reason) in cases {
        let mut h = desktop();
        change(&mut h);
        assert_eq!(reasons(plan(&call, &[h])), vec![("desktop".into(), reason)]);
    }
}

#[test]
fn battery_heat_and_unknowns_are_read_as_the_design_says() {
    let call = request("m", GIB);
    // A host on battery that serves on battery is a candidate.
    let mut h = desktop();
    h.power = Power::Battery;
    h.serve_on_battery = true;
    assert_eq!(placed(plan(&call, &[h])).host, "desktop");
    // The origin on battery still serves itself.
    assert_eq!(placed(plan(&call, &[laptop()])).host, "laptop");
    // Unknown heat is nominal; fair is allowed.
    for thermal in [Thermal::Unknown, Thermal::Fair] {
        let mut h = desktop();
        h.thermal = thermal;
        assert_eq!(placed(plan(&call, &[h])).host, "desktop");
    }
    // The origin needs no role and no allowance on itself.
    let mut me = laptop();
    me.role = false;
    me.allowed = false;
    assert_eq!(placed(plan(&call, &[me])).host, "laptop");
}

#[test]
fn a_processor_only_host_refuses_a_model_over_its_size_limit() {
    let call = request("m", 10 * GIB);
    let h = host(
        "cpu",
        Memory::Processor {
            free_bytes: 64 * GIB,
            max_model_bytes: Some(8 * GIB),
        },
        8 * GIB,
    );
    assert_eq!(
        reasons(plan(&call, &[h])),
        vec![("cpu".into(), Reason::NoFit)]
    );
}

#[test]
fn room_is_made_by_unloading_idle_unpinned_residents_longest_idle_first() {
    let call = request("big", 10 * GIB);
    let mut h = host(
        "gpu",
        Memory::Accelerator {
            free_bytes: 4 * GIB,
        },
        0,
    );
    let mut recent = resident("recent", 6 * GIB);
    recent.idle_secs = 60;
    let old = resident("old", 6 * GIB);
    let mut kept = resident("kept", 20 * GIB);
    kept.pinned = true;
    let mut working = resident("working", 20 * GIB);
    working.busy = true;
    let mut fresh = resident("fresh", 20 * GIB);
    fresh.fresh = true;
    h.residents = vec![recent, old, kept, working, fresh];
    let p = placed(plan(&call, &[h.clone()]));
    assert_eq!(p.unload, vec!["old".to_string(), "recent".to_string()]);

    // Without the two idle ones, nothing may be unloaded: no fit.
    h.residents.drain(..2);
    assert_eq!(
        reasons(plan(&call, &[h])),
        vec![("gpu".into(), Reason::NoFit)]
    );
}

#[test]
fn unified_memory_counts_residents_against_the_budget() {
    let call = request("m", 20 * GIB);
    let mut h = desktop();
    assert!(matches!(fit(&h, &call), Fit::Fits { ref unload } if unload.is_empty()));
    h.residents.push(resident("other", 30 * GIB));
    assert_eq!(
        fit(&h, &call),
        Fit::Fits {
            unload: vec!["other".into()]
        }
    );
}

#[test]
fn a_busy_instance_is_waited_for() {
    let call = request("m", GIB);
    let mut h = desktop();
    let mut r = resident("m", 2 * GIB);
    r.free_slot = false;
    h.residents.push(r);
    let p = placed(plan(&call, &[h]));
    assert!(p.wait && !p.load);
}

fn pin(place: Where, otherwise: Else) -> Pin {
    Pin {
        place,
        keep: Keep::Loaded,
        otherwise,
    }
}

#[test]
fn a_here_pin_takes_the_call_over_a_faster_host() {
    let call = request("m", GIB);
    let mut pinned = desktop();
    pinned.pins.push(("m".into(), pin(Where::Here, Else::Fail)));
    let mut fast = gpu_box();
    fast.residents.push(resident("m", 2 * GIB));
    let p = placed(plan(&call, &[fast, pinned]));
    assert_eq!(p.host, "desktop");
    assert!(p.pinned);
}

#[test]
fn a_pinned_host_away_fails_or_lets_the_planner_choose_as_its_pin_says() {
    let call = request("m", GIB);
    let mut away = desktop();
    away.availability = Availability::Leaving;
    away.pins.push(("m".into(), pin(Where::Here, Else::Fail)));
    assert_eq!(
        reasons(plan(&call, &[away.clone(), gpu_box()])),
        vec![
            ("desktop".into(), Reason::Leaving),
            ("gpu".into(), Reason::PinnedElsewhere),
        ]
    );
    away.pins = vec![("m".into(), pin(Where::Here, Else::Auto))];
    assert_eq!(placed(plan(&call, &[away, gpu_box()])).host, "gpu");
}

#[test]
fn the_session_keeps_its_host_while_it_is_loaded_there() {
    let mut call = request("m", GIB);
    let mut slow = desktop();
    slow.residents.push(resident("m", 2 * GIB));
    slow.rates.push(("m".into(), rate(1.0)));
    let mut fast = gpu_box();
    fast.residents.push(resident("m", 2 * GIB));
    fast.rates.push(("m".into(), rate(100.0)));
    assert_eq!(
        placed(plan(&call, &[slow.clone(), fast.clone()])).host,
        "gpu"
    );
    call.session_host = Some("desktop".into());
    assert_eq!(
        placed(plan(&call, &[slow.clone(), fast.clone()])).host,
        "desktop"
    );
    // Gone from there: the best host again.
    slow.residents.clear();
    assert_eq!(placed(plan(&call, &[slow, fast])).host, "gpu");
}

#[test]
fn nonsense_measurements_fall_back_to_the_defaults() {
    let call = request("m", GIB);
    let mut h = desktop();
    h.rates.push((
        "m".into(),
        mesh_plan::Rate {
            decode_per_sec: f64::NAN,
            load_secs: -1.0,
        },
    ));
    h.link = Some(mesh_plan::Link {
        rtt_ms: f64::INFINITY,
        bytes_per_sec: 0.0,
    });
    let p = placed(plan(&call, &[h]));
    assert!(p.key.secs.is_finite() && p.key.secs > 0.0);
}

#[test]
fn no_hosts_is_no_placement() {
    assert_eq!(reasons(plan(&request("m", GIB), &[])), vec![]);
}

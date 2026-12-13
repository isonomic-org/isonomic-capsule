// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The planner's promises, over generated hosts: a host that fails a
//! filter is never chosen; a pin is always honoured; adding a device never
//! makes the plan slower by the planner's own estimate; the order hosts are
//! given in does not matter; only idle, unpinned, settled residents are
//! unloaded.

mod common;

use mesh_plan::{
    filter, fit, plan, Availability, Else, Fit, Host, Keep, Link, Memory, Pin, Plan, Power, Rate,
    Request, Resident, Thermal, Where, GIB,
};
use proptest::prelude::*;

const MODELS: [&str; 3] = ["a", "b", "c"];

fn model() -> impl Strategy<Value = String> {
    prop::sample::select(&MODELS[..]).prop_map(String::from)
}

fn memory() -> impl Strategy<Value = Memory> {
    prop_oneof![
        (0..64u64).prop_map(|g| Memory::Accelerator {
            free_bytes: g * GIB
        }),
        (8..128u64, 50..100u64).prop_map(|(g, share)| Memory::Unified {
            total_bytes: g * GIB,
            working_set_bytes: g * GIB * share / 100,
        }),
        (0..64u64, prop::option::of(1..32u64)).prop_map(|(g, max)| Memory::Processor {
            free_bytes: g * GIB,
            max_model_bytes: max.map(|m| m * GIB),
        }),
    ]
}

fn resident() -> impl Strategy<Value = Resident> {
    (model(), 0..20u64, any::<[bool; 4]>(), 0..3600u64).prop_map(
        |(model, g, [pinned, busy, fresh, free_slot], idle_secs)| Resident {
            model,
            bytes: g * GIB,
            pinned,
            busy,
            fresh,
            idle_secs,
            free_slot,
        },
    )
}

fn pin() -> impl Strategy<Value = Pin> {
    (any::<bool>(), any::<bool>()).prop_map(|(here, fail)| Pin {
        place: if here { Where::Here } else { Where::NotHere },
        keep: Keep::OnDemand,
        otherwise: if fail { Else::Fail } else { Else::Auto },
    })
}

fn host(id: String, pins: bool) -> impl Strategy<Value = Host> {
    let availability = prop::sample::select(vec![
        Availability::Ready,
        Availability::Ready,
        Availability::Leaving,
        Availability::Unreachable,
    ]);
    let power = prop::sample::select(vec![Power::Mains, Power::Battery, Power::Unknown]);
    let thermal = prop::sample::select(vec![
        Thermal::Nominal,
        Thermal::Fair,
        Thermal::Serious,
        Thermal::Critical,
        Thermal::Unknown,
    ]);
    let pins = if pins {
        prop::collection::vec((model(), pin()), 0..2).boxed()
    } else {
        Just(Vec::new()).boxed()
    };
    (
        (availability, any::<[bool; 5]>(), power, thermal),
        (memory(), 0..16u64),
        prop::collection::vec(resident(), 0..3),
        pins,
        prop::collection::vec((model(), 0.0..200.0f64, 0.0..60.0f64), 0..3),
        prop::collection::vec(model(), 0..3),
        (0.0..50.0f64, 1e6..1e9f64),
    )
        .prop_map(
            move |(
                (availability, [origin, role, allowed, reads, on_battery], power, thermal),
                (memory, reserve),
                mut residents,
                pins,
                rates,
                weights,
                (rtt_ms, bytes_per_sec),
            )| {
                // One instance of a model per host.
                residents.sort_by(|a, b| a.model.cmp(&b.model));
                residents.dedup_by(|a, b| a.model == b.model);
                Host {
                    id: id.clone(),
                    origin,
                    availability,
                    role,
                    allowed,
                    formats: if reads { vec!["gguf".into()] } else { vec![] },
                    power,
                    serve_on_battery: on_battery,
                    thermal,
                    memory,
                    reserve_bytes: reserve * GIB,
                    residents,
                    pins,
                    rates: rates
                        .into_iter()
                        .map(|(m, d, l)| {
                            (
                                m,
                                Rate {
                                    decode_per_sec: d,
                                    load_secs: l,
                                },
                            )
                        })
                        .collect(),
                    weights,
                    link: (!origin).then_some(Link {
                        rtt_ms,
                        bytes_per_sec,
                    }),
                }
            },
        )
}

fn hosts(pins: bool) -> impl Strategy<Value = Vec<Host>> {
    (0..6usize).prop_flat_map(move |n| {
        (0..n)
            .map(|i| host(format!("h{i}"), pins))
            .collect::<Vec<_>>()
    })
}

fn request(session: bool) -> impl Strategy<Value = Request> {
    (model(), 1..40u64, any::<bool>(), 0..6usize).prop_map(move |(model, g, critical, s)| {
        let mut r = common::request(&model, g * GIB);
        r.latency_critical = critical;
        r.session_host = session.then(|| format!("h{s}"));
        r
    })
}

fn is_candidate(h: &Host, r: &Request) -> bool {
    filter(h, r).is_ok()
        && (h.resident(&r.model).is_some() || matches!(fit(h, r), Fit::Fits { .. }))
}

fn pinned(h: &Host, r: &Request, otherwise: Option<Else>) -> bool {
    h.pin(&r.model)
        .is_some_and(|p| p.place == Where::Here && otherwise.is_none_or(|o| p.otherwise == o))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn a_chosen_host_passes_every_filter_and_fits(hosts in hosts(true), r in request(true)) {
        if let Plan::Place(p) = plan(&r, &hosts) {
            let h = hosts.iter().find(|h| h.id == p.host).unwrap();
            prop_assert!(is_candidate(h, &r));
            for model in &p.unload {
                let resident = h.resident(model).unwrap();
                prop_assert!(!resident.pinned && !resident.busy && !resident.fresh);
                prop_assert_ne!(model, &r.model);
            }
        }
    }

    #[test]
    fn a_pin_is_always_honoured(hosts in hosts(true), r in request(true)) {
        let held = hosts.iter().any(|h| pinned(h, &r, None) && is_candidate(h, &r));
        let fail = hosts.iter().any(|h| pinned(h, &r, Some(Else::Fail)));
        match plan(&r, &hosts) {
            Plan::Place(p) => {
                let h = hosts.iter().find(|h| h.id == p.host).unwrap();
                prop_assert_eq!(pinned(h, &r, None), held);
                prop_assert_eq!(p.pinned, held);
                prop_assert!(held || !fail);
            }
            Plan::Unavailable { reasons } => {
                prop_assert!(!held);
                prop_assert_eq!(reasons.len(), hosts.len());
            }
        }
    }

    #[test]
    fn adding_a_device_never_makes_the_plan_slower(
        hosts in hosts(true),
        extra in host("extra".into(), false),
        r in request(false),
    ) {
        let before = plan(&r, &hosts);
        let mut more = hosts.clone();
        more.push(extra);
        let after = plan(&r, &more);
        if let Plan::Place(b) = before {
            let Plan::Place(a) = after else {
                return Err(TestCaseError::fail("a placement was lost"));
            };
            prop_assert!(a.key.order(&b.key).is_le());
        }
    }

    #[test]
    fn the_order_of_hosts_does_not_matter(hosts in hosts(true), r in request(true)) {
        let mut reversed = hosts.clone();
        reversed.reverse();
        let (a, b) = (plan(&r, &hosts), plan(&r, &reversed));
        match (a, b) {
            (Plan::Place(a), Plan::Place(b)) => prop_assert_eq!(a, b),
            (Plan::Unavailable { reasons: mut a }, Plan::Unavailable { reasons: mut b }) => {
                a.sort_by(|x, y| x.0.cmp(&y.0));
                b.sort_by(|x, y| x.0.cmp(&y.0));
                prop_assert_eq!(a, b);
            }
            (a, b) => return Err(TestCaseError::fail(format!("{a:?} against {b:?}"))),
        }
    }

    #[test]
    fn every_estimate_is_a_positive_finite_number(hosts in hosts(true), r in request(true)) {
        if let Plan::Place(p) = plan(&r, &hosts) {
            prop_assert!(p.key.secs.is_finite() && p.key.secs > 0.0);
        }
    }
}

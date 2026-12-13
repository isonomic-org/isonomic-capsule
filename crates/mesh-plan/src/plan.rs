// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The plan for one call: filter every host, fit the candidates, honour
//! pins, keep the session's host, then take the best score.

use crate::budget::{fit, Fit};
use crate::score::{score, Key};
use crate::{Availability, Else, Host, Power, Reason, Request, Thermal, Where};

/// Where the call goes, and what the host does first.
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    /// The host's device key fingerprint.
    pub host: String,
    /// A new instance is loaded there; `false` uses one already loaded.
    pub load: bool,
    /// The host fetches the weights first.
    pub fetch: bool,
    /// The loaded instance has no free slot: the call waits its turn.
    pub wait: bool,
    /// Residents the host unloads to make room, in order.
    pub unload: Vec<String>,
    /// A `Here` pin chose this host.
    pub pinned: bool,
    /// The planner's estimate for this host.
    pub key: Key,
}

/// The answer of [`plan`].
#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    Place(Placement),
    /// No host can serve the call: why not, for each host, in the order
    /// given.
    Unavailable {
        reasons: Vec<(String, Reason)>,
    },
}

/// Whether `host` may serve `request` at all, before memory is looked at.
pub fn filter(host: &Host, request: &Request) -> Result<(), Reason> {
    match host.availability {
        Availability::Ready => {}
        Availability::Leaving => return Err(Reason::Leaving),
        Availability::Unreachable => return Err(Reason::Unreachable),
    }
    if !host.origin {
        if !host.role {
            return Err(Reason::NoRole);
        }
        if !host.allowed {
            return Err(Reason::NotAllowed);
        }
    }
    if !host.formats.contains(&request.format) {
        return Err(Reason::NoRuntime);
    }
    if !host.origin && host.power != Power::Mains && !host.serve_on_battery {
        return Err(Reason::OnBattery);
    }
    if host.thermal.effective() >= Thermal::Serious {
        return Err(Reason::Thermal);
    }
    if host
        .pin(&request.model)
        .is_some_and(|p| p.place == Where::NotHere)
    {
        return Err(Reason::PinnedAway);
    }
    Ok(())
}

/// The placement on `host`, or why there is none.
fn candidate(host: &Host, request: &Request) -> Result<Placement, Reason> {
    filter(host, request)?;
    let pinned = host
        .pin(&request.model)
        .is_some_and(|p| p.place == Where::Here);
    if let Some(resident) = host.resident(&request.model) {
        return Ok(Placement {
            host: host.id.clone(),
            load: false,
            fetch: false,
            wait: !resident.free_slot,
            unload: Vec::new(),
            pinned,
            key: score(host, request, 0),
        });
    }
    match fit(host, request) {
        Fit::NoFit => Err(Reason::NoFit),
        Fit::Fits { unload } => Ok(Placement {
            host: host.id.clone(),
            load: true,
            fetch: !host.has_weights(&request.model),
            wait: false,
            key: score(host, request, unload.len()),
            unload,
            pinned,
        }),
    }
}

/// The best of `placements`: lowest key, then the host id, so the answer
/// never depends on the order hosts were given in.
fn best(placements: Vec<Placement>) -> Option<Placement> {
    placements
        .into_iter()
        .min_by(|a, b| a.key.order(&b.key).then_with(|| a.host.cmp(&b.host)))
}

/// Plan one call over `hosts`, which include the origin itself.
///
/// - A host whose pin says `Here` takes the call when it can. When no such
///   host can and any of their pins says `Fail`, nothing serves it.
/// - Otherwise the session's host keeps the call while it is a candidate
///   with the model loaded.
/// - Otherwise the best score wins.
pub fn plan(request: &Request, hosts: &[Host]) -> Plan {
    let results: Vec<(&Host, Result<Placement, Reason>)> =
        hosts.iter().map(|h| (h, candidate(h, request))).collect();
    let pinned_here = |h: &Host| {
        h.pin(&request.model)
            .is_some_and(|p| p.place == Where::Here)
    };
    let refused = |results: &[(&Host, Result<Placement, Reason>)], others: Option<Reason>| {
        let reasons = results
            .iter()
            .map(|(h, r)| {
                let reason = match (r, others) {
                    (Err(reason), _) => *reason,
                    (Ok(_), Some(other)) => other,
                    // Unreachable: a host that is a candidate is placed.
                    (Ok(_), None) => Reason::NoFit,
                };
                (h.id.clone(), reason)
            })
            .collect();
        Plan::Unavailable { reasons }
    };

    let any_pin = results.iter().any(|(h, _)| pinned_here(h));
    let pool: Vec<Placement> = if any_pin {
        let held: Vec<Placement> = results
            .iter()
            .filter(|(h, _)| pinned_here(h))
            .filter_map(|(_, r)| r.as_ref().ok().cloned())
            .collect();
        if !held.is_empty() {
            held
        } else if results.iter().any(|(h, _)| {
            h.pin(&request.model)
                .is_some_and(|p| p.place == Where::Here && p.otherwise == Else::Fail)
        }) {
            return refused(&results, Some(Reason::PinnedElsewhere));
        } else {
            results
                .iter()
                .filter(|(h, _)| !pinned_here(h))
                .filter_map(|(_, r)| r.as_ref().ok().cloned())
                .collect()
        }
    } else {
        results
            .iter()
            .filter_map(|(_, r)| r.as_ref().ok().cloned())
            .collect()
    };

    if let Some(session) = &request.session_host {
        if let Some(kept) = pool.iter().find(|p| p.host == *session && !p.load) {
            return Plan::Place(kept.clone());
        }
    }
    match best(pool) {
        Some(placement) => Plan::Place(placement),
        None => refused(&results, None),
    }
}

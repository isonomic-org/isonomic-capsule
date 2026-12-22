// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Placement planner for the compute mesh: on which of the person's own
//! devices a whole model should run for one call.
//!
//! Pure: no I/O, no clock, no randomness. The engine where the work starts
//! (the origin) builds a [`Host`] for itself and for every host it can see
//! from the capacity records it holds, then asks [`plan`]. The chosen host
//! still admits or refuses on its own; the plan is a proposal it trusts in
//! nothing. On a refusal the origin plans again without that host.
//!
//! Three steps, in order:
//!
//! 1. **Filter** ([`filter`]): a host is a candidate only when it is
//!    reachable and ready, gives the origin the role the work needs, is
//!    allowed by the origin's person for model calls, reads the model's
//!    format, is on mains (or is the origin, or serves on battery), runs
//!    below `serious` heat, and has not pinned the model away.
//! 2. **Fit** ([`fit`]): the memory the instance needs is within the
//!    host's budget, counting idle residents it may unload.
//! 3. **Score** ([`score`]): an estimate in seconds of serving the call
//!    there, lowest first, behind one rule that comes before speed: an
//!    instance already loaded with a free slot wins outright.
//!
//! A pin set at a host is always honoured. Splitting one model across
//! devices is not planned here.

mod budget;
mod plan;
mod score;
mod types;

pub use budget::{default_reserve, fit, Fit};
pub use plan::{filter, plan, Placement, Plan};
pub use score::{score, Key};
pub use types::{
    Availability, Else, Host, Keep, Link, Memory, Pin, Power, Rate, Reason, Request, Resident,
    Thermal, Where,
};

/// One gibibyte.
pub const GIB: u64 = 1 << 30;

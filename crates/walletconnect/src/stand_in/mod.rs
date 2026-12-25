// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A relay and a phone wallet on this computer, for tests: nothing here
//! touches the network. Built only with the `stand-in` feature.

mod phone;
mod relay;

pub use phone::{Phone, Reply, Seen, Signer};
pub use relay::{Published, StandInRelay};

// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The `system` calls that need nothing of the connection they arrive on:
//! status, logs, profile and retry. Subscribing and shutting down stay with
//! the connection, which holds their subscription and its lifetime.

use isonomic_proto::{Call, ErrorCode, Outcome, Reply, WireError};

use crate::System;

const DEFAULT_LOG_LINES: usize = 50;

/// A call answered here, or handed back to the connection.
pub(crate) enum Answered {
    Done(Outcome),
    Other(Call),
}

/// Answer `call` if it is one of these; hand it back otherwise.
pub(crate) fn answer(system: &dyn System, call: Call) -> Answered {
    let outcome = match call {
        Call::SystemStatus => Outcome::Result(Reply::Status(system.status())),
        Call::SystemLogs { service, limit } => {
            let limit = limit.map(|n| n as usize).unwrap_or(DEFAULT_LOG_LINES);
            match system.logs(&service, limit) {
                Some(lines) => Outcome::Result(Reply::Logs { service, lines }),
                None => Outcome::Error(unknown_service(&service)),
            }
        }
        Call::SystemProfile => Outcome::Result(Reply::Profile(system.profile())),
        Call::SystemRetry { service } => match system.retry(&service) {
            Ok(()) => Outcome::Result(Reply::Retrying {}),
            Err(error) => Outcome::Error(error),
        },
        other => return Answered::Other(other),
    };
    Answered::Done(outcome)
}

/// No service by that name.
pub fn unknown_service(service: &str) -> WireError {
    WireError::new(
        ErrorCode::UnknownService,
        format!("no service named {service}"),
    )
}

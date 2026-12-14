// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Fit: whether a new instance of the model fits a host's budget, and what
//! idle residents it would unload to make room.
//!
//! | Host memory | Budget |
//! | --- | --- |
//! | Separate accelerator memory | Free accelerator memory less 5 % |
//! | Unified memory | The smaller of the working-set limit and total memory less the reserve, less what residents use |
//! | No accelerator | Free memory less the reserve; only for models within the profile's size limit |
//!
//! A resident may be unloaded when it is not pinned, has no call in flight
//! or waiting, and is not fresh. The longest idle goes first.

use crate::{Host, Memory, Request, GIB};

/// The reserve a host keeps for its person's own programs by default: the
/// larger of 8 GiB and a quarter of its memory, or nothing on a dedicated
/// device.
pub fn default_reserve(total_bytes: u64, dedicated: bool) -> u64 {
    if dedicated {
        0
    } else {
        (8 * GIB).max(total_bytes / 4)
    }
}

/// The answer of [`fit`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fit {
    /// It fits once these residents are unloaded (often none).
    Fits {
        unload: Vec<String>,
    },
    NoFit,
}

/// Bytes free for a new instance before anything is unloaded, and whether
/// unloading a resident gives its bytes back to that budget. `None` when
/// the model is over the host's size limit.
fn base(host: &Host, request: &Request) -> Option<u64> {
    match host.memory {
        Memory::Accelerator { free_bytes } => Some(free_bytes - free_bytes / 20),
        Memory::Unified {
            total_bytes,
            working_set_bytes,
        } => {
            let used: u64 = host.residents.iter().map(|r| r.bytes).sum();
            Some(
                working_set_bytes
                    .min(total_bytes.saturating_sub(host.reserve_bytes))
                    .saturating_sub(used),
            )
        }
        Memory::Processor {
            free_bytes,
            max_model_bytes,
        } => {
            if max_model_bytes.is_some_and(|max| request.size_bytes > max) {
                return None;
            }
            Some(free_bytes.saturating_sub(host.reserve_bytes))
        }
    }
}

/// What unloading `bytes` of residents adds to the budget.
fn freed(host: &Host, bytes: u64) -> u64 {
    match host.memory {
        // Free accelerator memory grows by what is unloaded, still less 5 %.
        Memory::Accelerator { .. } => bytes - bytes / 20,
        Memory::Unified { .. } | Memory::Processor { .. } => bytes,
    }
}

/// Whether a new instance for `request` fits `host`.
pub fn fit(host: &Host, request: &Request) -> Fit {
    let Some(budget) = base(host, request) else {
        return Fit::NoFit;
    };
    if request.need_bytes <= budget {
        return Fit::Fits { unload: Vec::new() };
    }
    let mut idle: Vec<_> = host
        .residents
        .iter()
        .filter(|r| !r.pinned && !r.busy && !r.fresh && r.model != request.model)
        .collect();
    idle.sort_by(|a, b| {
        b.idle_secs
            .cmp(&a.idle_secs)
            .then_with(|| a.model.cmp(&b.model))
    });
    let mut unload = Vec::new();
    let mut released = 0u64;
    for resident in idle {
        released = released.saturating_add(resident.bytes);
        unload.push(resident.model.clone());
        if request.need_bytes <= budget.saturating_add(freed(host, released)) {
            return Fit::Fits { unload };
        }
    }
    Fit::NoFit
}

// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! `sessions.cancel`: stop a session's running turn.
//!
//! Waking the replies in flight, and the wait the next reply makes for the
//! stopped one's slot, are shared by every session on the model server. So
//! only the cancel of a session the caller may drive, with a turn open, sets
//! them off. A session that does not exist, or belongs to another app,
//! answers not found and touches nothing.

use harness_core::SessionId;
use harness_host::{Caller, Host, HostError};

use gateway::Gateway;

/// Cancel `session`'s running turn for `who`.
pub(crate) async fn cancel(
    host: &Host,
    gateway: Option<&Gateway>,
    who: &Caller,
    session: &SessionId,
) -> Result<(), HostError> {
    // Not found for a session the caller cannot see: nothing else runs.
    let running = host.open_session(who, session).await?.turn_open.is_some();
    host.cancel(who, session).await?;
    if running {
        // The reply's own stop flag is set: wake it, so it drops its
        // request now and frees the model server's slot.
        if let Some(gateway) = gateway {
            gateway.reply_stopped();
        }
    }
    Ok(())
}

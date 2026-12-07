// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The remote-model rule, held at every turn. A session's model is checked
//! when the session is created; a remote model is checked again each time
//! a turn begins (`sessions.send`, `sessions.continue`), against the
//! manifest of the app that owns the session as it stands at that moment.
//! An app whose manifest no longer allows remote models gets no further
//! turn on one, on the sessions it already has as on new ones.
//!
//! The model client itself calls the gateway as the engine: a model
//! request does not say which session it is for. So the rule is held
//! here, where the caller and the session are both known.

use gateway::Gateway;
use harness_core::SessionId;
use harness_host::{Caller, Host};
use isonomic_proto::{ErrorCode, Manifest, WireError};

use crate::EngineScopes;

/// The owner of a session the window made for the person itself.
const SHELL: &str = "shell";

/// May a turn begin on `session`? Refuses, as for a model that does not
/// exist, when the session runs on a connected provider's model (its
/// reply model or its title model) and its app may not use remote models.
/// A session on local models passes without a look at any manifest.
pub(crate) async fn check(
    host: &Host,
    gateway: Option<&Gateway>,
    scopes: Option<&EngineScopes>,
    manifest: Option<&Manifest>,
    who: &Caller,
    session: &SessionId,
) -> Result<(), WireError> {
    let Some(gateway) = gateway else {
        return Ok(());
    };
    if gateway.providers().is_none() {
        return Ok(());
    }
    // A session the caller cannot reach is the host's to answer.
    let Ok(snapshot) = host.open_session(who, session).await else {
        return Ok(());
    };
    let summary = snapshot.summary;
    let preset = host.get_preset(who, &summary.preset.id).await;
    let preset = preset.ok().and_then(|stored| stored.preset);
    // The model picked for the session replaces its preset's reply model;
    // the preset's title model runs either way.
    let reply = match summary.model {
        Some(picked) => Some(picked),
        None => preset.as_ref().map(|p| p.model.id.clone()),
    };
    let title = preset.and_then(|p| p.model.title_model);
    let remote: Vec<String> = reply
        .into_iter()
        .chain(title)
        .map(|name| name.trim().to_string())
        .filter(|name| gateway.remote_info(name).is_some())
        .collect();
    if remote.is_empty() {
        return Ok(());
    }
    let owner = summary.app.as_str();
    let approved;
    let manifest = match manifest {
        // An app reaches its own sessions only.
        Some(manifest) => manifest,
        // The window, on the person's own session.
        None if owner == SHELL => return Ok(()),
        // The window, on an app's session: the app's rule still holds.
        None => {
            let Some(scopes) = scopes else {
                return Ok(());
            };
            approved = scopes.manifest_of(owner);
            match &approved {
                Some(manifest) => manifest,
                None => {
                    let message = format!("no model {}", remote[0]);
                    return Err(WireError::new(ErrorCode::UnknownModel, message));
                }
            }
        }
    };
    for name in &remote {
        gateway.check_session_model(Some(manifest), name)?;
    }
    Ok(())
}

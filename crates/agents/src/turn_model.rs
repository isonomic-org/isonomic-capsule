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

use crate::{convert, EngineScopes};

/// The owner of a session the window made for the person itself.
const SHELL: &str = "shell";

fn unknown(model: &str) -> WireError {
    WireError::new(ErrorCode::UnknownModel, format!("no model {model}"))
}

/// May a turn begin on `session`? Refuses, as for a model that does not
/// exist, when the session runs on a connected provider's model (its
/// reply model or its title model) and its app may not use remote models.
/// A session on local models passes without a look at any manifest.
///
/// What cannot be decided is refused: a session that cannot be opened, a
/// preset that cannot be read, an app whose manifest cannot be looked up.
/// A name counts as remote by its shape as well as by a provider's
/// listing ([`Gateway::may_be_remote`]), so a provider connected again
/// between this check and the model call opens no gap.
pub(crate) async fn check(
    host: &Host,
    gateway: Option<&Gateway>,
    scopes: Option<&EngineScopes>,
    manifest: Option<&Manifest>,
    who: &Caller,
    session: &SessionId,
) -> Result<(), WireError> {
    // Without a gateway, or one that serves no providers, no model call
    // can reach a provider.
    let Some(gateway) = gateway else {
        return Ok(());
    };
    if gateway.providers().is_none() {
        return Ok(());
    }
    // The host's own answer for a session the caller cannot reach.
    let snapshot = host.open_session(who, session).await;
    let summary = snapshot.map_err(convert::error)?.summary;
    let stored = host.get_preset(who, &summary.preset.id).await;
    let Some(preset) = stored.map_err(convert::error)?.preset else {
        let message = "the session's preset cannot be read";
        return Err(WireError::new(ErrorCode::InvalidPreset, message));
    };
    // The model picked for the session replaces its preset's reply model;
    // the preset's title model runs either way.
    let reply = summary.model.unwrap_or(preset.model.id);
    let remote: Vec<String> = std::iter::once(reply)
        .chain(preset.model.title_model)
        .map(|name| name.trim().to_string())
        .filter(|name| gateway.may_be_remote(name))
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
        // The window, on an app's session: the app's rule still holds,
        // and an app that cannot be looked up gets no remote model.
        None => {
            approved = scopes.and_then(|scopes| scopes.manifest_of(owner));
            approved.as_ref().ok_or_else(|| unknown(&remote[0]))?
        }
    };
    for name in &remote {
        gateway.check_remote_model(Some(manifest), name)?;
    }
    Ok(())
}

/// The manifest's rule for one model an app names (none for the shell).
pub(crate) fn manifest_rule(manifest: Option<&Manifest>, id: &str) -> Result<(), WireError> {
    let Some(m) = manifest else { return Ok(()) };
    let app = isonomic_proto::auth::Caller::App {
        id: &m.id,
        capabilities: &m.capabilities,
    };
    isonomic_proto::auth::authorize_model(app, id, false)
}

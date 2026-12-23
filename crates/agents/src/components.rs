// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The components text an app sends on `sessions.create`: what each
//! component it draws is for. The host records it in the session's log and
//! puts it in the system text while the session offers a display or an ask
//! tool, so it holds over a restart and for a fork.
//!
//! The host's set also names the components the app draws, and offers no
//! other. The wire carries the text alone, so the set names everything the
//! preset lists: a text changes what the model reads, never what it is
//! offered.

use harness_core::components::Components;
use harness_core::PresetId;
use harness_host::{Caller, Host};
use isonomic_proto::agents::components::{check, check_sections};
use isonomic_proto::WireError;

/// The set a session of `preset` is created with, for the `text` sent. A
/// blank text is none. A preset the host cannot use is refused by the host
/// as it creates the session.
pub(crate) async fn set(
    host: &Host,
    who: &Caller,
    preset: &PresetId,
    text: Option<String>,
) -> Result<Option<Components>, WireError> {
    let Some(text) = text else { return Ok(None) };
    check(&text)?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    let stored = host.get_preset(who, preset).await.ok();
    let mut set = Components {
        catalog: Some(text),
        ..Default::default()
    };
    if let Some(preset) = stored.and_then(|s| s.preset) {
        set.show = [preset.display.tools, preset.display.found].concat();
        set.ask = [preset.ask.tools, preset.ask.found].concat();
    }
    Ok(Some(set))
}

/// Refuse a preset with a prompt section of the id the engine keeps for
/// this text. The persona's section is not one the preset wrote.
pub(crate) fn check_preset(preset: &harness_preset::Preset) -> Result<(), WireError> {
    let ids = preset.prompt.iter().map(|s| s.id.as_str());
    check_sections(ids.filter(|id| *id != "persona"))
}

// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The one switch for remote models. While it is off, no chat is opened on
//! a provider's model and no session is made on one (`remote_disabled`).
//! Remote models stay listed, and providers can still be tested and
//! changed, so the window can show them as off. Turning it off ends every
//! remote reply still being written, at once: each one's stream watches the
//! switch and drops its request, so the provider is cut off. On the wire
//! such a reply ends as cancelled.
//!
//! The person's choice ([`Gateway::choose_remote_models`]) is kept with the
//! providers and holds after a restart; until they choose, it is on. The
//! engine also reads [`REMOTE_MODELS_ENV`] once at start
//! ([`remote_models_from`]), which turns it off for that run.

use futures_util::StreamExt;
use isonomic_proto::{ErrorCode, WireError};
use isonomic_provider::{ChatStream, GatewayError};
use tokio::sync::watch;

use crate::Gateway;

/// The environment variable that turns remote models off at engine start:
/// `off` (or `0`, `false`, `no`).
pub const REMOTE_MODELS_ENV: &str = "ISONOMIC_REMOTE_MODELS";

/// Why a remote model cannot be used while the switch is off.
pub const REMOTE_OFF: &str = "Remote models are turned off on this computer. \
                              Turn them on, or pick a model that runs on this computer.";

/// Why a remote reply ended part way.
pub const REMOTE_ENDED: &str = "Remote models were turned off, so this reply was stopped.";

/// Whether remote models start on, from the value of
/// [`REMOTE_MODELS_ENV`]. Unset or empty is on, as are `on`, `1`, `true`
/// and `yes`; `off`, `0`, `false` and `no` are off. Any other value is
/// off too: a switch meant to keep conversations on this computer does
/// not fail open on a typo.
pub fn remote_models_from(value: Option<&str>) -> bool {
    let Some(value) = value else { return true };
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "" | "on" | "1" | "true" | "yes"
    )
}

/// The refusal of a remote model while the switch is off.
fn off() -> WireError {
    WireError::new(ErrorCode::RemoteDisabled, REMOTE_OFF)
}

/// Whether `error` is the switch ending a reply.
pub(crate) fn ended_by_switch(error: &GatewayError) -> bool {
    matches!(error, GatewayError::Unavailable(why) if why == REMOTE_ENDED)
}

/// The switch: `true` while remote models may be used.
pub(crate) fn new_switch() -> watch::Sender<bool> {
    watch::Sender::new(true)
}

/// Resolves once the switch is off; never, should the gateway be gone.
pub(crate) async fn turned_off(on: &mut watch::Receiver<bool>) -> Result<(), ()> {
    let off = on.wait_for(|on| !*on).await.is_ok();
    match off {
        true => Ok(()),
        false => std::future::pending().await,
    }
}

/// `stream`, ended with [`REMOTE_ENDED`] when the switch goes off. The
/// provider's stream is dropped then, and with it the request.
pub(crate) fn until_off(stream: ChatStream, on: watch::Receiver<bool>) -> ChatStream {
    let state = Some((stream, on));
    Box::pin(futures_util::stream::unfold(state, |state| async move {
        let (mut stream, mut on) = state?;
        tokio::select! {
            biased;
            Ok(()) = turned_off(&mut on) => {
                drop(stream);
                capsule_core::log::line("remote models: a reply was stopped by the switch");
                Some((Err(GatewayError::Unavailable(REMOTE_ENDED.into())), None))
            }
            item = stream.next() => item.map(|item| (item, Some((stream, on)))),
        }
    }))
}

impl Gateway {
    /// Start with remote models on or off.
    pub fn with_remote_models(self, on: bool) -> Self {
        self.remote_on.send_replace(on);
        self
    }

    /// The person's choice, from Settings: kept first, then followed, so
    /// it holds after a restart. A choice that could not be kept is an
    /// error and changes nothing, except that turning remote models off
    /// always holds for this run.
    pub fn choose_remote_models(&self, on: bool) -> Result<(), WireError> {
        let kept = match self.providers() {
            Some(providers) => providers.keep_remote(on, || self.set_remote_models(on)),
            None => Err("the list of providers could not be read".to_string()),
        };
        kept.map_err(|why| {
            let mut message = format!("the choice could not be saved: {why}");
            if !on {
                self.set_remote_models(false);
                message.push_str("; remote models are off until the engine restarts");
            }
            WireError::new(ErrorCode::Internal, message)
        })
    }

    /// The switch, and each later turn of it.
    pub fn remote_models_state(&self) -> watch::Receiver<bool> {
        self.remote_on.subscribe()
    }

    /// Turn remote models on or off for this run. Off ends every remote
    /// reply still being written.
    pub fn set_remote_models(&self, on: bool) {
        let was = self.remote_on.send_replace(on);
        if was != on {
            let state = if on { "on" } else { "off" };
            capsule_core::log::line(&format!("remote models: turned {state}"));
        }
    }

    /// Whether remote models may be used now.
    pub fn remote_models_on(&self) -> bool {
        *self.remote_on.borrow()
    }

    /// Refuse while the switch is off.
    pub(crate) fn remote_switch_on(&self) -> Result<(), WireError> {
        match self.remote_models_on() {
            true => Ok(()),
            false => Err(off()),
        }
    }

    /// Open the provider's stream with `open`, unless the switch is off or
    /// goes off first; the stream then ends when the switch goes off.
    pub(crate) async fn switched<F>(&self, open: F) -> Result<ChatStream, WireError>
    where
        F: std::future::Future<Output = Result<ChatStream, GatewayError>>,
    {
        let mut on = self.remote_on.subscribe();
        if !*on.borrow_and_update() {
            return Err(off());
        }
        let stream = tokio::select! {
            biased;
            Ok(()) = turned_off(&mut on) => return Err(off()),
            stream = open => stream.map_err(crate::failure)?,
        };
        Ok(until_off(stream, on))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_variable_turns_remote_models_off() {
        for on in [
            None,
            Some(""),
            Some("on"),
            Some("1"),
            Some(" TRUE "),
            Some("yes"),
        ] {
            assert!(remote_models_from(on), "{on:?}");
        }
        for off in ["off", "OFF", " off\n", "0", "false", "no", "disabled", "of"] {
            assert!(!remote_models_from(Some(off)), "{off:?}");
        }
    }
}

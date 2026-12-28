// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The sign-in service a build was given ([`crate::built_in`]), asked
//! when a sign-in first needs it rather than when the engine starts. An
//! engine started offline, or before the service answers, signs in once
//! it is reachable, without being started again.

use std::sync::{Arc, Mutex, PoisonError};

use iam_email_login::{HostedService, Service as EmailService, Unreachable};

use crate::built_in::SignInService;

/// Connects to the service on the first call, and again on the next call
/// after a failed one. Clones share the connection.
#[derive(Clone)]
pub(super) struct OnFirstUse {
    given: SignInService,
    at: Arc<Mutex<Option<HostedService>>>,
}

impl OnFirstUse {
    pub(super) fn new(given: SignInService) -> Self {
        Self {
            given,
            at: Arc::default(),
        }
    }

    /// The service, asked first whether it takes this build's key and is
    /// the one it says. Why not is logged; the address is, the key is not.
    fn connected(&self) -> Result<HostedService, Unreachable> {
        let mut at = self.at.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(service) = &*at {
            return Ok(service.clone());
        }
        let SignInService { url, key } = self.given;
        let service = HostedService::connect(url, key).map_err(|e| {
            capsule_core::log::line(&format!(
                "sign-in: the sign-in service at {url} is not taken ({e}); trying again at the next sign-in"
            ));
            Unreachable
        })?;
        *at = Some(service.clone());
        Ok(service)
    }
}

impl EmailService for OnFirstUse {
    fn call(&mut self, request: &[u8]) -> Result<Vec<u8>, Unreachable> {
        self.connected()?.call(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_asked_before_a_call_and_a_failure_is_tried_again() {
        // Nothing answers here, and the address is not https: refused
        // before anything is sent.
        let given = SignInService {
            url: "http://127.0.0.1:1",
            key: "k",
        };
        let mut service = OnFirstUse::new(given);
        assert!(service.at.lock().unwrap().is_none());
        assert_eq!(service.call(b"request"), Err(Unreachable));
        assert!(service.at.lock().unwrap().is_none());
        assert_eq!(service.clone().call(b"request"), Err(Unreachable));
    }
}

// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! How the engine starts and reaches servers.

use std::sync::Arc;

use capsule_core::clock::{Clock, SystemClock};

use crate::inbox::Elicitation;
use crate::{catalogue, http, SignInListener};

/// How the engine starts and reaches servers.
#[derive(Clone)]
pub struct Options {
    /// The whole environment a local server starts with.
    pub child_env: Vec<(String, String)>,
    /// The HTTP client for remote servers and sign-ins.
    pub client: reqwest::Client,
    /// The known servers (by default, the built-in ones).
    pub catalogue: catalogue::Catalogue,
    /// The clock a sign-in's end, a refresh's retry and a new connection's
    /// id are read on.
    pub clock: Arc<dyn Clock>,
    /// The port of the sign-in page for a registered client whose
    /// redirect is `loopback-fixed`, from the engine's configuration.
    pub sign_in_port: Option<u16>,
    /// A listener already bound for that page, used in place of binding
    /// `sign_in_port`: for an engine handed its port bound, and for tests.
    pub sign_in_listener: Option<SignInListener>,
    /// Who puts a server's questions to the person (`elicitation/create`).
    /// `None`: the engine does not say it can, and a server that asks
    /// anyway is told the method is not there.
    pub elicitation: Option<Arc<dyn Elicitation>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            child_env: Vec::new(),
            client: http::client(),
            catalogue: catalogue::Catalogue::builtin(),
            clock: Arc::new(SystemClock),
            sign_in_port: None,
            sign_in_listener: None,
            elicitation: None,
        }
    }
}

impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options")
            .field("child_env", &self.child_env)
            .field("catalogue", &self.catalogue)
            .field("sign_in_port", &self.sign_in_port)
            .field("sign_in_listener", &self.sign_in_listener)
            .field("elicitation", &self.elicitation.is_some())
            .finish_non_exhaustive()
    }
}

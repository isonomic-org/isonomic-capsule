// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The environment handed to a supervised child. It lives in `capsule-core`
//! (`capsule_core::env`), so the sandbox uses the same allow-list without
//! depending on the supervisor; the names stay here too.

pub use capsule_core::env::{ChildEnv, SYSTEM_PATH};

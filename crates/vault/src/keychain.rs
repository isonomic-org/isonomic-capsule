// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Mac login keychain, as generic passwords under a service, each
//! named by an account. The service and account names are the ones each
//! store has always used; renaming one would lose the secrets an install
//! already keeps, so a test pins them.

/// The login keychain under one service, a name prefixed to each account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keychain {
    service: &'static str,
    prefix: &'static str,
}

impl Keychain {
    /// Connections' secrets and the remote model providers' keys.
    pub const CONNECTIONS: Keychain = Keychain {
        service: "com.isonomic.connections",
        prefix: "",
    };

    /// The ID's recovery seed: the identity library's own service and name
    /// prefix, beside the keys its key store keeps there.
    pub const IDENTITY: Keychain = Keychain {
        service: "isonomic-id",
        prefix: "isonomic-id:",
    };

    /// The keychain service the secrets are under.
    pub fn service(&self) -> &'static str {
        self.service
    }

    /// The keychain account a secret named `name` is kept as.
    pub fn account(&self, name: &str) -> String {
        format!("{}{name}", self.prefix)
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };

    use super::Keychain;
    use crate::Vault;

    /// errSecItemNotFound: nothing kept under that name.
    const NOT_FOUND: i32 = -25300;

    impl Vault for Keychain {
        fn get(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
            match get_generic_password(self.service, &self.account(name)) {
                Ok(value) => Ok(Some(value)),
                Err(e) if e.code() == NOT_FOUND => Ok(None),
                Err(e) => Err(e.to_string()),
            }
        }

        fn set(&self, name: &str, value: &[u8]) -> Result<(), String> {
            // Replaces an existing item.
            set_generic_password(self.service, &self.account(name), value)
                .map_err(|e| e.to_string())
        }

        fn delete(&self, name: &str) -> Result<(), String> {
            match delete_generic_password(self.service, &self.account(name)) {
                Ok(()) => Ok(()),
                Err(e) if e.code() == NOT_FOUND => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        }
    }
}

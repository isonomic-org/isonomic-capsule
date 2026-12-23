// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use sha2::{Digest, Sha256};

/// Apps of the system itself that hold passwords or its own settings, or ask
/// for them.
const SYSTEM: [&str; 8] = [
    "com.apple.systempreferences",
    "com.apple.passwords",
    "com.apple.keychainaccess",
    "com.apple.securityagent",
    "com.apple.loginwindow",
    "com.apple.localauthentication.uiagent",
    "com.apple.coreservices.uiagent",
    "com.apple.usernotificationcenter",
];

/// Password managers: the SHA-256 of each app's identifier in lower case, so
/// this file names no other product. To add one:
/// `printf %s the.identifier | tr A-Z a-z | shasum -a 256`.
const PASSWORD_MANAGERS: &[&str] = &[
    "04a2a8b464273b979e958c0b31b28d48bfb3ae19a70128372cb9d90b406e88df",
    "08f4cdfb1d3f0e8357c68e085d407fe417a448f59a6e387879074ef764740fe1",
    "2ed400a2d8e46c0d7d474f796a648abe3aaa03275ddbafee2f5187144bf64976",
    "349e53e708fd1718e3058109b49f64db238b72186f6c028c385f27382a50573e",
    "4115071e77d7924f07245eed5f43629ea5978c3b35845eb2dbbc2db52d1f20ed",
    "4db3020995ff5b620706910e7b35d3ea3864b306e7653e9d2cfaa2477debf9b9",
    "53fd5db783324ca25f1604941d5ff0b60e1552c8a286258432903926fd0d47ea",
    "5916cce9d168a5dcc03b3351b25c17131a6bff72d20b77362055155222c092ba",
    "66b47ba5975cabb9ef42306f474ea2393aa3e3a638cfc8539242d73a0a451087",
    "71a6726435bad8c9381b595345001c7c8dcf81f6a395df908cd96bc038074e07",
    "7ea132243c78e3c38e225997028ef0e16ac7853314902fa0491ce0ca8c710a1a",
    "945a8ac3f01fd3a6f30dccbf81be7d645029680e37575bb65a55b84fa695454b",
    "a36db35d197a3664074cf5d97f6ee029c98c1b850d95777ad5f90ad0234491b5",
    "b36cbd205ce5f630309064f552ce629e0d90655bdb155b26243259a7ab21ce48",
    "cb262b9a213e402d362d40a638f15e4879741582a6dbfa827cab2457c33e5a34",
    "d518b7068751bc02b25ad465c6bec265fd8efee519b7a3c7a025e35a2d0c04cb",
    "e83b67e1de7c3548787ab716ae047204bf54ee08b5e16979edb7babe3f0bfd63",
];

/// Whether text must never be typed into this app: the system's settings and
/// security prompts, and password managers.
pub fn is_protected(app_id: &str) -> bool {
    let id = app_id.to_lowercase();
    if SYSTEM.contains(&id.as_str()) {
        return true;
    }
    let hash: String = Sha256::digest(id.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    PASSWORD_MANAGERS.contains(&hash.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_systems_own_password_and_settings_apps_are_protected() {
        assert!(is_protected("com.apple.systempreferences"));
        assert!(is_protected("com.apple.SecurityAgent"));
        assert!(!is_protected("com.apple.TextEdit"));
        assert!(!is_protected(""));
    }

    #[test]
    fn the_hashes_are_whole_and_differ() {
        let mut seen = std::collections::HashSet::new();
        for hash in PASSWORD_MANAGERS {
            assert_eq!(hash.len(), 64);
            assert!(hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
            assert!(seen.insert(hash));
        }
    }
}

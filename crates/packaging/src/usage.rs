// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The usage texts for the system's own folder prompts (tool kits design,
//! "Linked folders").
//!
//! The engine reads and changes files only inside folders the person
//! linked to an app. The first read of a protected personal folder can
//! still raise the system's own permission prompt, in the name of the app
//! that carries the engine, and the system shows the text that app's
//! property list gives for that kind of folder. Without the text the
//! system refuses the read. Whatever assembles the app bundle puts these
//! keys in its property list; [`property_list_entries`] is the fragment.

/// The property list key for each kind of protected folder, and what the
/// person reads when the system asks.
pub const FOLDER_USAGE: &[(&str, &str)] = &[
    (
        "NSDocumentsFolderUsageDescription",
        "Isonomic reads and changes files in your Documents folder only inside folders you linked to an app.",
    ),
    (
        "NSDesktopFolderUsageDescription",
        "Isonomic reads and changes files on your Desktop only inside folders you linked to an app.",
    ),
    (
        "NSDownloadsFolderUsageDescription",
        "Isonomic reads and changes files in your Downloads folder only inside folders you linked to an app.",
    ),
    (
        "NSRemovableVolumesUsageDescription",
        "Isonomic reads and changes files on a removable drive only inside folders you linked to an app.",
    ),
    (
        "NSNetworkVolumesUsageDescription",
        "Isonomic reads and changes files on a network drive only inside folders you linked to an app.",
    ),
];

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The texts as `<key>`/`<string>` pairs, one pair per line, for the
/// `<dict>` of the app's property list.
pub fn property_list_entries() -> String {
    let mut out = String::new();
    for (key, text) in FOLDER_USAGE {
        out.push_str(&format!(
            "\t<key>{key}</key>\n\t<string>{}</string>\n",
            escaped(text)
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_of_protected_folder_has_a_text_a_person_can_read() {
        let keys: Vec<&str> = FOLDER_USAGE.iter().map(|(key, _)| *key).collect();
        for kind in [
            "Documents",
            "Desktop",
            "Downloads",
            "RemovableVolumes",
            "NetworkVolumes",
        ] {
            let key = format!(
                "NS{kind}{}UsageDescription",
                if kind.ends_with("Volumes") {
                    ""
                } else {
                    "Folder"
                }
            );
            assert!(keys.contains(&key.as_str()), "{key}");
        }
        for (key, text) in FOLDER_USAGE {
            assert!(
                text.starts_with("Isonomic ") && text.ends_with('.'),
                "{key}"
            );
            assert!(text.contains("folders you linked"), "{key}");
            assert!(
                text.len() <= 120,
                "{key} is too long for the system's prompt"
            );
        }
    }

    #[test]
    fn the_fragment_is_well_formed_pairs() {
        let fragment = property_list_entries();
        assert_eq!(fragment.matches("<key>").count(), FOLDER_USAGE.len());
        assert_eq!(fragment.matches("<string>").count(), FOLDER_USAGE.len());
        assert!(!fragment.contains("&") || fragment.contains("&amp;"));
        assert_eq!(escaped("a < b & c"), "a &lt; b &amp; c");
    }
}

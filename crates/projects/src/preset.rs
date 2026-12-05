// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A project's preset: the built-in chat preset under the project's id and
//! revision, with a `project` prompt section (instructions, files, memory)
//! after the persona, and the project tools allowed.

use crate::model::Detail;
use crate::tools::TOOL_NAMES;

/// The preset a project's preset is composed from.
pub const BASE_PRESET: &str = "chat";
/// The id of the prompt section a project adds.
pub const SECTION: &str = "project";
/// How many bytes of file text the prompt carries; files past it are named
/// only, and read with `project_file`.
pub const FILES_BUDGET: usize = 24 * 1024;

/// The text of the `project` prompt section.
pub fn section(detail: &Detail) -> String {
    let mut out = format!(
        "This conversation is part of the project \"{}\".",
        detail.project.name
    );
    if !detail.project.instructions.is_empty() {
        out.push_str("\n\nThe person's instructions for this project:\n");
        out.push_str(&detail.project.instructions);
    }
    if !detail.files.is_empty() {
        out.push_str("\n\nThe project's files:");
        let mut budget = FILES_BUDGET;
        let mut named = Vec::new();
        for file in &detail.files {
            if file.text.len() <= budget {
                budget -= file.text.len();
                out.push_str(&format!("\n\n--- {} ---\n{}", file.name, file.text));
            } else {
                named.push(file.name.as_str());
            }
        }
        if !named.is_empty() {
            out.push_str(&format!(
                "\n\nMore files, read with project_file when needed: {}.",
                named.join(", ")
            ));
        }
    }
    out.push_str("\n\nWhat you remember about this project");
    if detail.memory.is_empty() {
        out.push_str(": nothing yet.");
    } else {
        out.push_str(" (memory_read has the latest):");
        for note in &detail.memory {
            out.push_str(&format!("\n- {}: {}", note.key, note.text));
        }
    }
    out.push_str(
        "\n\nWhen the person tells you something worth keeping for this project, \
         save it with memory_write under a short key; remove what is no longer \
         true with memory_forget. Keep notes short.",
    );
    out
}

/// The built-in chat preset's text, which a project's preset is made from.
pub fn builtin_base() -> Result<&'static str, String> {
    harness_preset::builtin(BASE_PRESET)
        .map(|(text, _)| text)
        .ok_or_else(|| format!("no built-in preset {BASE_PRESET}"))
}

/// The project's preset TOML at `version`, from the built-in chat preset.
pub fn compose(detail: &Detail, version: u32) -> Result<String, String> {
    compose_from(builtin_base()?, detail, version)
}

/// The project's preset TOML at `version`, from the base preset `base`.
pub fn compose_from(base: &str, detail: &Detail, version: u32) -> Result<String, String> {
    use toml::Value;
    let mut table: toml::Table = base.parse().map_err(|e| format!("base preset: {e}"))?;
    table.insert("id".into(), Value::String(detail.project.id.clone()));
    table.insert("version".into(), Value::Integer(i64::from(version)));
    table.insert("name".into(), Value::String(detail.project.name.clone()));

    let mut prompt = match table.remove("prompt") {
        Some(Value::Array(sections)) => sections,
        _ => Vec::new(),
    };
    let mut ours = toml::Table::new();
    ours.insert("id".into(), Value::String(SECTION.into()));
    ours.insert("text".into(), Value::String(section(detail)));
    prompt.insert(0, Value::Table(ours));
    table.insert("prompt".into(), Value::Array(prompt));

    let tools = table
        .entry("tools")
        .or_insert_with(|| Value::Table(toml::Table::new()));
    let Value::Table(tools) = tools else {
        return Err("base preset: tools is not a table".into());
    };
    let allow = tools
        .entry("allow")
        .or_insert_with(|| Value::Array(Vec::new()));
    let Value::Array(allow) = allow else {
        return Err("base preset: tools.allow is not a list".into());
    };
    for name in TOOL_NAMES {
        if !allow.iter().any(|v| v.as_str() == Some(name)) {
            allow.push(Value::String((*name).into()));
        }
    }
    toml::to_string(&table).map_err(|e| format!("project preset: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Author, MemoryNote, Project, ProjectFile};
    use harness_core::AppId;

    fn detail() -> Detail {
        Detail {
            project: Project {
                id: "project-7".into(),
                app: AppId::from("com.isonomic.chat"),
                name: "Kitchen \"remodel\"".into(),
                instructions: "Answer in metric units.".into(),
                revision: 4,
                archived: false,
                created_at: 1,
                updated_at: 2,
            },
            files: vec![
                ProjectFile {
                    name: "budget.txt".into(),
                    text: "Budget: 12000".into(),
                    added_at: 1,
                },
                ProjectFile {
                    name: "big.txt".into(),
                    text: "x".repeat(FILES_BUDGET),
                    added_at: 1,
                },
            ],
            memory: vec![MemoryNote {
                key: "floor".into(),
                text: "Oak floor chosen".into(),
                by: Author::Model,
                updated_at: 2,
            }],
        }
    }

    #[test]
    fn the_preset_parses_and_carries_the_project() {
        let text = compose(&detail(), 4).unwrap();
        let parsed = harness_preset::parse(&text);
        assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
        let preset = parsed.preset.unwrap();
        assert_eq!(preset.reference.id.as_str(), "project-7");
        assert_eq!(preset.reference.version, 4);
        assert_eq!(preset.name, "Kitchen \"remodel\"");
        let system = preset.system_prompt_for(false);
        assert!(system.contains("Answer in metric units."), "{system}");
        assert!(system.contains("Budget: 12000"));
        assert!(system.contains("- floor: Oak floor chosen"));
        // Past the budget a file is named, not inlined.
        assert!(system.contains("read with project_file when needed: big.txt"));
        // The persona stays first; the project section follows it.
        assert!(system.starts_with("You are Isonomic"), "{system}");
        let text = text.replace(' ', "");
        for name in TOOL_NAMES {
            assert!(text.contains(&format!("\"{name}\"")), "{name}");
        }
    }

    #[test]
    fn an_empty_project_says_it_remembers_nothing() {
        let mut d = detail();
        d.files.clear();
        d.memory.clear();
        d.project.instructions.clear();
        let s = section(&d);
        assert!(s.contains("nothing yet"));
        assert!(!s.contains("instructions"));
        assert!(!s.contains("files"));
    }
}

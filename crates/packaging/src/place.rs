// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Putting one verified download in place, by install shape.
//!
//! - `directory`: unpack, keep the tree under `pathInArchive`, trim `bin/`.
//! - `file`: unpack and keep one program (or take the download itself when
//!   the archive is `none`).
//! - `build`: unpack the source, run the pinned command for this target, and
//!   keep what it produces: the program for a file install, the installed
//!   tree for a directory install. The build log is kept next to the cache,
//!   whether the build passes or not.
//!
//! The caller has already checked the hash; it stamps and architecture-checks
//! the result afterwards.
//!
//! An archive is unpacked only if none of its entries leads outside its
//! folder (`unpack`), and whatever is read, copied or made executable
//! afterwards is looked up inside that folder: a link that leads out of it
//! is refused, never followed. A directory install is checked again with
//! `pathInArchive` (or the built tree) as the root, before and after it
//! moves, and the files written into an install never follow a link.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::install::{contents, InstallError};
use crate::manifest::{Sidecar, Target};
use crate::unpack::{links_stay_inside, resolve_inside, unpack_tar_gz, write_new};

/// The architecture name compilers and `lipo` use for a target triple.
pub fn arch_name(triple: &str) -> &str {
    match triple.split('-').next().unwrap_or(triple) {
        "aarch64" if triple.ends_with("apple-darwin") => "arm64",
        other => other,
    }
}

pub(crate) fn place(
    sidecar: &Sidecar,
    target: &Target,
    triple: &str,
    label: &str,
    payload: &[u8],
    work: &Path,
    dest: &Path,
) -> Result<(), InstallError> {
    let archive_error = |message: String| InstallError::Archive(label.to_string(), message);
    if target.archive == "none" {
        std::fs::write(work.join(&sidecar.name), payload)?;
    } else {
        unpack_tar_gz(payload, work)
            .map_err(|error| archive_error(format!("cannot unpack: {error}")))?;
    }
    let wanted = match target.archive.as_str() {
        "none" => sidecar.name.clone(),
        _ => target.path_in_archive.clone().unwrap_or_default(),
    };
    let member = work.join(&wanted);
    let program = sidecar.program(target);
    let license = license_text(sidecar, &member, label)?;
    place_shape(
        sidecar, target, triple, label, work, &member, &wanted, &program, dest,
    )?;
    if let Some(text) = license {
        write_new(&dest.join(crate::install::LICENSE), text)?;
    }
    Ok(())
}

/// The licence the manifest names, read from the unpacked tree before it
/// moves; `None` when the manifest names none or the download is bare.
fn license_text(
    sidecar: &Sidecar,
    member: &Path,
    label: &str,
) -> Result<Option<String>, InstallError> {
    let Some(names) = &sidecar.license_files else {
        return Ok(None);
    };
    if !member.is_dir() {
        return Ok(None);
    }
    for name in names {
        let path = member.join(name);
        if path.symlink_metadata().is_err() {
            continue;
        }
        let path = resolve_inside(member, &path)
            .map_err(|error| InstallError::Archive(label.to_string(), error.to_string()))?;
        if let Ok(text) = std::fs::read_to_string(path) {
            return Ok(Some(text));
        }
    }
    let found = contents(member);
    Err(InstallError::Archive(
        label.to_string(),
        format!("none of the licence files {names:?} is in the archive. It contains:\n  {found}"),
    ))
}

#[allow(clippy::too_many_arguments)]
fn place_shape(
    sidecar: &Sidecar,
    target: &Target,
    triple: &str,
    label: &str,
    work: &Path,
    member: &Path,
    wanted: &str,
    program: &str,
    dest: &Path,
) -> Result<(), InstallError> {
    let archive_error = |message: String| InstallError::Archive(label.to_string(), message);
    let (member, program) = (member.to_path_buf(), program.to_string());

    let build = sidecar.build_for(target);
    let log = work.with_file_name(format!("{}-{triple}.build.log", sidecar.name));
    if sidecar.is_directory() {
        let tree = match &build {
            Some(build) => build_from_source(build, &member, triple, &log, label)?,
            None => member,
        };
        let shown = tree
            .strip_prefix(work)
            .unwrap_or(&tree)
            .display()
            .to_string();
        return place_directory(sidecar, &tree, &shown, &program, dest, label);
    }
    let produced = match &build {
        Some(build) => {
            if !member.is_dir() {
                let found = contents(work);
                return Err(archive_error(format!(
                    "pathInArchive \"{wanted}\" is not the source directory. Archive contains:\n  {found}"
                )));
            }
            build_from_source(build, &member, triple, &log, label)?
        }
        None => member,
    };
    if !produced.is_file() {
        let found = contents(work);
        return Err(archive_error(format!(
            "\"{}\" is not a file. Found:\n  {found}",
            produced.strip_prefix(work).unwrap_or(&produced).display()
        )));
    }
    let produced = resolve_inside(work, &produced).map_err(|e| archive_error(e.to_string()))?;
    let _ = std::fs::remove_dir_all(dest);
    std::fs::create_dir_all(dest)?;
    std::fs::copy(&produced, dest.join(&program))?;
    make_executable(dest, &dest.join(&program))
}

fn place_directory(
    sidecar: &Sidecar,
    member: &Path,
    wanted: &str,
    program: &str,
    dest: &Path,
    label: &str,
) -> Result<(), InstallError> {
    let archive_error = |message: String| InstallError::Archive(label.to_string(), message);
    if member.is_symlink() {
        return Err(archive_error(format!(
            "pathInArchive \"{wanted}\" is a link, not a directory"
        )));
    }
    if !member.is_dir() {
        let found = contents(member.parent().unwrap_or(member));
        return Err(archive_error(format!(
            "pathInArchive \"{wanted}\" is not a directory. Archive contains:\n  {found}"
        )));
    }
    if !member.join(program).is_file() {
        let found = contents(member);
        return Err(archive_error(format!(
            "binaryInDir \"{program}\" not found. Directory contains:\n  {found}"
        )));
    }
    // Links are checked against the tree that moves, not the whole unpack
    // folder: after the move, a link that climbed out of it would lead
    // beside the install. Checked again where the tree lands.
    links_stay_inside(member).map_err(archive_error)?;
    let _ = std::fs::remove_dir_all(dest);
    std::fs::rename(member, dest)?;
    if let Err(error) = links_stay_inside(dest) {
        let _ = std::fs::remove_dir_all(dest);
        return Err(archive_error(error));
    }

    // Bundle only the programs the engine runs.
    if let Some(keep) = &sidecar.keep_in_bin {
        let bin = resolve_inside(dest, &dest.join("bin"))?;
        for entry in std::fs::read_dir(bin)?.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !keep.contains(&name) {
                std::fs::remove_file(entry.path())?;
            }
        }
    }
    make_executable(dest, &dest.join(program))
}

/// The pinned build: `command` with `args` in the source directory, `env`
/// added to the environment, `{arch}` replaced by this target's architecture.
fn build_from_source(
    build: &Value,
    source: &Path,
    triple: &str,
    log: &Path,
    label: &str,
) -> Result<PathBuf, InstallError> {
    let arch = arch_name(triple);
    let fill = |text: &str| text.replace("{arch}", arch);
    let field = |key: &str| build.get(key).and_then(Value::as_str).map(fill);
    let command = field("command").unwrap_or_default();
    let produces = field("producesPath").unwrap_or_default();
    // The manifest's check holds for the filled-in path; checked again here.
    if crate::manifest::check_triple(triple).is_err() || produces.split('/').any(|p| p == "..") {
        let why = format!("the build's output {produces:?} is not inside its folder");
        return Err(InstallError::Archive(label.to_string(), why));
    }
    let args: Vec<String> = build
        .get("args")
        .and_then(Value::as_array)
        .map(|args| args.iter().filter_map(Value::as_str).map(fill).collect())
        .unwrap_or_default();
    let env: Vec<(String, String)> = build
        .get("env")
        .and_then(Value::as_object)
        .map(|env| {
            env.iter()
                .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), fill(v))))
                .collect()
        })
        .unwrap_or_default();

    let out = std::fs::File::create(log)?;
    let err = out.try_clone()?;
    // Keep git from finding a repository above the source (the engine's own
    // checkout): builds that stamp a commit would otherwise stamp ours.
    let ceiling = source.parent().unwrap_or(source);
    let status = Command::new(&command)
        .args(&args)
        .envs(env)
        .env("GIT_CEILING_DIRECTORIES", ceiling)
        .current_dir(source)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .status()
        .map_err(|error| InstallError::Build {
            label: label.to_string(),
            status: format!("cannot start {command}: {error}"),
            log: log.to_path_buf(),
            tail: String::new(),
        })?;
    if !status.success() {
        let text = std::fs::read_to_string(log).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        let tail = lines[lines.len().saturating_sub(20)..].join("\n");
        return Err(InstallError::Build {
            label: label.to_string(),
            status: status.to_string(),
            log: log.to_path_buf(),
            tail,
        });
    }
    Ok(source.join(produces))
}

/// Make the program at `path` executable: the file itself, which must be
/// inside `root` even when `path` is a link to it.
fn make_executable(root: &Path, path: &Path) -> Result<(), InstallError> {
    let path = resolve_inside(root, path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
#[path = "place_tests.rs"]
mod tests;

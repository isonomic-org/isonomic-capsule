// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A connection's local server and its private home folder:
//! `local-servers/<connection id>/` in the engine's own folder, made for
//! the person only before the server starts and deleted with the
//! connection. The server runs confined to it ([`crate::sandbox`]).

use std::path::{Component, Path, PathBuf};

use crate::record::Record;
use crate::rpc::Failure;
use crate::sandbox::Profile;
use crate::stdio::StdioServer;

/// The private home of connection `id` under `dir`; `None` for an id
/// that is not one plain name (a file edited by hand could name a folder
/// elsewhere).
fn home(dir: &Path, id: &str) -> Option<PathBuf> {
    let mut parts = Path::new(id).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(name)), None) if name == id => {
            Some(dir.join("local-servers").join(id))
        }
        _ => None,
    }
}

/// Make `folder` and the folders above it that are not there, for the
/// person only.
fn make(folder: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        builder.mode(0o700);
        builder.create(folder)?;
        // One that was already there may have been made otherwise.
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    builder.create(folder)
}

/// Start `record`'s local server, `command` with `args` in the
/// environment `env`, confined to its private home under `dir`.
pub(crate) fn start(
    dir: &Path,
    record: &Record,
    command: &str,
    args: &[String],
    env: &[(String, String)],
) -> Result<StdioServer, Failure> {
    let unmade = |why: String| {
        Failure::failed(format!(
            "The tool server's own folder could not be made: {why}"
        ))
    };
    let home = home(dir, &record.id)
        .ok_or_else(|| unmade(format!("{} is not a connection's name", record.id)))?;
    make(&home).map_err(|e| unmade(e.to_string()))?;
    let mut profile = Profile::new(&home, command, args, env);
    if let Some(sandbox) = &record.sandbox {
        profile = profile.with(sandbox);
    }
    StdioServer::start(command, args, env, &profile)
}

/// Delete the private home of connection `id`, once its server is closed.
pub(crate) fn forget(dir: &Path, id: &str) {
    let Some(home) = home(dir, id) else {
        return;
    };
    // A process of the server's group, stopped but not yet gone, may
    // still have made a file while the folder was emptied: tried again.
    for _ in 0..3 {
        match std::fs::remove_dir_all(&home) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => {}
        }
    }
    capsule_core::log::line("connections: a local tool server's folder could not be deleted");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_name_has_a_home() {
        let dir = Path::new("/capsule");
        assert_eq!(
            home(dir, "conn-1f-2"),
            Some(PathBuf::from("/capsule/local-servers/conn-1f-2"))
        );
        for id in ["", ".", "..", "../x", "a/b", "/etc", "a/"] {
            assert_eq!(home(dir, id), None, "{id:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_home_is_made_for_the_person_only_and_forgotten_whole() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let folder = home(dir.path(), "conn-1").unwrap();
        make(&folder).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&folder), 0o700);
        assert_eq!(mode(folder.parent().unwrap()), 0o700);
        std::fs::write(folder.join("kept"), "x").unwrap();
        make(&folder).unwrap();
        assert!(folder.join("kept").exists());
        forget(dir.path(), "conn-1");
        assert!(!folder.exists());
        forget(dir.path(), "conn-1");
        forget(dir.path(), "../outside");
    }
}

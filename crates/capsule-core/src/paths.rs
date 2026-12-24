// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Capsule directory layout (architecture spec, section 7). Everything the
//! engine owns sits under one root. Sockets live in a `run` directory whose
//! path is short enough for the OS limit on socket paths.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use isonomic_proto::locate;

use crate::error::CoreError;

// The rule for where a Capsule and its sockets live is shared with the
// window through the SDK, so both sides always compute the same path.
pub use isonomic_proto::locate::{default_root, ENV_CAPSULE_DIR, SOCKET_PATH_MAX};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapsulePaths {
    root: PathBuf,
    run: PathBuf,
}

impl CapsulePaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let run = locate::run_dir(&root, user_id());
        Self { root, run }
    }

    /// Pick the root: an explicit override wins, else the per-user default.
    pub fn resolve(
        override_dir: Option<OsString>,
        home: Option<PathBuf>,
    ) -> Result<Self, CoreError> {
        if let Some(dir) = override_dir.map(PathBuf::from) {
            if !dir.is_absolute() {
                return Err(CoreError::RelativePath {
                    name: ENV_CAPSULE_DIR,
                    value: dir,
                });
            }
            return Ok(Self::new(dir));
        }
        let home = home.ok_or(CoreError::NoHome(ENV_CAPSULE_DIR))?;
        Ok(Self::new(default_root(&home)))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The marker naming the Capsule's data format (`format::open`).
    pub fn capsule_marker(&self) -> PathBuf {
        self.root.join("capsule.json")
    }

    /// The embedded state store.
    pub fn registry_db(&self) -> PathBuf {
        self.root.join("registry.db")
    }

    /// The secret capability tokens are derived from. It never leaves the
    /// engine.
    pub fn token_key(&self) -> PathBuf {
        self.root.join("secrets").join("token.key")
    }

    /// Where downloaded local models are kept, one file per model.
    pub fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }

    /// Where apps' blobs are stored, one file per blob.
    pub fn blobs_dir(&self) -> PathBuf {
        self.root.join("blobs")
    }

    /// Where sockets live. Usually `<root>/run`; a short per-user directory
    /// when the root is too deep for a socket path.
    pub fn run_dir(&self) -> &Path {
        &self.run
    }

    /// The socket the broker listens on for apps. A call on it without an
    /// app's token is refused.
    pub fn engine_socket(&self) -> PathBuf {
        self.run.join("engine.sock")
    }

    /// The socket the broker listens on for the window, beside
    /// [`engine_socket`](Self::engine_socket). Only here is a call without
    /// a token the shell's.
    pub fn window_socket(&self) -> PathBuf {
        self.run.join(isonomic_proto::locate::WINDOW_SOCKET)
    }

    /// Where sandboxed agent commands work, one directory per session. The
    /// only place such a command may write.
    pub fn agent_workspaces_dir(&self) -> PathBuf {
        self.root.join("agents").join("workspaces")
    }

    /// Where commands other devices' engines ask for work: one directory
    /// per device, one per session beneath it. Apart from this engine's own
    /// workspaces, so the sessions here never decide what is kept there.
    pub fn agent_remote_workspaces_dir(&self) -> PathBuf {
        self.root.join("agents").join("remote-workspaces")
    }

    /// The run log: what agents' commands ran, where, and how they ended,
    /// and the changes of supervised sandboxes (`sandbox_link::RunLog`).
    pub fn agent_run_log(&self) -> PathBuf {
        self.root.join("agents").join("runs.jsonl")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    /// Data directory of one service.
    pub fn service_dir(&self, name: &str) -> PathBuf {
        self.root.join("services").join(name)
    }

    /// Socket directory of one service.
    pub fn service_socket_dir(&self, name: &str) -> PathBuf {
        self.run.join(name)
    }

    /// Create the layout, user-only where it is new. The run directory is
    /// always made user-only. It must be a real directory of this user's:
    /// a symlink in its place, or one that belongs to someone else, is
    /// refused. Its short form sits in the shared temporary folder, so one
    /// found there already is looked at without following a link: one that
    /// other users can only read or enter is made user-only (mode 0700);
    /// one they can change, or with special mode bits, is refused and left
    /// as it is.
    pub fn create_dirs(&self) -> Result<(), CoreError> {
        for dir in [
            self.root.clone(),
            self.logs_dir(),
            self.root.join("services"),
        ] {
            private_builder().recursive(true).create(dir)?;
        }
        if let Some(parent) = self.run.parent() {
            private_builder().recursive(true).create(parent)?;
        }
        match private_builder().create(&self.run) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && self.run_is_shared() => {
                crate::private::require_user_only_dir(&self.run)?;
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        secure_dir(&self.run)?;
        Ok(())
    }

    /// Whether the run directory is the short form in the shared temporary
    /// folder rather than one inside the Capsule.
    fn run_is_shared(&self) -> bool {
        !self.run.starts_with(&self.root)
    }
}

use crate::private::{builder as private_builder, user_id};

fn secure_dir(dir: &Path) -> Result<(), CoreError> {
    Ok(crate::private::secure_dir(dir)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_hangs_off_one_root() {
        let paths = CapsulePaths::new("/c");
        assert_eq!(paths.registry_db(), Path::new("/c/registry.db"));
        assert_eq!(paths.run_dir(), Path::new("/c/run"));
        assert_eq!(paths.engine_socket(), Path::new("/c/run/engine.sock"));
        assert_eq!(paths.window_socket(), Path::new("/c/run/window.sock"));
        assert_eq!(paths.logs_dir(), Path::new("/c/logs"));
        assert_eq!(
            paths.service_dir("postgres"),
            Path::new("/c/services/postgres")
        );
        assert_eq!(
            paths.service_socket_dir("postgres"),
            Path::new("/c/run/postgres")
        );
    }

    #[test]
    fn override_wins_over_home_and_must_be_absolute() {
        let home = Some(PathBuf::from("/home/u"));
        let overridden = CapsulePaths::resolve(Some("/data/x".into()), home.clone()).unwrap();
        assert_eq!(overridden.root(), Path::new("/data/x"));
        let defaulted = CapsulePaths::resolve(None, home.clone()).unwrap();
        assert_eq!(defaulted.root(), default_root(Path::new("/home/u")));
        assert!(matches!(
            CapsulePaths::resolve(Some("relative".into()), home),
            Err(CoreError::RelativePath { .. })
        ));
        assert!(matches!(
            CapsulePaths::resolve(None, None),
            Err(CoreError::NoHome(_))
        ));
    }

    #[test]
    fn a_deep_root_gets_a_short_run_dir_that_fits() {
        let deep = format!("/{}", "d".repeat(150));
        let paths = CapsulePaths::new(&deep);
        assert!(paths.run_dir().starts_with("/tmp"));
        assert!(
            paths
                .run_dir()
                .join(locate::LONGEST_RUN_ENTRY)
                .as_os_str()
                .len()
                <= SOCKET_PATH_MAX
        );
        // Same root, same directory; different root, different directory.
        assert_eq!(paths.run_dir(), CapsulePaths::new(&deep).run_dir());
        assert_ne!(
            paths.run_dir(),
            CapsulePaths::new(format!("{deep}x")).run_dir()
        );
    }

    #[cfg(unix)]
    #[test]
    fn create_dirs_makes_the_run_dir_user_only() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let paths = CapsulePaths::new(tmp.path().join("capsule"));
        paths.create_dirs().unwrap();
        assert!(paths.logs_dir().is_dir());
        let mode = std::fs::metadata(paths.run_dir())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
        for dir in [paths.root().to_path_buf(), paths.logs_dir()] {
            let mode = std::fs::metadata(dir).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_run_dir_left_open_is_closed_again() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let paths = CapsulePaths::new(tmp.path().join("capsule"));
        std::fs::create_dir_all(paths.run_dir()).unwrap();
        let open = std::fs::Permissions::from_mode(0o777);
        std::fs::set_permissions(paths.run_dir(), open).unwrap();
        paths.create_dirs().unwrap();
        let mode = std::fs::metadata(paths.run_dir()).unwrap();
        assert_eq!(mode.permissions().mode() & 0o777, 0o700);
    }

    /// The short run directory in the shared temporary folder: one this
    /// user made user-only is taken; one left open, or a link, is refused
    /// and left as it is.
    #[cfg(unix)]
    #[test]
    fn a_shared_run_dir_found_open_or_as_a_link_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let deep = tmp.path().join("d".repeat(150));
        assert!(CapsulePaths::new(&deep).run_is_shared(), "a long root's");
        // The shared form, but inside this test's own temporary folder, so
        // nothing is left in the real one whatever the outcome.
        let paths = CapsulePaths {
            root: deep,
            run: tmp.path().join("shared").join("isonomic-run"),
        };
        assert!(paths.run_is_shared());
        let run = paths.run_dir().to_path_buf();
        let mode = |p: &Path| std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o7777;

        paths.create_dirs().unwrap();
        assert_eq!(mode(&run), 0o700, "made user-only");
        paths.create_dirs().unwrap();

        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o777)).unwrap();
        let refused = paths.create_dirs().unwrap_err();
        assert!(refused.to_string().contains("other users"), "{refused}");
        assert_eq!(mode(&run), 0o777, "left as it was");

        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
        paths.create_dirs().unwrap();
        assert_eq!(mode(&run), 0o700, "one others could only read is closed");
        std::fs::remove_dir(&run).unwrap();

        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &run).unwrap();
        let refused = paths.create_dirs().unwrap_err();
        assert!(
            refused.to_string().contains("not a directory of its own"),
            "{refused}"
        );
        std::fs::remove_file(&run).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_or_a_file_in_place_of_the_run_dir_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let paths = CapsulePaths::new(tmp.path().join("capsule"));
        std::fs::create_dir_all(paths.root()).unwrap();

        // A symlink to a directory of this user's: refused, and the
        // directory it points at is left as it was.
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&elsewhere, paths.run_dir()).unwrap();
        let refused = paths.create_dirs().unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("is not a directory of its own"),
            "{refused}"
        );
        let mode = std::fs::metadata(&elsewhere).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);

        // A dangling one and a plain file are refused too.
        std::fs::remove_file(paths.run_dir()).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("nowhere"), paths.run_dir()).unwrap();
        assert!(paths.create_dirs().is_err());
        assert!(!tmp.path().join("nowhere").exists());
        std::fs::remove_file(paths.run_dir()).unwrap();
        std::fs::write(paths.run_dir(), b"").unwrap();
        assert!(paths.create_dirs().is_err());
    }
}

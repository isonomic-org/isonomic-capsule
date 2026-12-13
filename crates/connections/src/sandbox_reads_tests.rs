// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::*;

/// A stand-in person's home in a temporary folder, with a server project,
/// an environment and a managed interpreter in it.
fn tree() -> (tempfile::TempDir, PathBuf, Bounds) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap().join("ana");
    let root = home.join("work");
    std::fs::create_dir_all(root.join("server/build")).unwrap();
    std::fs::create_dir_all(root.join("server/node_modules/dep")).unwrap();
    std::fs::write(root.join("server/package.json"), "{}").unwrap();
    std::fs::write(root.join("server/build/index.js"), "").unwrap();
    std::fs::create_dir_all(root.join("env/bin")).unwrap();
    std::fs::write(root.join("env/pyvenv.cfg"), "home = /usr/bin").unwrap();
    std::fs::create_dir_all(root.join("loose/a")).unwrap();
    std::fs::create_dir_all(home.join("tools/python-3.12/bin")).unwrap();
    std::fs::create_dir_all(home.join("tools/python-3.12/lib")).unwrap();
    std::fs::write(home.join("tools/python-3.12/bin/python3.12"), "").unwrap();
    let bounds = Bounds::with_home(Some(home.clone()));
    (dir, root, bounds)
}

fn home(root: &Path) -> PathBuf {
    root.parent().unwrap().to_path_buf()
}

#[test]
fn a_programs_folder_is_the_nearest_one_with_a_marker() {
    let (_dir, root, bounds) = tree();
    let server = program_folder(&root.join("server/build"), &bounds);
    assert_eq!(server, root.join("server"));
    let env = program_folder(&root.join("env/bin"), &bounds);
    assert_eq!(env, root.join("env"));
    // No marker near: the folder itself.
    let loose = program_folder(&root.join("loose/a"), &bounds);
    assert_eq!(loose, root.join("loose/a"));
}

#[test]
fn the_home_folder_and_what_is_above_it_are_never_given() {
    let (_dir, root, bounds) = tree();
    let home = home(&root);
    // A stray package file in the home folder gives nothing more.
    std::fs::write(home.join("package.json"), "{}").unwrap();
    assert_eq!(
        program_folder(&root.join("loose/a"), &bounds),
        root.join("loose/a")
    );
    for folder in [
        home.as_path(),
        home.parent().unwrap(),
        Path::new("/"),
        Path::new("/run"),
    ] {
        assert!(!bounds.grantable(folder), "{folder:?}");
    }
    assert!(bounds.grantable(&root));
    // A program right in the home folder gives none of it.
    std::fs::write(home.join("server"), "").unwrap();
    let command = home.join("server").display().to_string();
    assert!(programs(&command, &[], &[], &bounds).is_empty());
    // Nor does naming it.
    let named = [home.display().to_string(), "/".to_string()];
    assert!(programs("/nowhere/at/all", &named, &[], &bounds).is_empty());
    // With no home known, no folder two levels down is given.
    let unknown = Bounds::with_home(None);
    assert!(!unknown.grantable(Path::new("/home/ana")));
    assert!(!unknown.grantable(Path::new("/var/home")));
    assert!(unknown.grantable(Path::new("/home/ana/server")));
}

#[test]
fn a_relative_command_gives_nothing() {
    assert_eq!(found("./server", &[]), None);
    assert_eq!(found("bin/server", &[]), None);
}

#[cfg(unix)]
#[test]
fn an_environments_program_belongs_to_the_environment_not_to_its_link() {
    let (_dir, root, bounds) = tree();
    let python = root.join("loose/python3");
    std::fs::write(&python, "").unwrap();
    std::os::unix::fs::symlink(&python, root.join("env/bin/python")).unwrap();
    let command = root.join("env/bin/python").display().to_string();
    let script = root.join("server/build/index.js").display().to_string();
    let read = programs(&command, &[script], &[], &bounds);
    for wanted in ["env/bin", "env", "loose", "server/build", "server"] {
        assert!(read.contains(&root.join(wanted)), "{wanted} in {read:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_managed_interpreter_brings_its_installation() {
    let (_dir, root, bounds) = tree();
    let home = home(&root);
    let interpreter = home.join("tools/python-3.12/bin/python3.12");
    std::os::unix::fs::symlink(&interpreter, root.join("env/bin/python")).unwrap();
    let command = root.join("env/bin/python").display().to_string();
    let read = programs(&command, &[], &[], &bounds);
    assert!(read.contains(&home.join("tools/python-3.12")), "{read:?}");
    assert!(read.contains(&root.join("env")), "{read:?}");
    // A `bin` right in the home folder brings no more than itself.
    std::fs::create_dir_all(home.join(".local/bin")).unwrap();
    std::fs::write(home.join(".local/bin/tool"), "").unwrap();
    let tool = home.join(".local/bin/tool").display().to_string();
    assert_eq!(
        programs(&tool, &[], &[], &bounds),
        vec![home.join(".local/bin")]
    );
}

#[cfg(unix)]
#[test]
fn a_lookup_file_linked_out_of_the_system_folders_is_read_in_its_folder() {
    let (_dir, root, bounds) = tree();
    let etc = root.join("etc");
    let run = root.join("run/resolve");
    std::fs::create_dir_all(&etc).unwrap();
    std::fs::create_dir_all(&run).unwrap();
    std::fs::write(run.join("stub-resolv.conf"), "nameserver 127.0.0.53").unwrap();
    std::fs::write(etc.join("hosts"), "").unwrap();
    std::os::unix::fs::symlink(run.join("stub-resolv.conf"), etc.join("resolv.conf")).unwrap();
    std::os::unix::fs::symlink(etc.join("hosts"), etc.join("hosts.link")).unwrap();
    let files = [
        etc.join("resolv.conf").display().to_string(),
        etc.join("hosts.link").display().to_string(),
        etc.join("missing").display().to_string(),
    ];
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    // A link that stays inside what is read adds nothing; the resolver's
    // folder is given, since its file is written anew by rename.
    let read = std::slice::from_ref(&etc);
    assert_eq!(linked_out(&files, read, &bounds), vec![run.clone()]);
    // Where the folder may not be given whole, the file alone is.
    let narrow = Bounds::with_home(Some(run.clone()));
    let file = run.join("stub-resolv.conf");
    assert_eq!(linked_out(&files, read, &narrow), vec![file]);
}

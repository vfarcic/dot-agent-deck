//! The parts of the key-binding check a platform without the unix file reader
//! relies on. They run on every platform, so on Windows they are the check
//! itself.
use super::super::install::{ring_keys_at_spawn, windows_start_dir};
use super::super::keymap::{Unreadable, read_plain};
use super::*;
use std::sync::mpsc;

fn asked(home: &Path) -> Result<(), RingKeysHold> {
    asked_in(home, home)
}

/// What a ring of `codex` started in `cwd` with `CODEX_HOME` at `home` is
/// answered.
fn asked_in(home: &Path, cwd: &Path) -> Result<(), RingKeysHold> {
    let env = [("CODEX_HOME".to_string(), home.display().to_string())];
    let keys = ring_keys_at_spawn(Some("codex"), &env, cwd.to_str());
    let (tx, rx) = mpsc::channel();
    keys.start("a", None, move |answer| {
        let _ = tx.send(answer);
    })?;
    rx.recv_timeout(Duration::from_secs(30)).unwrap()
}

#[test]
fn a_codex_rings_unless_its_config_binds_the_head_or_is_broken() {
    let home = crate::test_temp::tempdir().unwrap();
    let write = |text| std::fs::write(home.path().join("config.toml"), text).unwrap();
    assert_eq!(asked(home.path()), Ok(()), "no config");
    write("[tui.keymap.list]\naccept = \"f12\"\n");
    assert_eq!(asked(home.path()), Ok(()));
    write("[tui.keymap.list]\naccept = \"b\"\n");
    assert!(matches!(asked(home.path()), Err(RingKeysHold::Bound(_))));
    write("not toml [");
    assert_eq!(asked(home.path()), Err(RingKeysHold::Unreadable));
}

#[test]
fn a_file_is_read_without_a_unix_identity() {
    let dir = crate::test_temp::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    assert_eq!(read_plain(&path, 8), Ok(None), "absent");
    std::fs::write(&path, "a = 1").unwrap();
    assert_eq!(read_plain(&path, 8), Ok(Some(b"a = 1".to_vec())));
    assert_eq!(read_plain(&path, 4), Err(Unreadable::TooLarge));
    assert!(read_plain(dir.path(), 8).is_err(), "a folder");
}

#[test]
fn a_trusted_projects_binding_is_found_in_the_folder_the_pane_starts_in() {
    let dir = crate::test_temp::tempdir().unwrap();
    let (home, repo) = (dir.path().join("home"), dir.path().join("repo"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(repo.join(".codex")).unwrap();
    std::fs::write(
        repo.join(".codex/config.toml"),
        "[tui.keymap.approval]\napprove = \"b\"\n",
    )
    .unwrap();
    let ring = || asked_in(&home, &repo);
    assert_eq!(ring(), Ok(()), "not recorded as trusted: Codex skips it");
    let folder = std::fs::canonicalize(&repo).unwrap();
    let folder = folder.to_str().unwrap();
    let folder = crate::platform::paths::without_verbatim_prefix(folder);
    std::fs::write(
        home.join("config.toml"),
        format!("[projects.'{folder}']\ntrust_level = \"trusted\"\n"),
    )
    .unwrap();
    assert!(matches!(ring(), Err(RingKeysHold::Bound(_))));
}

#[test]
fn a_windows_project_record_is_found_in_any_case_and_without_the_prefix() {
    let projects: toml::Table = "'C:\\Work\\App' = 1".parse().unwrap();
    for dir in [r"C:\Work\App", r"\\?\C:\Work\App", r"c:\work\APP"] {
        assert!(recorded(&projects, dir, true).is_some(), "{dir}");
    }
    assert!(recorded(&projects, r"C:\Work", true).is_none());
    assert!(recorded(&projects, r"c:\work\APP", false).is_none());
}

#[test]
fn a_windows_pane_with_no_folder_starts_in_the_persons_profile() {
    let dir = crate::test_temp::tempdir().unwrap();
    let plain = |path: PathBuf| {
        let path = std::fs::canonicalize(path).unwrap();
        let text = path.to_str().unwrap();
        PathBuf::from(crate::platform::paths::without_verbatim_prefix(text).into_owned())
    };
    for made in ["home", "repo", "daemon"] {
        std::fs::create_dir(dir.path().join(made)).unwrap();
    }
    let (home, repo) = (dir.path().join("home"), dir.path().join("repo"));
    let here = dir.path().join("daemon");
    let profile = |name: &str| (name == "USERPROFILE").then(|| home.clone().into_os_string());
    let start = |cwd, here: &Path| windows_start_dir(cwd, profile, here);
    assert_eq!(start(repo.to_str(), &here), plain(repo.clone()));
    assert_eq!(start(None, &here), plain(home.clone()));
    assert_eq!(start(Some("no-such-folder"), &here), plain(home.clone()));
    assert_eq!(
        windows_start_dir(None, |_| None, &here),
        plain(here.clone())
    );
}

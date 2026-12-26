//! The parts of the key-binding check a platform without the unix file reader
//! relies on. They run on every platform, so on Windows they are the check
//! itself.
use super::super::install::{child_env, ring_keys_at_spawn, windows_start_dir};
use super::super::keymap::{Unreadable, absent, read_plain};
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
    let projects: toml::Table = "'C:\\Work\\App' = { trust_level = 'trusted' }"
        .parse()
        .unwrap();
    for dir in [r"C:\Work\App", r"\\?\C:\Work\App", r"c:\work\APP"] {
        assert!(recorded(&projects, dir, true).is_some(), "{dir}");
    }
    assert!(recorded(&projects, r"C:\Work", true).is_none());
    assert!(recorded(&projects, r"c:\work\APP", false).is_none());
}

#[test]
fn a_windows_pane_with_no_folder_starts_in_the_persons_profile() {
    let dir = crate::test_temp::tempdir().unwrap();
    for made in ["home", "repo", "daemon"] {
        std::fs::create_dir(dir.path().join(made)).unwrap();
    }
    let (home, repo) = (dir.path().join("home"), dir.path().join("repo"));
    let here = dir.path().join("daemon");
    let profile = |name: &str| (name == "USERPROFILE").then(|| home.clone().into_os_string());
    let start = |cwd, here: &Path| windows_start_dir(cwd, profile, here);
    assert_eq!(start(repo.to_str(), &here), repo);
    assert_eq!(start(None, &here), home);
    assert_eq!(start(Some("no-such-folder"), &here), home);
    assert_eq!(windows_start_dir(None, |_| None, &here), here);
}

/// A folder below a link: Codex on Windows looks for projects above the link,
/// not above what it leads to. Linking needs a privilege on Windows, so unix
/// makes the link and Windows' rule is asked for by value.
#[cfg(unix)]
#[test]
fn a_windows_pane_keeps_its_folder_as_it_was_spelled() {
    let dir = crate::test_temp::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data/sub")).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(dir.path().join("data"), &link).unwrap();
    let below = link.join("sub");
    let spelled = |cwd: &str| windows_start_dir(Some(cwd), |_| None, dir.path());
    assert_eq!(spelled(below.to_str().unwrap()), below);
    assert_eq!(spelled("link/sub/"), below);
    let cd = |windows_rules| {
        Shell::new(&|_| None, dir.path().into(), windows_rules)
            .run("cd link/sub && codex", SHELLS_MAX)
            .unwrap()
    };
    assert_eq!(cd(true).cwd, Some(below.clone()));
    assert!(cd(true).resolved);
    let real = std::fs::canonicalize(&below).unwrap();
    assert_eq!(cd(false).cwd, Some(real), "unix: as the kernel names it");
}

#[test]
fn a_windows_project_record_on_a_share_is_found_with_the_prefix_codex_keeps() {
    let found = |key: &str, dir: &str| {
        let projects = format!("'{key}' = {{ trust_level = 'trusted' }}");
        recorded(&projects.parse().unwrap(), dir, true).is_some()
    };
    let canonical = r"\\?\UNC\Server\Share\App";
    assert!(found(r"\\?\unc\server\share\app", canonical));
    assert!(found(r"\\server\share\app", canonical));
    assert!(found(r"\\?\c:\work\aux", r"\\?\C:\Work\Aux"));
}

#[test]
fn a_windows_project_record_without_a_trust_level_hides_no_other() {
    let level = |records: &str, dir: &str| {
        let projects: toml::Table = records.parse().unwrap();
        recorded(&projects, dir, true)
            .and_then(toml::Value::as_str)
            .map(str::to_string)
    };
    let trusted = Some("trusted".to_string());
    let exact = "'c:\\app' = {}\n'C:\\App' = { trust_level = 'trusted' }";
    assert_eq!(level(exact, r"C:\app"), trusted);
    let folded = "'C:\\APP' = {}\n'C:\\App' = { trust_level = 'trusted' }";
    assert_eq!(level(folded, r"C:\app"), trusted);
    assert_eq!(level("'c:\\app' = {}", r"C:\app"), None);
}

#[test]
fn a_windows_command_with_a_variable_or_a_caret_is_not_followed() {
    let resolved = |command: &str, windows_rules| {
        Shell::new(&|_| None, std::env::temp_dir(), windows_rules)
            .run(command, SHELLS_MAX)
            .is_some_and(|launch| launch.resolved)
    };
    // The home folder is one nothing sets here.
    let home = crate::test_temp::tempdir().unwrap();
    let home = home.path().to_str().unwrap().replace('\\', "/");
    for args in [
        "-p %PROF%",
        "-p '%PROF%'",
        r"-p \%PROF\%",
        "-c %KEYS%",
        "-p wor^k",
    ] {
        let command = format!("CODEX_HOME={home} codex {args}");
        assert!(!resolved(&command, true), "{command}");
        assert!(resolved(&command, false), "unix: {command}");
    }
    assert!(resolved(&format!("CODEX_HOME={home} codex -p work"), true));
    // What such a command does show still counts.
    for codex in [
        "codex -c tui.keymap.list.accept=^b",
        "%APPDATA%/npm/codex -c tui.keymap.list.accept=b",
    ] {
        let command = format!("CODEX_HOME={home} {codex}");
        for windows_rules in [true, false] {
            let reading = Shell::new(&|_| None, std::env::temp_dir(), windows_rules)
                .run(&command, SHELLS_MAX)
                .map(|launch| launch.read(&Path::new(&home).join("no-system-folder")));
            assert!(
                matches!(
                    reading,
                    Some(Reading {
                        found: Found::Bound(_, Source::CommandLine),
                        resolved,
                    }) if resolved != windows_rules
                ),
                "{command}, windows: {windows_rules}: {reading:?}"
            );
        }
    }
}

#[test]
fn a_windows_file_is_absent_only_where_windows_looked() {
    use std::io::{Error, ErrorKind};
    for code in [2, 3] {
        assert!(absent(&Error::from_raw_os_error(code), true), "{code}");
    }
    // A bad drive, an unreachable server, a share that is gone, access denied.
    for code in [15, 53, 67, 5] {
        assert!(!absent(&Error::from_raw_os_error(code), true), "{code}");
    }
    let unnamed = Error::from(ErrorKind::NotFound);
    assert!(!absent(&unnamed, true), "no code of Windows' own");
    assert!(absent(&unnamed, false));
}

#[test]
fn a_windows_system_folder_is_the_one_windows_names() {
    let codex = |data: &str| Path::new(data).join("OpenAI").join("Codex");
    assert_eq!(windows_system_dir(Some("/data".into())), codex("/data"));
    assert_eq!(windows_system_dir(None), codex(r"C:\ProgramData"));
    #[cfg(windows)]
    assert!(crate::platform::paths::program_data_dir().is_some_and(|dir| dir.is_dir()));
}

#[test]
fn a_childs_variables_are_its_own_over_the_daemons() {
    let set = |name: &str, value: &str| (name.to_string(), value.to_string());
    let child = child_env(&[
        set("Codex_Home", "first"),
        set("Codex_Home", "last"),
        set("SHELL", "only-the-wrapper"),
    ]);
    let get = |name| child.get_env(name).and_then(|value| value.to_str());
    assert_eq!(get("Codex_Home"), Some("last"));
    assert_ne!(get("SHELL"), Some("only-the-wrapper"));
    assert!(get("PATH").is_some(), "the daemon's own");
    #[cfg(windows)]
    assert_eq!(get("CODEX_HOME"), Some("last"), "in any case of letters");
}

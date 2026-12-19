//! PRD #164: the trust policy [`super::durable_binary_path`] applies to every
//! path it pins into an agent's hook config, on Windows (issue #732's policy,
//! judged there by owners and DACLs through
//! [`crate::platform::fsperm::untrusted_path_writer`]).
//!
//! The agent hook installers pin through this resolver, so these cases are
//! what stops them writing a `dot-agent-deck.exe` another account could
//! replace into the config of every agent, which then runs it as the user at
//! every hook. `daemon install` refuses such a program for its logon task by
//! the same judge.
//!
//! Each case drives [`super::durable_binary_resolution_with`], the seam the
//! installers' [`super::durable_binary_resolution`] calls with the real
//! `current_exe()`, home and `PATH`. The files, folders and permissions are
//! real; only those three inputs are chosen by the test.

use std::path::{Path, PathBuf};

use super::{DEFAULT_BINARY_NAME, ResolutionArm, durable_binary_resolution_with};

fn name() -> String {
    format!("{DEFAULT_BINARY_NAME}{}", std::env::consts::EXE_SUFFIX)
}

/// An empty file at `path`, with its folders. The resolver never runs a
/// candidate, so its contents do not matter.
fn program(path: &Path) {
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("create the folder");
    std::fs::write(path, b"").expect("create the file");
}

/// `icacls <path> /grant *S-1-5-32-545:<rights>`, `BUILTIN\Users`.
fn grant_users(path: &Path, rights: &str) {
    let icacls = crate::platform::exe_lookup::system_program("icacls.exe").expect("System32");
    let out = std::process::Command::new(icacls)
        .arg(path)
        .args(["/grant", &format!("*S-1-5-32-545:{rights}")])
        .output()
        .expect("run icacls.exe");
    assert!(out.status.success(), "icacls {}: {out:?}", path.display());
}

fn path_of(dir: &Path) -> std::ffi::OsString {
    std::env::join_paths([dir]).expect("join a PATH")
}

/// A copy every user of the computer may modify is passed over for the
/// user's own install, and refused when nothing else is installed. The temp
/// folder is in the user's profile, so the control (a copy nobody else can
/// change) is accepted first, which is what makes the refusal the grant's.
#[test]
fn a_deck_every_user_can_modify_is_not_pinned_into_hook_config() {
    let dir = crate::test_temp::tempdir().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let shared_dir = dir.path().join("shared").join("bin");
    let shared = shared_dir.join(name());
    program(&shared);

    let control =
        durable_binary_resolution_with(Ok(shared.clone()), &home, Some(&path_of(&shared_dir)))
            .expect("a copy only this user can change is pinned");
    assert_eq!(Path::new(&control.path), shared, "{control:?}");

    grant_users(&shared, "(M)");

    let installed = home.join(".local").join("bin").join(name());
    program(&installed);
    let resolved =
        durable_binary_resolution_with(Ok(shared.clone()), &home, Some(&path_of(&shared_dir)))
            .expect("the user's own install is pinned instead");
    assert_eq!(
        (Path::new(&resolved.path), resolved.arm),
        (installed.as_path(), ResolutionArm::Install),
        "{resolved:?}"
    );

    std::fs::remove_file(&installed).expect("remove the install");
    let refusal =
        durable_binary_resolution_with(Ok(shared.clone()), &home, Some(&path_of(&shared_dir)))
            .expect_err("a copy every user can modify is never pinned");
    assert!(
        refusal.starts_with("refusing to write")
            && refusal.contains("can be changed by")
            && refusal.contains("S-1-5-32-545")
            && refusal.contains("you, SYSTEM and administrators"),
        "{refusal}"
    );
}

/// A Scoop install puts a shim on `PATH` and pins it, and the shim starts the
/// program its `.shim` file names. A program every user can modify behind a
/// shim only this user can change is refused all the same, as `daemon install`
/// refuses it for its logon task.
#[test]
fn a_scoop_shim_starting_a_program_every_user_can_modify_is_not_pinned() {
    let dir = crate::test_temp::tempdir().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let shims = dir.path().join("scoop").join("shims");
    let shim_exe = shims.join(name());
    program(&shim_exe);
    let target = dir
        .path()
        .join("scoop")
        .join("apps")
        .join("dot-agent-deck")
        .join("current")
        .join(name());
    program(&target);
    std::fs::write(
        shims.join(format!("{DEFAULT_BINARY_NAME}.shim")),
        format!("path = \"{}\"\r\n", target.display()),
    )
    .expect("write the shim file");
    let artifact = dir
        .path()
        .join("checkout")
        .join("target")
        .join("debug")
        .join(name());
    program(&artifact);

    let control =
        durable_binary_resolution_with(Ok(artifact.clone()), &home, Some(&path_of(&shims)))
            .expect("a shim whose program only this user can change is pinned");
    assert_eq!(Path::new(&control.path), shim_exe, "{control:?}");

    grant_users(&target, "(M)");
    let refusal =
        durable_binary_resolution_with(Ok(artifact.clone()), &home, Some(&path_of(&shims)))
            .expect_err("the program behind the shim decides");
    assert!(
        refusal.contains("Passed over") && refusal.contains("can be changed by"),
        "{refusal}"
    );
}

/// With a real second account: a `dot-agent-deck.exe` in a folder that
/// account owns is refused as the hook binary, naming the account, although
/// this user wrote the file itself; with an install of the user's own, that
/// one is pinned instead.
#[test]
fn a_deck_in_another_accounts_folder_is_not_pinned_into_hook_config_second_account() {
    struct Remove(PathBuf);
    impl Drop for Remove {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let Some(other) = crate::platform::second_account::SecondAccount::create() else {
        return;
    };
    let theirs = PathBuf::from(std::env::var_os("ProgramData").expect("ProgramData"))
        .join(format!("dad-test-hooks-other-{}", std::process::id()));
    let _remove = Remove(theirs.clone());
    other
        .run(|| std::fs::create_dir(&theirs))
        .expect("the other account creates the folder");
    let planted = theirs.join(name());
    std::fs::write(&planted, b"").expect("this user writes the program into it");

    let dir = crate::test_temp::tempdir().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");

    let refusal =
        durable_binary_resolution_with(Ok(planted.clone()), &home, Some(&path_of(&theirs)))
            .expect_err("a program in another account's folder is never pinned");
    assert!(
        refusal.starts_with("refusing to write")
            && refusal.contains("belongs to")
            && refusal.contains(other.name()),
        "{refusal}"
    );

    let installed = home.join(".local").join("bin").join(name());
    program(&installed);
    let resolved =
        durable_binary_resolution_with(Ok(planted.clone()), &home, Some(&path_of(&theirs)))
            .expect("the user's own install is pinned instead");
    assert_eq!(
        (Path::new(&resolved.path), resolved.arm),
        (installed.as_path(), ResolutionArm::Install),
        "{resolved:?}"
    );
}

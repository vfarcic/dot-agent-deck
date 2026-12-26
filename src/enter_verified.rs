//! Issue #1396 item 1: the trampoline a prepared start's child passes through
//! where it cannot enter its verified project directory through the descriptor
//! the daemon holds (every Unix but Linux).
//!
//! **The window it closes.** A prepared start verifies its project directory
//! and holds it open as a [`crate::project_resolve::VerifiedProjectDir`]. On
//! Linux the child enters that object itself, through `/proc/self/fd/N`. On
//! macOS `portable-pty` 0.8.1 (and 0.9.0, the newest release, checked
//! 2026-11-28) builds the `Command` itself, gives a caller no `pre_exec` of its
//! own and closes every descriptor above 2 in the child, so the child can only
//! `chdir` by **pathname**. The daemon re-`stat`s that pathname just before the
//! spawn, but a rename-and-replace between that `stat` and the child's `chdir`
//! (the directory swapped for a symlink, say) landed the agent in the
//! replacement.
//!
//! **How.** The child runs this binary first:
//! `<deck> __enter-verified --dev D --ino I --exec <program> -- <argv…>`.
//! `portable-pty` `chdir`s it by pathname as before; [`run_if_invoked`] then
//! `stat`s `.` — the directory the process is already in, not a path anyone
//! can swap — and execs `<program>` only when `.` is `(D, I)`, the verified
//! directory's identity. Anything else exits with [`EXIT_REFUSED`] and a line
//! on the pane, and the agent never runs. `exec` keeps the working directory,
//! so the agent starts in the directory that was checked.
//!
//! **Why `(dev, ino)` cannot be matched by a different directory.**
//! `Command::spawn` returns only once the child has run its `chdir`: with a
//! `pre_exec` installed, std forks and the parent reads its error pipe until
//! EOF, which comes when `portable-pty`'s `close_random_fds` (a `pre_exec`,
//! after the `chdir`) closes it. The daemon holds the verified directory open
//! until `spawn_command` returns. So at that instant the verified directory
//! and the one the child entered are both alive, and two live directories on
//! one device never share an inode number; the child's working directory, and
//! its identity, are fixed from then on, whatever happens to either pathname.
//!
//! **What it trusts: the deck's own executable path**, as the deck's hooks,
//! the Codex wrapper ([`crate::wrap`]), the Pi extension's
//! [`crate::platform::paths::DOT_AGENT_DECK_EXE`] and the deck's other
//! re-execs of itself already do. The trampoline is exec'd by that pathname,
//! so an account that can rename entries of a directory on the way to the
//! deck binary (a deck built inside a project whose parent another account
//! can write, say) can have a program of its own run in the trampoline's
//! place. Such an account can do the same to those other execs; the
//! trampoline closes the window for the project directory, not for the
//! deck's install location.
//!
//! **When that path is gone** (an upgrade removed the file this daemon was
//! started from, while the daemon kept running), [`wrap`] refuses the start
//! and says to restart the daemon, rather than entering the directory by
//! pathname alone.
//!
//! Not user-facing: the subcommand is intercepted in `main` before the CLI
//! parser runs, so it is in no help text, and only the daemon's spawn writes
//! it.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use portable_pty::CommandBuilder;

use crate::prep_token::InodeIdentity;

/// The trampoline's first argument. Leading underscores keep it out of any
/// name a person would type, as [`crate::telemetry::shim::SUBCOMMAND`] does.
pub const SUBCOMMAND: &str = "__enter-verified";

/// The trampoline's exit status when the directory it was started in is not
/// the verified one: the agent did not run.
pub const EXIT_REFUSED: u8 = 125;

/// The trampoline's exit status when the program could not be exec'd, the
/// shells' "found but cannot execute".
pub const EXIT_EXEC_FAILED: u8 = 126;

/// The trampoline's exit status for arguments it does not recognise.
const EXIT_USAGE: u8 = 2;

/// Rewrite `cmd` so the child passes through the trampoline: exec'd only from
/// a working directory whose identity is `expected`.
///
/// `cwd` is the pathname `portable-pty` will `chdir` to. The program is
/// resolved here, in the parent, the way `portable-pty` 0.8.1's `search_path`
/// would have resolved it, so a program that does not exist still fails the
/// spawn rather than the pane — with one difference made on purpose: a
/// relative program found under `cwd` stays relative (`./<program>`), so the
/// child resolves it against the directory it entered, never through the cwd
/// string. (A prepared start rewrites that case to `/bin/sh` before this runs,
/// `crate::agent_pty`'s `exec_program_from_child_cwd`, so it is defensive.)
///
/// The child's `argv[0]` stays the command's own first word, as
/// `portable-pty` sets it.
pub(crate) fn wrap(
    cmd: &mut CommandBuilder,
    cwd: &OsStr,
    expected: InodeIdentity,
) -> Result<(), String> {
    let deck = deck_program().ok_or_else(|| {
        "the deck's own executable, which a prepared start on this platform is entered \
         through, is no longer at the path this daemon was started from (an upgrade that \
         removed it, say); run `dot-agent-deck daemon restart` and start the agent again"
            .to_string()
    })?;
    let path_var = cmd.get_env("PATH").map(OsStr::to_os_string);
    let argv = cmd.get_argv_mut();
    let Some(program) = argv.first() else {
        return Err("a prepared start carried no program".to_string());
    };
    let resolved = resolve_program(program, Path::new(cwd), path_var.as_deref())?;
    let mut wrapped: Vec<OsString> = vec![
        deck.into_os_string(),
        SUBCOMMAND.into(),
        "--dev".into(),
        expected.dev.to_string().into(),
        "--ino".into(),
        expected.ino.to_string().into(),
        "--exec".into(),
        resolved,
        "--".into(),
    ];
    wrapped.append(argv);
    *argv = wrapped;
    Ok(())
}

/// The deck binary the trampoline runs: this process's own executable, or —
/// when this process is a cargo test harness
/// ([`crate::platform::paths::is_cargo_test_harness`]) — the deck cargo built
/// in the same profile directory, `target/<profile>/dot-agent-deck`, the
/// rule [`crate::wrap`] uses for the same reason. `None` when neither is an
/// existing file: the start is then refused, never sent down the pathname
/// alone.
fn deck_program() -> Option<PathBuf> {
    let exe = PathBuf::from(crate::platform::paths::executable_path()?);
    let exe = if crate::platform::paths::is_cargo_test_harness(&exe) {
        crate::platform::paths::cargo_harness_profile_dir(exe.parent()?)?
            .join(crate::platform::paths::durable_binary_file_name())
    } else {
        exe
    };
    exe.is_file().then_some(exe)
}

/// `portable-pty` 0.8.1's `search_path`, except that a relative program found
/// under `cwd` is returned relative (see [`wrap`]).
fn resolve_program(
    program: &OsStr,
    cwd: &Path,
    path_var: Option<&OsStr>,
) -> Result<OsString, String> {
    let program_path = Path::new(program);
    if program_path.is_relative() {
        if cwd.join(program_path).exists() {
            if program.as_bytes().contains(&b'/') {
                return Ok(program.to_os_string());
            }
            let mut relative = OsString::from("./");
            relative.push(program);
            return Ok(relative);
        }
        if let Some(path_var) = path_var {
            for entry in std::env::split_paths(path_var) {
                let candidate = entry.join(program_path);
                if executable(&candidate) {
                    return Ok(candidate.into_os_string());
                }
            }
        }
        return Err(format!(
            "Unable to spawn {} because it doesn't exist on the filesystem and was not \
             found in PATH",
            program_path.display()
        ));
    }
    if !executable(program_path) {
        return Err(format!(
            "Unable to spawn {} because it doesn't exist on the filesystem or is not \
             executable",
            program_path.display()
        ));
    }
    Ok(program.to_os_string())
}

/// `access(path, X_OK)`, the check `portable-pty` makes.
fn executable(path: &Path) -> bool {
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `path` is NUL-terminated and outlives the call.
    unsafe { libc::access(path.as_ptr(), libc::X_OK) == 0 }
}

/// What the trampoline was asked to do.
#[derive(Debug, PartialEq, Eq)]
struct Request {
    expected: InodeIdentity,
    exec: OsString,
    argv: Vec<OsString>,
}

/// Parse the arguments after [`SUBCOMMAND`]: exactly
/// `--dev D --ino I --exec P -- ARGV0 [ARGS…]`.
fn parse(mut args: impl Iterator<Item = OsString>) -> Option<Request> {
    let mut number = |flag: &str| -> Option<u64> {
        (args.next()? == flag).then_some(())?;
        args.next()?.to_str()?.parse().ok()
    };
    let dev = number("--dev")?;
    let ino = number("--ino")?;
    (args.next()? == "--exec").then_some(())?;
    let exec = args.next()?;
    (args.next()? == "--").then_some(())?;
    let argv: Vec<OsString> = args.collect();
    if argv.is_empty() || exec.is_empty() {
        return None;
    }
    Some(Request {
        expected: InodeIdentity { dev, ino },
        exec,
        argv,
    })
}

/// The identity of the directory this process is in: `stat(".")`, which reads
/// the working directory itself, not a path to it.
fn working_dir_identity() -> Option<InodeIdentity> {
    std::fs::metadata(".")
        .ok()
        .filter(std::fs::Metadata::is_dir)
        .as_ref()
        .and_then(crate::prep_token::inode_identity)
}

/// Run as the trampoline when this process was started as one: `None` when
/// the first argument is not [`SUBCOMMAND`]. Otherwise it execs the requested
/// program, and returns only to report why it did not.
///
/// Called first in `main`, before the CLI parser, logging or anything else
/// that could read configuration in the agent's directory.
pub fn run_if_invoked() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new(SUBCOMMAND)) {
        return None;
    }
    let Some(request) = parse(args) else {
        eprintln!(
            "dot-agent-deck: {SUBCOMMAND}: expected --dev <n> --ino <n> --exec <program> -- \
             <argv0> [args…]"
        );
        return Some(ExitCode::from(EXIT_USAGE));
    };
    Some(enter(request, working_dir_identity()))
}

/// The trampoline's decision, with the working directory's identity passed
/// in so a test can make it disagree.
fn enter(request: Request, found: Option<InodeIdentity>) -> ExitCode {
    use std::os::unix::process::CommandExt as _;
    if found != Some(request.expected) {
        eprintln!(
            "dot-agent-deck: refusing to start: the project directory was replaced after \
             the deck verified it. Start the agent again."
        );
        return ExitCode::from(EXIT_REFUSED);
    }
    let mut argv = request.argv.into_iter();
    let argv0 = argv.next().unwrap_or_default();
    // std's `exec` restores the default `SIGPIPE` disposition and an empty
    // signal mask, so the agent starts as `portable-pty` would have started it.
    let error = std::process::Command::new(&request.exec)
        .arg0(argv0)
        .args(argv)
        .exec();
    eprintln!(
        "dot-agent-deck: could not start {}: {error}",
        Path::new(&request.exec).display()
    );
    ExitCode::from(EXIT_EXEC_FAILED)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    /// Issue #1396 item 1: the trampoline's arguments parse only in their one
    /// exact shape; anything else is a usage error, never a guess.
    #[test]
    fn parse_takes_only_the_exact_shape() {
        let good = os(&[
            "--dev", "7", "--ino", "42", "--exec", "/bin/sh", "--", "sh", "-c", "true",
        ]);
        assert_eq!(
            parse(good.into_iter()),
            Some(Request {
                expected: InodeIdentity { dev: 7, ino: 42 },
                exec: "/bin/sh".into(),
                argv: os(&["sh", "-c", "true"]),
            })
        );
        for bad in [
            os(&[]),
            os(&["--ino", "42", "--dev", "7", "--exec", "/bin/sh", "--", "sh"]),
            os(&["--dev", "x", "--ino", "42", "--exec", "/bin/sh", "--", "sh"]),
            os(&["--dev", "7", "--ino", "42", "--exec", "/bin/sh", "sh"]),
            os(&["--dev", "7", "--ino", "42", "--exec", "/bin/sh", "--"]),
            os(&["--dev", "7", "--ino", "42", "--exec", "", "--", "sh"]),
        ] {
            assert_eq!(parse(bad.clone().into_iter()), None, "{bad:?}");
        }
    }

    /// Issue #1396 item 1: a working directory that is not the verified one,
    /// or that cannot be read, is refused without exec'ing anything.
    #[test]
    fn enter_refuses_a_directory_that_is_not_the_verified_one() {
        let request = || Request {
            expected: InodeIdentity { dev: 1, ino: 2 },
            exec: "/nonexistent/never-run".into(),
            argv: os(&["never-run"]),
        };
        assert_eq!(
            enter(request(), Some(InodeIdentity { dev: 1, ino: 3 })),
            ExitCode::from(EXIT_REFUSED)
        );
        assert_eq!(enter(request(), None), ExitCode::from(EXIT_REFUSED));
        // Control: a match goes on to the exec, which fails for this path.
        assert_eq!(
            enter(request(), Some(InodeIdentity { dev: 1, ino: 2 })),
            ExitCode::from(EXIT_EXEC_FAILED)
        );
    }

    /// Issue #1396 item 1: the program is resolved as `portable-pty` would
    /// resolve it — absolute kept, bare name through `PATH`, unknown refused —
    /// except that one found under the cwd stays relative.
    #[test]
    fn resolve_program_mirrors_portable_pty_but_keeps_cwd_programs_relative() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let tool = bin.join("tool");
        crate::test_isolation::write_script(&tool, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&tool, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let project = root.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("local"), "").unwrap();

        let path_var = OsString::from(bin.as_os_str());
        assert_eq!(
            resolve_program("tool".as_ref(), &project, Some(&path_var)),
            Ok(tool.clone().into_os_string())
        );
        assert_eq!(
            resolve_program(tool.as_os_str(), &project, None),
            Ok(tool.clone().into_os_string())
        );
        assert_eq!(
            resolve_program("local".as_ref(), &project, Some(&path_var)),
            Ok("./local".into())
        );
        assert!(resolve_program("missing".as_ref(), &project, Some(&path_var)).is_err());
        assert!(resolve_program("/nonexistent/x".as_ref(), &project, None).is_err());
    }
}

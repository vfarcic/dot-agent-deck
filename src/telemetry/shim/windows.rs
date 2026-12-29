//! The launch shim on Windows (PRD #2828).
//!
//! Windows runs no `sh` script and finds a program by its extension, so the
//! shim for `claude` is a `claude.exe`: the deck's own program under that name,
//! as a hard link, which takes no space and no time. Started as an agent, it
//! does what the script and its entrypoint do on Unix ([`super`]).
//!
//! A Windows program cannot turn into another one. So the shim starts the agent
//! and stays until it has ended:
//!
//! - the agent shares the shim's console and streams, and gets its command line
//!   as it was written ([`super::command_line`]);
//! - Ctrl-C goes to both, and the shim takes no notice of it;
//! - the shim ends with the agent's exit code;
//! - a shim that is ended takes the agent with it, through a job. What an agent
//!   that ended by itself leaves running stays.
//!
//! An agent npm installed is a `.cmd`. The shim starts what that file would
//! start; any other batch file is run by `cmd.exe`.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use super::command_line::{Line, for_batch_file, npms_target, quoted, with_added};
use super::{
    DIR_NAME, Decided, PROGRAMS, RETIRED_PROGRAMS, file_name, not_started, shimmed_programs,
};
use crate::platform::exe_lookup::{LookupStyle, find_program, is_batch_file, system_program};
use crate::platform::{fsperm, held_dir, paths, proc};

/// The file that tells a shim directory from any other, whichever deck made it.
const MARKER: &str = "about-these-programs.txt";

const ABOUT: &str = "\
DOT Deck (dot-agent-deck) made this folder. Each program in it starts the agent\r\n\
of the same name that is installed on this computer. The deck puts the folder\r\n\
first on the PATH of the agents it starts, which is how it can bring them back\r\n\
with their conversation after a restart. Deleting it is safe while no deck runs;\r\n\
the deck makes it again when it starts.\r\n";

/// What an older shim that still runs is called until it can be deleted.
const OLD_SUFFIX: &str = ".old";

/// Put a shim for each program into `config_dir`'s [`DIR_NAME`] that is the deck
/// at `deck`, and return that folder, which is this user's alone. A shim that is
/// this deck already stays; another deck's is replaced, also while it runs.
pub fn install(config_dir: &Path, deck: &str) -> io::Result<PathBuf> {
    let dir = config_dir.join(DIR_NAME);
    if !dir.to_str().is_some_and(|dir| !dir.contains([';', '"'])) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the shim directory's path cannot go on PATH",
        ));
    }
    fsperm::ensure_owner_only_dir(config_dir)?;
    // Only ever made private, never made so again: Windows hands the rights of a
    // folder down to what is in it, and here that is the deck's own program.
    fsperm::create_dir_owner_only(&dir)?;
    let held = held_dir::HeldDir::open(&dir)?;
    if let Some(why) = fsperm::others_can_change(held.file()) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
    }
    let dir = paths::without_verbatim_prefix(&held.path().to_string_lossy()).into_owned();
    let dir = PathBuf::from(dir);
    remove_leftovers(&dir);
    std::fs::write(dir.join(MARKER), ABOUT)?;

    // What the next program can be linked to: the deck, and where it cannot be
    // linked, being on another disk or not this user's, a copy of it.
    let mut source = PathBuf::from(deck);
    for name in PROGRAMS {
        let shim = dir.join(file_name(name));
        if is_current(&source, &shim) {
            source = shim;
            continue;
        }
        let staged = dir.join(staged_name(name, std::process::id()));
        if std::fs::hard_link(&source, &staged).is_err() {
            std::fs::copy(&source, &staged)?;
        }
        if let Err(error) = replace(&staged, &shim) {
            let _ = std::fs::remove_file(&staged);
            return Err(error);
        }
        source = shim;
    }
    for name in RETIRED_PROGRAMS {
        retire(&dir.join(file_name(name)));
    }
    Ok(dir)
}

/// Take away `shim`, an earlier deck's for a program this one stands in front
/// of no longer. Windows deletes no program that runs, but it does rename one,
/// and [`remove_leftovers`] deletes that later.
fn retire(shim: &Path) {
    if std::fs::remove_file(shim).is_err() && shim.exists() {
        let aside = shim.with_extension(format!("{:016x}{OLD_SUFFIX}", std::process::id()));
        let _ = std::fs::rename(shim, aside);
    }
}

/// Whether `shim` is `source`, or a copy of it. Copying keeps the time a file
/// was changed.
fn is_current(source: &Path, shim: &Path) -> bool {
    if same_file(source, shim) {
        return true;
    }
    let stamp = |path: &Path| {
        let meta = std::fs::metadata(path).ok()?;
        Some((meta.len(), meta.modified().ok()?))
    };
    stamp(source).is_some_and(|source| stamp(shim) == Some(source))
}

fn same_file(one: &Path, other: &Path) -> bool {
    let identity = |path| held_dir::file_identity(&std::fs::File::open(path).ok()?);
    identity(one).is_some_and(|one| identity(other) == Some(one))
}

/// Give `staged` the name `shim`. Windows replaces no program that runs, but it
/// does rename one.
fn replace(staged: &Path, shim: &Path) -> io::Result<()> {
    std::fs::rename(staged, shim).or_else(|_| {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).map_err(io::Error::other)?;
        let nonce = u64::from_ne_bytes(nonce);
        let aside = shim.with_extension(format!("{nonce:016x}{OLD_SUFFIX}"));
        match std::fs::rename(shim, aside) {
            // Another deck that starts now was first.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            moved => moved?,
        }
        std::fs::rename(staged, shim)
    })
}

/// Delete what [`install`] put aside or did not finish. An old shim that still
/// runs cannot be deleted, and is left for the next time, and so is what another
/// deck is putting there at this moment ([`staged_name`]).
fn remove_leftovers(dir: &Path) {
    let unfinished = |name: &str| {
        let Some((_, pid)) = name
            .strip_prefix('.')
            .and_then(|name| name.rsplit_once('.'))
        else {
            return false;
        };
        pid.parse()
            .is_ok_and(|pid: u32| pid == std::process::id() || proc::process_has_ended(pid))
    };
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(OLD_SUFFIX) || unfinished(&name) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// What the shim `name` is called until it is whole, with the process that makes
/// it.
fn staged_name(name: &str, pid: u32) -> String {
    format!(".{name}.{pid}")
}

/// The agent this process was started as and the shim directory it is in, when
/// it is a shim.
pub(super) fn invoked_as() -> Option<(&'static str, PathBuf)> {
    let program = std::env::current_exe().ok()?;
    let stem = program.file_stem()?.to_str()?;
    let name = shimmed_programs().find(|name| stem.eq_ignore_ascii_case(name))?;
    is_shim(&program).then(|| Some((name, program.parent()?.to_path_buf())))?
}

/// Whether the program at `path` is a shim, of this deck or another: it lies,
/// links followed, in a folder a deck marked. Windows resolves every other way
/// to write the path on the way: short names, case, a `subst` drive.
pub(super) fn is_shim(path: &Path) -> bool {
    std::fs::canonicalize(path)
        .is_ok_and(|path| path.parent().is_some_and(|dir| dir.join(MARKER).is_file()))
}

/// The program `name` as Windows would find it on `path`, passing over every
/// shim, and over this very program wherever else it may have been linked. What
/// lies in the current folder is not looked at: it can be a project's.
pub(super) fn resolve(name: &str, path: Option<&OsStr>, _dir: &Path) -> Option<PathBuf> {
    let this = std::env::current_exe().ok();
    let names = LookupStyle::host().startable_names(name);
    std::env::split_paths(path?)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| {
            names
                .iter()
                .map(move |name| dir.join(name))
                .collect::<Vec<_>>()
        })
        .find(|candidate| {
            candidate.is_file()
                && !is_shim(candidate)
                && !this.as_ref().is_some_and(|this| same_file(this, candidate))
        })
}

/// Whether `program` is the agent itself rather than something that may change
/// its environment first: a program, or the batch file npm writes for the
/// agent's package.
pub(super) fn launcher_is_certain(name: &str, program: &Path) -> bool {
    if !is_batch_file(program) {
        return super::read_up_to(program, 2).is_some_and(|head| head.starts_with(b"MZ"));
    }
    let package = match name {
        "codex" => r"node_modules\@openai\codex\",
        "claude" => r"node_modules\@anthropic-ai\claude-code\",
        _ => return false,
    };
    const MOST: u64 = 4 * 1024;
    super::read_up_to(program, MOST).is_some_and(|text| {
        let text = String::from_utf8_lossy(&text);
        text.len() as u64 <= MOST
            && text.contains("SET dp0=%~dp0")
            && text.contains(&format!(r"%dp0%\{package}"))
            && !["HOME", "OTEL_"].iter().any(|named| text.contains(named))
    })
}

/// Run the agent `name` with `args`, and end as it ends.
pub(super) fn run(name: &str, dir: &Path, args: Vec<OsString>) -> ExitCode {
    let own = args.len();
    let decided = match Decided::of(name, dir, args) {
        Ok(decided) => decided,
        Err(code) => return code,
    };
    let program = &decided.plan.program;
    let (in_front, kept) = decided.plan.added;
    let wide = |args: &[OsString]| -> Vec<Line> {
        args.iter().map(|arg| arg.encode_wide().collect()).collect()
    };
    let (first, rest) = decided.plan.args.split_at(in_front);
    let second = &rest[kept..rest.len() - (own - kept)];
    let line = with_added(&command_line(), &wide(first), kept, &wide(second));

    let mut command = match command_for(program, &decided.plan.args, &line) {
        Ok(command) => command,
        Err(error) => {
            decided.did_not_start(dir);
            return not_started(name, &error);
        }
    };
    decided.prepare(&mut command);
    // Before the agent exists, so that it is in the job and no key ends the
    // shim first. Without either the agent still runs.
    let job = proc::join_wrap_job().ok();
    let _ = crate::platform::console::survive_ctrl_c_and_break();
    let started = command.spawn();
    if started.is_err() {
        decided.did_not_start(dir);
    }
    let ended = started.and_then(|mut agent| agent.wait());
    // On an error too: the job would end this process before it says why.
    if let Some(job) = job {
        job.let_go();
    }
    match ended {
        // All of the code, of which an `ExitCode` holds one byte.
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => not_started(name, &error),
    }
}

/// The line this process was started with.
fn command_line() -> Line {
    use windows_sys::Win32::System::Environment::GetCommandLineW;
    // SAFETY: Windows answers a NUL-terminated line that stays as it is for as
    // long as the process lives.
    unsafe {
        let line = GetCommandLineW();
        let len = (0..).take_while(|&at| *line.add(at) != 0).count();
        std::slice::from_raw_parts(line, len).to_vec()
    }
}

/// What starts `program` with `args`, which are `line` as it was written. What is
/// started does not look for programs in the working folder, which can be
/// somebody else's project, as no agent in a pane of its own does.
fn command_for(program: &Path, args: &[OsString], line: &[u16]) -> io::Result<Command> {
    let mut command = if !is_batch_file(program) {
        let mut command = Command::new(program);
        command.raw_arg(OsString::from_wide(line));
        command
    } else if let Some((program, script)) = npm_starts(program, std::env::var_os("PATH").as_deref())
    {
        let mut command = Command::new(program);
        if let Some(script) = script {
            let script: Line = script.as_os_str().encode_wide().collect();
            command.raw_arg(OsString::from_wide(&quoted(&script)));
        }
        command.raw_arg(OsString::from_wide(line));
        command
    } else {
        let refused = |why: &str| {
            let why = format!("not started through {}: {why}", program.display());
            io::Error::new(io::ErrorKind::InvalidInput, why)
        };
        if let Some(why) = crate::platform::shell::cmd_exe_refusal_here() {
            let path = std::env::var_os("PATH");
            return Err(match npm_launcher(program, path.as_deref()) {
                Some(NpmLauncher::NoNode) => {
                    io::Error::new(io::ErrorKind::NotFound, no_node(program))
                }
                _ => refused(&why),
            });
        }
        let args: Option<Vec<&str>> = args.iter().map(|arg| arg.to_str()).collect();
        let (Some(batch), Some(args)) = (program.to_str(), args) else {
            return Err(refused("its path or an argument is not Unicode text"));
        };
        let line = for_batch_file(batch, &args).map_err(refused)?;
        let mut command = Command::new(system_program("cmd.exe")?);
        command.args(["/d", "/e:on", "/v:off"]);
        command.args(line.args).envs(line.env);
        command
    };
    crate::platform::shell::skip_working_directory(&mut command);
    Ok(command)
}

/// What the launcher npm wrote at `batch` starts ([`npm_launcher`]), with the
/// search path `path`. `None` also when Node is missing, for `cmd.exe` to say
/// so. `wrap` asks the same, so npm's launcher is started the same way by both
/// (PRD #2828).
pub(crate) fn npm_starts(batch: &Path, path: Option<&OsStr>) -> Option<(PathBuf, Option<PathBuf>)> {
    match npm_launcher(batch, path)? {
        NpmLauncher::Starts(program, script) => Some((program, script)),
        NpmLauncher::NoNode => None,
    }
}

/// What a launcher npm wrote starts.
pub(crate) enum NpmLauncher {
    /// A program, or Node with the script.
    Starts(PathBuf, Option<PathBuf>),
    /// Node, which is neither beside the launcher nor on the search path.
    NoNode,
}

/// Why npm's launcher at `batch` is not started ([`NpmLauncher::NoNode`]).
pub(crate) fn no_node(batch: &Path) -> String {
    format!(
        "{} needs Node.js, and no `node` is on the agent's PATH",
        crate::platform::shell::shown_folder(batch)
    )
}

/// Read the launcher npm wrote at `batch`, looking for Node beside it and then
/// on `path`, the search path of what is started. `None` when it is no such
/// launcher or its target is not there.
pub(crate) fn npm_launcher(batch: &Path, path: Option<&OsStr>) -> Option<NpmLauncher> {
    const MOST: u64 = 4 * 1024;
    let text = super::read_up_to(batch, MOST)?;
    let target = npms_target(std::str::from_utf8(&text).ok()?)?;
    let dir = batch.parent()?;
    let file = dir.join(target.file);
    if !file.is_file() {
        return None;
    }
    if !target.by_node {
        return (!is_batch_file(&file)).then_some(NpmLauncher::Starts(file, None));
    }
    let beside = dir.join("node.exe");
    let node = if beside.is_file() {
        Some(beside)
    } else {
        path.and_then(|path| find_program(path, "node"))
            .filter(|node| !is_batch_file(node))
    };
    Some(match node {
        Some(node) => NpmLauncher::Starts(node, Some(file)),
        None => NpmLauncher::NoNode,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;

    /// Something to install as the deck: a program that waits when it is asked.
    fn deck_in(dir: &Path) -> PathBuf {
        let deck = dir.join("deck.exe");
        std::fs::copy(system_program("ping.exe").unwrap(), &deck).unwrap();
        deck
    }

    fn installed(root: &Path, deck: &Path) -> PathBuf {
        install(&root.join("telemetry"), deck.to_str().unwrap()).expect("install the shims")
    }

    #[test]
    fn the_shims_are_the_deck_itself_and_stay_when_it_is_the_same() {
        let root = crate::test_temp::tempdir().unwrap();
        let deck = deck_in(root.path());
        let dir = installed(root.path(), &deck);
        for name in PROGRAMS {
            let shim = dir.join(file_name(name));
            assert!(same_file(&deck, &shim), "{name}");
            assert!(is_shim(&shim), "{name}");
        }
        assert!(!is_shim(&deck));
        assert_eq!(installed(root.path(), &deck), dir);
        assert!(same_file(&deck, &dir.join("claude.exe")));
    }

    /// An upgrade, Scoop's change of folder, an uninstall: the deck is replaced
    /// or gone while a shim made of it still runs.
    #[test]
    fn a_replaced_deck_gets_shims_of_its_own_while_an_old_one_runs() {
        let root = crate::test_temp::tempdir().unwrap();
        let deck = deck_in(root.path());
        let dir = installed(root.path(), &deck);
        let mut old = Command::new(dir.join("claude.exe"))
            .args(["-n", "31", "127.0.0.1"])
            .envs(crate::test_isolation::unreachable_endpoints())
            .stdout(Stdio::null())
            .spawn()
            .expect("run a shim");

        std::fs::rename(&deck, root.path().join("deck.before.exe")).expect("move the deck away");
        std::fs::copy(system_program("where.exe").unwrap(), &deck).unwrap();
        assert_eq!(installed(root.path(), &deck), dir);
        for name in PROGRAMS {
            assert!(same_file(&deck, &dir.join(file_name(name))), "{name}");
        }
        assert!(old.try_wait().unwrap().is_none(), "the old one ended");

        old.kill().unwrap();
        old.wait().unwrap();
        installed(root.path(), &deck);
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().ends_with(OLD_SUFFIX))
            .collect();
        assert!(left.is_empty(), "{left:?}");
        // With no shim running, the deck's own file can be replaced and deleted,
        // although its shims are links to it.
        std::fs::copy(system_program("ping.exe").unwrap(), &deck).expect("write over the deck");
        std::fs::remove_file(&deck).expect("delete the deck");
        assert!(dir.join("claude.exe").is_file());
    }

    /// What is in the shim directory is the deck's own program, whose rights
    /// installing the shims again must not narrow to one user.
    #[test]
    fn installing_twice_leaves_the_decks_rights_alone() {
        let root = crate::test_temp::tempdir().unwrap();
        let deck = deck_in(root.path());
        let rights = || {
            let file = std::fs::File::open(&deck).unwrap();
            let handle = std::os::windows::io::AsRawHandle::as_raw_handle(&file);
            format!("{:?}", fsperm::read_dacl(handle).unwrap())
        };
        let before = rights();
        installed(root.path(), &deck);
        installed(root.path(), &deck);
        assert_eq!(rights(), before);
    }

    /// Two decks start at once on one state folder: what the other one is
    /// putting there stays, and what one that is gone left does not.
    #[test]
    fn another_decks_unfinished_shim_stays_while_that_deck_runs() {
        let root = crate::test_temp::tempdir().unwrap();
        let deck = deck_in(root.path());
        let dir = installed(root.path(), &deck);
        let mut other = Command::new(system_program("ping.exe").unwrap())
            .args(["-n", "31", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let theirs = dir.join(staged_name("claude", other.id()));
        // Left by an earlier process that had this one's number.
        let ours = dir.join(staged_name("claude", std::process::id()));
        for staged in [&theirs, &ours] {
            std::fs::write(staged, "half of it").unwrap();
        }
        installed(root.path(), &deck);
        assert!(theirs.is_file(), "the other deck lost its file");
        assert!(!ours.exists());
        let pid = other.id();
        other.kill().unwrap();
        other.wait().unwrap();
        drop(other);
        installed(root.path(), &deck);
        assert!(!theirs.exists(), "process {pid} is gone");
    }

    #[test]
    fn a_folder_others_could_write_to_gets_no_shims() {
        let root = crate::test_temp::tempdir().unwrap();
        let deck = deck_in(root.path());
        let dir = root.path().join("telemetry").join(DIR_NAME);
        std::fs::create_dir_all(&dir).unwrap();
        let opened = Command::new(system_program("icacls.exe").unwrap())
            .arg(&dir)
            .args(["/grant", "*S-1-1-0:(OI)(CI)M"])
            .output()
            .unwrap();
        assert!(opened.status.success(), "{opened:?}");
        let refused = install(&root.path().join("telemetry"), deck.to_str().unwrap());
        assert!(refused.is_err(), "{refused:?}");
    }

    /// However the shim folder is written on `PATH`, and whatever is linked to a
    /// shim, the agent is what is found, or nothing.
    #[test]
    fn no_spelling_of_a_shim_is_taken_for_the_agent() {
        let root = crate::test_temp::tempdir().unwrap();
        let deck = deck_in(root.path());
        let dir = installed(root.path(), &deck);
        let junction = root.path().join("junction");
        crate::project_resolve::folder_links::link_folder(&dir, &junction);
        let drive = Drive::for_folder(&dir);
        let shown = dir.to_str().unwrap();
        let spellings: Vec<PathBuf> = [
            shown.to_string(),
            shown.to_uppercase(),
            shown.to_lowercase(),
            format!(r"{shown}\."),
            format!(r"{shown}\..\{DIR_NAME}\"),
            format!(r"\\?\{shown}"),
            junction.to_str().unwrap().to_string(),
            short(&dir),
            format!(r"{}\", drive.0),
        ]
        .into_iter()
        .map(PathBuf::from)
        .collect();
        for spelling in &spellings {
            assert!(spelling.join("claude.exe").is_file(), "{spelling:?}");
        }
        let path = std::env::join_paths(&spellings).unwrap();
        assert_eq!(resolve("claude", Some(&path), &dir), None);

        let agent = root.path().join("agent");
        std::fs::create_dir(&agent).unwrap();
        std::fs::write(agent.join("claude.cmd"), "@echo off\r\n").unwrap();
        // The script for `sh` beside it starts nothing on Windows.
        std::fs::write(agent.join("claude"), "#!/bin/sh\n").unwrap();
        let path = std::env::join_paths(spellings.iter().chain([&agent])).unwrap();
        assert_eq!(
            resolve("claude", Some(&path), &dir),
            Some(agent.join("claude.cmd"))
        );
    }

    /// A drive letter that stands for a folder, until it is dropped.
    struct Drive(String);

    impl Drive {
        fn for_folder(folder: &Path) -> Self {
            let subst = system_program("subst.exe").unwrap();
            ('G'..='Z')
                .rev()
                .map(|letter| format!("{letter}:"))
                .find(|drive| {
                    Command::new(&subst)
                        .arg(drive)
                        .arg(folder)
                        .output()
                        .is_ok_and(|made| made.status.success())
                })
                .map(Self)
                .expect("a free drive letter")
        }
    }

    impl Drop for Drive {
        fn drop(&mut self) {
            let _ = Command::new(system_program("subst.exe").unwrap())
                .args([&self.0, "/d"])
                .output();
        }
    }

    /// The shim of a deck linked under another name in a folder nobody marked:
    /// this program itself is no agent either.
    #[test]
    fn this_program_is_never_the_agent() {
        let root = crate::test_temp::tempdir().unwrap();
        let this = std::env::current_exe().unwrap();
        let linked = root.path().join("claude.exe");
        if std::fs::hard_link(&this, &linked).is_err() {
            // The test program is on another disk: no such link there.
            return;
        }
        let path = std::env::join_paths([root.path()]).unwrap();
        assert_eq!(resolve("claude", Some(&path), root.path()), None);
    }

    #[test]
    fn a_folder_relative_to_the_project_is_not_searched() {
        assert_eq!(
            resolve("claude", Some(OsStr::new(r".;bin;\")), Path::new("")),
            None
        );
    }

    /// `path` with the short names Windows gives long ones, where the disk has
    /// them, and as it is where not.
    fn short(path: &Path) -> String {
        use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut buf = [0u16; 1024];
        // SAFETY: `wide` is NUL-terminated, and `buf` is passed with its length.
        let len = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        assert!(len > 0 && (len as usize) < buf.len());
        String::from_utf16(&buf[..len as usize]).unwrap()
    }

    /// PRD #2828: Node is looked for beside the launcher and then on the search
    /// path of what is started, not on this process's, and a missing one is told
    /// from a file that is no launcher of npm's.
    #[test]
    fn npms_launcher_is_started_with_the_node_of_the_given_path() {
        let root = crate::test_temp::tempdir().unwrap();
        let dir = |name: &str| {
            let dir = root.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        };
        let (tools, nodes, empty) = (dir("tools"), dir("nodes"), dir("empty"));
        let script = dir(r"tools\node_modules\x").join("cli.js");
        std::fs::write(&script, "").unwrap();
        let batch = tools.join("x.cmd");
        std::fs::write(
            &batch,
            "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\
             IF EXIST \"%dp0%\\node.exe\" (\r\nSET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\nSET \"_prog=node\"\r\n\
             SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\
             endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\x\\cli.js\" %*\r\n",
        )
        .unwrap();
        let node = nodes.join("node.exe");
        std::fs::copy(system_program("ping.exe").unwrap(), &node).unwrap();
        let starts = |path: Option<&Path>| match npm_launcher(&batch, path.map(Path::as_os_str)) {
            Some(NpmLauncher::Starts(program, Some(js))) => {
                assert_eq!(js.canonicalize().unwrap(), script.canonicalize().unwrap());
                Some(program.canonicalize().unwrap())
            }
            Some(NpmLauncher::NoNode) => None,
            _ => panic!("npm's launcher was not read"),
        };
        assert_eq!(starts(Some(&nodes)), Some(node.canonicalize().unwrap()));
        assert_eq!(starts(Some(&empty)), None);
        assert_eq!(starts(None), None);
        assert!(npm_starts(&batch, Some(empty.as_os_str())).is_none());
        std::fs::write(&batch, "@node x.js\r\n").unwrap();
        assert!(npm_launcher(&batch, Some(nodes.as_os_str())).is_none());
    }

    #[test]
    fn npms_launchers_are_certain_and_others_are_not() {
        let root = crate::test_temp::tempdir().unwrap();
        let batch = |text: &str| {
            let path = root.path().join("codex.cmd");
            std::fs::write(&path, text).unwrap();
            launcher_is_certain("codex", &path)
        };
        let npms = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\
            endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n";
        assert!(batch(npms));
        assert!(!batch(&format!("SET CODEX_HOME=C:\\x\r\n{npms}")));
        assert!(!batch("@codex-real.exe %*\r\n"));
        assert!(launcher_is_certain(
            "codex",
            &system_program("ping.exe").unwrap()
        ));
    }
}

//! The deck runs no library a project folder or a folder on `PATH` holds
//! (PRD #2829).
//!
//! The deck opens a `conpty.dll` for every pane where one is beside its own
//! program. Looked for by its bare name, Windows also takes one from the
//! working folder, which for a daemon the TUI started and for `wrap` is a
//! project, and then from the folders on `PATH`: a cloned repository would run
//! its code as the user. These tests plant such a library in both places.
#![cfg(windows)]

#[path = "support/windows_deck.rs"]
mod windows_deck;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use windows_deck::{Daemon, Start, WAIT, isolated, runtime, serving, wait_until};

/// Names the file the planted library writes when something loads it.
const LOADED_ENV: &str = "TEST_CONPTY_LOADED";

/// A `conpty.dll` with the three names the deck asks one for. It says that it
/// was loaded, and opens no console.
const PLANTED: &str = r#"
#[no_mangle]
pub extern "system" fn DllMain(_: *mut u8, reason: u32, _: *mut u8) -> i32 {
    if reason == 1 {
        if let Some(file) = std::env::var_os("LOADED") {
            let _ = std::fs::write(file, format!("{:?}", std::env::current_exe()));
        }
    }
    1
}
#[no_mangle]
pub extern "system" fn CreatePseudoConsole(_: u32, _: usize, _: usize, _: u32, _: usize) -> i32 { -1 }
#[no_mangle]
pub extern "system" fn ResizePseudoConsole(_: usize, _: u32) -> i32 { -1 }
#[no_mangle]
pub extern "system" fn ClosePseudoConsole(_: usize) {}
"#;

/// A program that opens `conpty.dll` by its bare name, as the deck once did.
const CARELESS: &str = r#"
#[link(name = "kernel32")]
extern "system" { fn LoadLibraryW(name: *const u16) -> usize; }
fn main() {
    let name: Vec<u16> = "conpty.dll".encode_utf16().chain(Some(0)).collect();
    std::process::exit(if unsafe { LoadLibraryW(name.as_ptr()) } == 0 { 3 } else { 0 });
}
"#;

fn compile(name: &str, source: &str, kind: &str, made: &str) -> PathBuf {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join("windows_dll_search");
    std::fs::create_dir_all(&base).unwrap();
    // One build per test process, so that no two write the same file.
    let source_file = base.join(format!("{name}-{}.rs", std::process::id()));
    let output = source_file.with_extension(made);
    std::fs::write(
        &source_file,
        source.replace("\"LOADED\"", &format!("{LOADED_ENV:?}")),
    )
    .unwrap();
    let built = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args(["--edition", "2021", "--crate-name", name, "--crate-type"])
        .arg(kind)
        .arg("-o")
        .arg(&output)
        .arg(&source_file)
        .current_dir(&base)
        .output()
        .expect("run rustc");
    assert!(built.status.success(), "{built:?}");
    output
}

/// Put the planted `conpty.dll` in `folder`.
fn plant(folder: &Path) {
    static LIBRARY: OnceLock<PathBuf> = OnceLock::new();
    let library = LIBRARY.get_or_init(|| compile("planted", PLANTED, "cdylib", "dll"));
    std::fs::copy(library, folder.join("conpty.dll")).expect("plant the library");
}

/// Scenario: Plant a `conpty.dll` in the folder the deck is started in and in one on `PATH`, start a pane in the deck, and in that pane run the deck's `wrap`, which opens a pseudo console of its own in the project. Both show what they run, and neither library was loaded. A program that opens the library by its bare name does load each of them.
#[test]
fn a_library_in_the_working_folder_or_on_path_is_not_loaded() {
    let root = windows_deck::test_temp::tempdir().expect("tempdir");
    let on_path = root.path().join("on-path");
    let empty = root.path().join("empty");
    for folder in [&on_path, &empty] {
        std::fs::create_dir(folder).unwrap();
    }
    plant(&on_path);
    let loaded = root.path().join("loaded");
    let loaded_text = loaded.to_str().expect("UTF-8 path").to_string();

    let deck = Daemon::start_installed_with(
        Start::Detached,
        &[(LOADED_ENV, &loaded_text)],
        &[on_path.clone()],
        |bin| plant(bin.parent().expect("the daemon's folder")),
    );
    let project = deck.dir.path().to_path_buf();
    assert!(project.join("conpty.dll").is_file());

    // The control: the planted library works, from either place.
    let careless = compile("careless", CARELESS, "bin", "exe");
    for (cwd, path) in [(&project, &empty), (&empty, &on_path)] {
        let ran = Command::new(&careless)
            .current_dir(cwd)
            .env("PATH", path)
            .env(LOADED_ENV, &loaded)
            .status()
            .expect("run the control");
        assert!(ran.success(), "the control found no conpty.dll: {ran:?}");
        std::fs::remove_file(&loaded).expect("the planted library says it was loaded");
    }

    let env = [(LOADED_ENV.to_string(), loaded_text)];
    let plain = deck.start_agent(
        "cmd.exe /d /c \"echo from-a-pane& ping -n 60 127.0.0.1 >nul\"",
        &env,
    );
    deck.pane(&plain)
        .wait_for("from-a-pane", WAIT)
        .expect("the pane shows its output");
    let wrapped = deck.start_agent(
        &format!(
            "\"{}\" wrap --agent codex -- cmd.exe /d /c \"echo from-wrap& ping -n 60 127.0.0.1 >nul\"",
            deck.program.display()
        ),
        &env,
    );
    deck.pane(&wrapped)
        .wait_for("from-wrap", WAIT)
        .expect("wrap shows its output");
    assert!(
        !loaded.exists(),
        "the deck loaded a planted conpty.dll into {:?}",
        std::fs::read_to_string(&loaded)
    );
}

/// Scenario: Start the daemon in a project folder, as the TUI does, then delete that folder. The daemon keeps running and does not hold it.
#[test]
fn the_daemon_does_not_stay_in_the_folder_it_was_started_in() {
    let root = windows_deck::test_temp::tempdir().expect("tempdir");
    let project = root.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"));
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("DOT_AGENT_DECK_") {
            command.env_remove(name);
        }
    }
    let mut daemon = command
        .args(["daemon", "serve"])
        .envs(isolated(root.path(), "deck"))
        .current_dir(&project)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start the daemon");
    let runtime = runtime();
    let attach = PathBuf::from(windows_deck::pipes(root.path(), "deck").1);
    let answered = wait_until(WAIT, || serving(&runtime, &attach).is_some());
    let removed = wait_until(Duration::from_secs(10), || {
        std::fs::remove_dir(&project).is_ok()
    });
    let still_runs = serving(&runtime, &attach).is_some();
    let _ = daemon.kill();
    let _ = daemon.wait();
    assert!(answered, "no daemon answered");
    assert!(removed, "the daemon holds the folder it was started in");
    assert!(still_runs);
}

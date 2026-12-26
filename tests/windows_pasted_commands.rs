//! The commands the deck prints for a person to paste, read by the shells a
//! Windows terminal opens (PRD #2828): `cmd.exe`, Windows PowerShell and
//! PowerShell 7. Each gets the line on its stdin, where it reads it as it reads
//! a typed one, and the built `dot-agent-deck.exe` is the program the line runs.
#![cfg(windows)]

#[path = "../src/test_temp.rs"]
mod test_temp;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use dot_agent_deck::hook_binary::shell_program;
use dot_agent_deck::project_trust::approve_command;
use dot_agent_deck::trust_cli::PANE_IDENTITY_ENV;

const DECK: &str = env!("CARGO_BIN_EXE_dot-agent-deck");

/// The three shells, each reading commands from its stdin. PowerShell 7 is on
/// the CI image and may be missing elsewhere.
fn shells() -> Vec<(PathBuf, &'static [&'static str])> {
    const POWERSHELL: &[&str] = &["-NoProfile", "-NonInteractive", "-Command", "-"];
    let dir = |name: &str, fallback: &str| {
        std::env::var_os(name).map_or_else(|| PathBuf::from(fallback), PathBuf::from)
    };
    let system = dir("SystemRoot", r"C:\Windows").join("System32");
    let pwsh = dir("ProgramFiles", r"C:\Program Files").join(r"PowerShell\7\pwsh.exe");
    let mut shells: Vec<(PathBuf, &'static [&'static str])> = vec![
        (system.join("cmd.exe"), &["/D", "/Q"]),
        (
            system.join(r"WindowsPowerShell\v1.0\powershell.exe"),
            POWERSHELL,
        ),
    ];
    if pwsh.is_file() || std::env::var_os("CI").is_some() {
        shells.push((pwsh, POWERSHELL));
    }
    shells
}

/// What `line`, pasted into `shell`, prints, with the built deck on `PATH` and
/// its state in `state`.
fn paste(shell: &(PathBuf, &[&str]), line: &str, state: &Path) -> String {
    let deck_dir = Path::new(DECK).parent().expect("the deck's folder");
    let mut path = deck_dir.as_os_str().to_owned();
    path.push(";");
    path.push(std::env::var_os("PATH").unwrap_or_default());
    let mut command = Command::new(&shell.0);
    command
        .args(shell.1)
        .current_dir(state)
        .env("PATH", path)
        .env("DOT_AGENT_DECK_STATE_DIR", state)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in PANE_IDENTITY_ENV {
        command.env_remove(name);
    }
    let mut child = command
        .spawn()
        .unwrap_or_else(|e| panic!("start {}: {e}", shell.0.display()));
    let mut stdin = child.stdin.take().expect("a piped stdin");
    write!(stdin, "{line}\r\n").expect("paste the line");
    drop(stdin);
    let output = child.wait_with_output().expect("the shell ends");
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Scenario: for a plain folder and for folders with characters the shells
/// treat specially, paste the approve command the deck prints into each shell:
/// it approves exactly that folder's orchestration. Then delete the folder and
/// paste a `trust revoke` of the path `trust list` prints: the approval is gone,
/// and the one of the folder beside it stays.
#[test]
fn an_approval_is_given_and_taken_back_by_pasted_commands() {
    let scratch = test_temp::tempdir().expect("a scratch folder");
    for (n, shell) in shells().iter().enumerate() {
        for (m, (folder, orchestration)) in [
            ("plain", "team"),
            ("my project", "my team"),
            ("it's (r&d), x^y", "a & b, c"),
        ]
        .into_iter()
        .enumerate()
        {
            let state = scratch.path().join(format!("state-{n}-{m}"));
            std::fs::create_dir(&state).unwrap();
            let projects = scratch.path().join(format!("projects-{n}-{m}"));
            let project = projects.join(folder);
            let beside = projects.join(format!("{folder}2"));
            for dir in [&project, &beside] {
                std::fs::create_dir_all(dir).unwrap();
                std::fs::write(
                    dir.join(".dot-agent-deck.toml"),
                    format!(
                        "[[orchestrations]]\nname = \"{orchestration}\"\n\n\
                         [[orchestrations.roles]]\nname = \"lead\"\ncommand = \"claude\"\n\
                         start = true\n"
                    ),
                )
                .unwrap();
                let line = format!("{} --yes", approve_command(dir, orchestration));
                let said = paste(shell, &line, &state);
                assert!(
                    said.contains(&format!("Approved orchestration '{orchestration}'")),
                    "{} given {line}: {said}",
                    shell.0.display()
                );
            }
            // The path as the deck itself lists it, up to the name after it.
            let listed = paste(shell, "dot-agent-deck trust list", &state);
            let path = listed
                .lines()
                .filter_map(|l| l.split_once(&format!("  {orchestration}  approved ")))
                .map(|(path, _)| path.to_string())
                .find(|path| path.ends_with(&format!(r"\{folder}")))
                .unwrap_or_else(|| panic!("{folder} is not listed: {listed}"));
            assert!(!path.contains(r"\\?\"), "{path}");

            std::fs::remove_dir_all(&project).unwrap();
            let line = approve_command(Path::new(&path), orchestration).replacen(
                "trust approve",
                "trust revoke",
                1,
            );
            let said = paste(shell, &line, &state);
            assert!(
                said.contains("Revoked 1 approval of project"),
                "{} given {line}: {said}",
                shell.0.display()
            );
            let left = paste(shell, "dot-agent-deck trust list", &state);
            assert!(!left.contains(&format!(r"\{folder}  ")), "{left}");
            assert!(left.contains(&format!(r"\{folder}2  ")), "{left}");
        }
    }
}

/// Scenario: paste into `cmd.exe` the command as the deck wrote it before, with
/// the folder in single quotes: it approves nothing, so the test above can tell
/// the two spellings apart.
#[test]
fn a_folder_in_single_quotes_is_not_approved_in_cmd() {
    let scratch = test_temp::tempdir().expect("a scratch folder");
    let line = format!(
        "dot-agent-deck trust approve '{}' --orchestration team --yes",
        scratch.path().display()
    );
    std::fs::write(
        scratch.path().join(".dot-agent-deck.toml"),
        "[[orchestrations]]\nname = \"team\"\n\n[[orchestrations.roles]]\n\
         name = \"lead\"\ncommand = \"claude\"\nstart = true\n",
    )
    .unwrap();
    let [cmd, powershell, ..] = &shells()[..] else {
        panic!("cmd.exe and Windows PowerShell")
    };
    let said = paste(cmd, &line, scratch.path());
    assert!(!said.contains("Approved orchestration"), "{said}");
    let said = paste(powershell, &line, scratch.path());
    assert!(said.contains("Approved orchestration"), "{said}");
}

/// Scenario: put the deck in a plain folder and in one with a space, and paste
/// a command that names it by its path, as a hook notice does, into each shell:
/// the deck runs and prints its version.
#[test]
fn a_program_named_by_its_path_runs_in_every_shell() {
    let scratch = test_temp::tempdir().expect("a scratch folder");
    for folder in ["plain", "Agent Deck (x)"] {
        let dir = scratch.path().join(folder);
        std::fs::create_dir(&dir).unwrap();
        let deck = dir.join("dot-agent-deck.exe");
        std::fs::copy(DECK, &deck).expect("copy the deck");
        for shell in shells() {
            let line = format!("{} --version", shell_program(deck.to_str().unwrap()));
            let said = paste(&shell, &line, scratch.path());
            assert!(
                said.contains("dot-agent-deck "),
                "{} given {line}: {said}",
                shell.0.display()
            );
        }
    }
}

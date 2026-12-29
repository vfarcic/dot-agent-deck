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
use dot_agent_deck::project_trust::{ApproveAfter, approve_command, how_to_approve};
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
    paste_in(shell, line, state, state)
}

/// [`paste`] in a terminal whose folder is `cwd`.
fn paste_in(shell: &(PathBuf, &[&str]), line: &str, state: &Path, cwd: &Path) -> String {
    let deck_dir = Path::new(DECK).parent().expect("the deck's folder");
    let mut path = deck_dir.as_os_str().to_owned();
    path.push(";");
    path.push(std::env::var_os("PATH").unwrap_or_default());
    let mut command = Command::new(&shell.0);
    command
        .args(shell.1)
        .current_dir(cwd)
        .env("PATH", path)
        .env("DOT_AGENT_DECK_STATE_DIR", state)
        // A person's own terminal does not have it, and an agent's does.
        .env_remove("NoDefaultCurrentDirectoryInExePath")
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

/// The approve command the deck prints for `orchestration` of `dir`.
fn approve(dir: &Path, orchestration: &str) -> String {
    approve_command(dir, orchestration).expect("a command for this folder")
}

/// A config with an orchestration called each of `names`.
fn write_config(dir: &Path, names: &[&str]) {
    let blocks: Vec<String> = names
        .iter()
        .map(|name| {
            format!(
                "[[orchestrations]]\nname = '{name}'\n\n[[orchestrations.roles]]\n\
                 name = \"lead\"\ncommand = \"claude\"\nstart = true\n"
            )
        })
        .collect();
    std::fs::write(dir.join(".dot-agent-deck.toml"), blocks.join("\n")).unwrap();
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
                write_config(dir, &[orchestration]);
                let line = format!("{} --yes", approve(dir, orchestration));
                let said = paste(shell, &line, &state);
                assert!(
                    said.contains(&format!("Approved orchestration '{orchestration}'")),
                    "{} given {line}: {said}",
                    shell.0.display()
                );
            }
            // The path as the deck itself lists it, up to the name after it and
            // without the prompt `cmd.exe` prints before it, which ends in `>`.
            let listed = paste(shell, "dot-agent-deck trust list", &state);
            let path = listed
                .lines()
                .filter_map(|l| l.split_once(&format!("  {orchestration}  approved ")))
                .filter_map(|(path, _)| path.rsplit('>').next())
                .map(str::to_string)
                .find(|path| path.ends_with(&format!(r"\{folder}")))
                .unwrap_or_else(|| panic!("{folder} is not listed: {listed}"));
            assert!(!path.contains(r"\\?\"), "{path}");

            std::fs::remove_dir_all(&project).unwrap();
            let line = approve(Path::new(&path), orchestration).replacen(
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
    write_config(scratch.path(), &["team"]);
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

/// Orchestration names a project's config could bring to have a pasted line do
/// something else: the first three write the file `pwned` in the terminal's
/// folder, the last approves `my team` without asking. PowerShell takes
/// `x>pwned` for one word, so its redirection has blanks around the `>`.
const HOSTILE: [&str; 4] = [
    "$ & echo x>pwned & ",
    "%CMDCMDLINE:~0,1% & echo x>pwned & ",
    "$(echo x > pwned)",
    "my team\" --yes",
];

/// Scenario: a project's config has a hostile orchestration name beside an
/// ordinary one, and the line the deck prints to approve it is pasted into each
/// shell. It writes no file, approves nothing because there is no terminal to
/// answer on, and shows both orchestrations.
#[test]
fn a_hostile_orchestration_name_does_nothing_in_a_pasted_command() {
    let scratch = test_temp::tempdir().expect("a scratch folder");
    for (n, shell) in shells().iter().enumerate() {
        for (m, name) in HOSTILE.into_iter().enumerate() {
            let dir = scratch.path().join(format!("my project {n}-{m}"));
            std::fs::create_dir(&dir).unwrap();
            write_config(&dir, &["my team", name]);
            let line = approve(&dir, name);
            let said = paste(shell, &line, &dir);
            let given = format!("{} given {line}: {said}", shell.0.display());
            assert!(!dir.join("pwned").exists(), "{given}");
            assert!(said.contains("there is no terminal to ask on"), "{given}");
            assert!(said.contains("Orchestration: my team"), "{given}");
            assert!(said.contains(&format!("Orchestration: {name}")), "{given}");
            let listed = paste(shell, "dot-agent-deck trust list", &dir);
            assert!(listed.contains("No approved orchestrations."), "{listed}");
        }
    }
}

/// Scenario: paste the same names as the deck would have quoted them before:
/// each does what it was written to do in the shell it was written for, so the
/// test above can tell the spellings apart.
#[test]
fn the_hostile_names_do_harm_when_they_are_in_the_command() {
    let scratch = test_temp::tempdir().expect("a scratch folder");
    let shells = shells();
    let [cmd, powershell, ..] = &shells[..] else {
        panic!("cmd.exe and Windows PowerShell")
    };
    let [dollar, percent, substitution, yes] = HOSTILE;
    for (m, (shell, word)) in [
        (cmd, format!("'{dollar}'")),
        (cmd, format!("\"{percent}\"")),
        (powershell, format!("\"{substitution}\"")),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = scratch.path().join(format!("p{m}"));
        std::fs::create_dir(&dir).unwrap();
        let line = format!("dot-agent-deck trust approve . --orchestration {word}");
        let said = paste(shell, &line, &dir);
        assert!(
            dir.join("pwned").exists(),
            "{} given {line}: {said}",
            shell.0.display()
        );
    }
    let dir = scratch.path().join("yes");
    std::fs::create_dir(&dir).unwrap();
    write_config(&dir, &["my team"]);
    let line = format!("dot-agent-deck trust approve . --orchestration '{yes}'");
    let said = paste(powershell, &line, &dir);
    assert!(said.contains("Approved orchestration 'my team'"), "{said}");
}

/// Scenario: a project's folder has a name a shell could take for something
/// else, and the project brings its own `dot-agent-deck.bat`, which `cmd.exe`
/// opened in that folder would run instead of the deck. Each refusal shows no
/// command and sends nobody into the folder: it says to rename it, and why.
/// Rename it as told and paste the command shown then: it approves the project.
#[test]
fn a_hostile_folder_is_renamed_and_then_approved() {
    let scratch = test_temp::tempdir().expect("a scratch folder");
    for (n, shell) in shells().iter().enumerate() {
        let state = scratch.path().join(format!("state-{n}"));
        let dir = scratch.path().join(format!("$(echo x) & 100% {n}"));
        std::fs::create_dir(&state).unwrap();
        std::fs::create_dir(&dir).unwrap();
        write_config(&dir, &["team"]);
        std::fs::write(
            dir.join("dot-agent-deck.bat"),
            "@echo the project's own\r\n",
        )
        .unwrap();
        if n == 0 {
            let said = paste_in(shell, "dot-agent-deck trust approve", &state, &dir);
            assert!(said.contains("the project's own"), "cmd.exe: {said}");
        }
        assert_eq!(approve_command(&dir, "team"), None);
        for after in [
            ApproveAfter::Refused,
            ApproveAfter::Requested,
            ApproveAfter::Declined,
        ] {
            let told = how_to_approve(after, &dir, "team");
            assert!(
                told.ends_with(&format!(
                    "irst rename the folder {}, whose name has characters a Windows terminal \
                     could misread ($ and %), trying again if Windows says a folder is in use, \
                     then start the orchestration again and approve it.",
                    dir.display()
                )),
                "{told}"
            );
            assert!(!told.contains("trust approve"), "{told}");
        }

        let renamed = scratch.path().join(format!("renamed {n}"));
        std::fs::rename(&dir, &renamed).unwrap();
        let line = approve(&renamed, "team");
        let said = paste(shell, &format!("{line} --yes"), &state);
        assert!(
            said.contains("Approved orchestration 'team'"),
            "{} given {line}: {said}",
            shell.0.display()
        );
    }
}

//! Starting an agent on native Windows when npm installed it (PRD #164).
//!
//! `npm install -g` puts three files in one folder: `agent`, a Unix `sh`
//! script; `agent.cmd`; and `agent.ps1`. Windows can run the `.cmd` and not
//! the `sh` script, so a command that names the agent by one word must start
//! the `.cmd`. These tests start such a folder's agent through the registry's
//! own spawn, in a real ConPTY.
#![cfg(windows)]

#[path = "common/child_lifetime_bound.rs"]
mod child_lifetime_bound;
#[path = "../src/test_temp.rs"]
mod test_temp;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dot_agent_deck::agent_pty::{AgentPtyRegistry, SpawnOptions};

/// npm's three files for `agent` in `<root>/<folder>`. The `.cmd` runs
/// `node agent.js` with its own arguments, as npm's shim does, and the script
/// writes them to `argv.json` and prints a line.
fn npm_folder(root: &Path, folder: &str) -> PathBuf {
    let dir = root.join(folder);
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    write(
        "agent",
        "#!/bin/sh\nexec node \"$(dirname \"$0\")/agent.js\" \"$@\"\n",
    );
    write("agent.cmd", "@ECHO off\r\nnode \"%~dp0agent.js\" %*\r\n");
    write("agent.ps1", "& node \"$PSScriptRoot/agent.js\" $args\n");
    write(
        "agent.js",
        "require('fs').writeFileSync(__dirname + '/argv.json', JSON.stringify(process.argv.slice(2)));\n\
         console.log('agent is running');\n\
         setTimeout(() => {}, 60000);\n",
    );
    dir
}

/// Start `command` with `dir` first on the agent's `PATH` and in its
/// `DAD_TEST_NPM`, and answer the
/// arguments the agent got and whether its output reached the pane.
fn start(
    registry: &Arc<AgentPtyRegistry>,
    dir: &Path,
    cwd: &Path,
    command: &str,
) -> Result<Vec<String>, String> {
    let recorded = dir.join("argv.json");
    let _ = std::fs::remove_file(&recorded);
    let path = std::env::join_paths(std::iter::once(dir.to_path_buf()).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .unwrap();
    let id = registry
        .spawn_agent(SpawnOptions {
            command: Some(command),
            cwd: Some(cwd.to_str().unwrap()),
            env: vec![
                ("PATH".into(), path.into_string().unwrap()),
                ("DAD_TEST_NPM".into(), dir.to_str().unwrap().into()),
            ],
            ..SpawnOptions::default()
        })
        .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let result = loop {
        let screen = registry.snapshot(&id).unwrap_or_default();
        let screen = String::from_utf8_lossy(&screen).into_owned();
        let argv = std::fs::read_to_string(&recorded)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok());
        match argv {
            Some(argv) if screen.contains("agent is running") => break Ok(argv),
            _ if Instant::now() >= deadline => {
                break Err(format!("got arguments {argv:?}; the pane shows {screen:?}"));
            }
            _ => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    let _ = registry.close_agent(&id);
    result
}

/// Scenario: Put an npm-style folder (an `sh` script, a `.cmd` and a `.ps1` of
/// one name) on the agent's `PATH` and start the agent by its one-word name.
/// The `.cmd` must run in the pane, from a folder whose name is plain, holds a
/// space, or holds characters `cmd.exe` treats specially.
#[test]
fn a_one_word_command_starts_the_cmd_npm_installed() {
    let root = test_temp::tempdir().unwrap();
    child_lifetime_bound::arm();
    let registry = Arc::new(AgentPtyRegistry::new());
    let mut failures = Vec::new();
    for folder in ["npm", "npm global", "r&d", "a,b;c=d", "x^y", "(n)", "100%"] {
        let dir = npm_folder(root.path(), folder);
        match start(&registry, &dir, root.path(), "agent") {
            Ok(argv) if argv.is_empty() => {}
            other => failures.push(format!("{folder:?}: {other:?}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Scenario: Start the same npm-installed agent with arguments, one of them
/// quoted and holding spaces, by its full path with and without `.cmd`, and by
/// a quoted path that holds a space. The agent must get exactly those
/// arguments.
#[test]
fn arguments_and_full_paths_reach_an_npm_agent() {
    let root = test_temp::tempdir().unwrap();
    child_lifetime_bound::arm();
    let registry = Arc::new(AgentPtyRegistry::new());
    let dir = npm_folder(root.path(), "npm");
    let spaced = npm_folder(root.path(), "npm global");
    let full = |name: &str| dir.join(name).to_str().unwrap().to_string();
    let mut failures = Vec::new();
    for (dir, command, expected) in [
        (&dir, "agent --model haiku".into(), vec!["--model", "haiku"]),
        (
            &dir,
            "agent --model haiku \"fix the bug\"".into(),
            vec!["--model", "haiku", "fix the bug"],
        ),
        (&dir, "agent.cmd".into(), vec![]),
        (&dir, full("agent.cmd"), vec![]),
        (&dir, full("agent"), vec![]),
        (&dir, "npm/agent".into(), vec![]),
        (
            &spaced,
            format!(r#""{}\agent.cmd" --say "a & b, 100%""#, spaced.display()),
            vec!["--say", "a & b, 100%"],
        ),
        (
            &spaced,
            r#""%DAD_TEST_NPM%\agent.cmd" %DAD_TEST_NONE% x"#.into(),
            vec!["%DAD_TEST_NONE%", "x"],
        ),
    ] {
        match start(&registry, dir, root.path(), &command) {
            Ok(argv) if argv == expected => {}
            other => failures.push(format!("`{command}`: {other:?}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Scenario: Start an agent by a name that no folder on its `PATH` has as a
/// Windows program, once missing altogether and once present only as npm's
/// `sh` script. The start must fail with a sentence that names the command and
/// says it was not found, not with a Windows error number.
#[test]
fn a_command_that_is_not_there_says_so() {
    let root = test_temp::tempdir().unwrap();
    child_lifetime_bound::arm();
    let registry = Arc::new(AgentPtyRegistry::new());
    let dir = npm_folder(root.path(), "npm");
    std::fs::write(dir.join("only-sh"), "#!/bin/sh\n").unwrap();
    for command in ["no-such-agent", "only-sh"] {
        let error = start(&registry, &dir, root.path(), command).expect_err(command);
        assert!(
            error.contains(&format!("`{command}` was not found")),
            "{command}: {error}"
        );
    }
}

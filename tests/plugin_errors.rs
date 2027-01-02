//! The errors of the watcher OpenCode's and Pi's plugins run go to a log, not
//! over the agent's screen (PRD #2828). The plugins' half, that they give the
//! watcher no stderr and name the log, is in
//! `pi-extension/test/inbox-receiver.test.ts`.

#[allow(clippy::duplicate_mod)] // once per file of a `fast_*` target
#[path = "../src/test_temp.rs"]
mod test_temp;

use std::process::{Command, Output, Stdio};

fn watcher(state: &std::path::Path, log: Option<&str>, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"));
    command
        .args(["inbox", "wait", "--agent", "pi", "--stream"])
        .args(args)
        .env("DOT_AGENT_DECK_STATE_DIR", state)
        .env_remove("DOT_AGENT_DECK_STDERR_LOG")
        .stdin(Stdio::null());
    if let Some(log) = log {
        command.env("DOT_AGENT_DECK_STDERR_LOG", log);
    }
    command.output().expect("run the watcher")
}

#[test]
fn a_watchers_errors_go_to_the_log_its_plugin_named() {
    let state = test_temp::tempdir().unwrap();
    let log = state.path().join("plugin-errors.log");

    // Its own complaint, and one of the argument parser.
    for args in [&[][..], &["--no-such-option"]] {
        let direct = watcher(state.path(), None, args);
        assert!(!direct.stderr.is_empty(), "nothing to say about {args:?}");
        assert!(!log.exists(), "a log nobody asked for");

        let logged = watcher(state.path(), Some("plugin-errors.log"), args);
        assert_eq!(String::from_utf8_lossy(&logged.stderr), "", "{args:?}");
        assert_eq!(logged.status.code(), direct.status.code(), "{args:?}");
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            String::from_utf8_lossy(&direct.stderr),
            "{args:?}"
        );
        std::fs::remove_file(&log).unwrap();
    }
}

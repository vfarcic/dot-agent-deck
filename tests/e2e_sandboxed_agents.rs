#![cfg(all(feature = "e2e", target_os = "linux"))]

//! PRD #2662 M7: OpenCode, Pi and Antigravity in a fresh sandbox, on the
//! direct host stand-in, with the deck's stand-in suspend. Each agent is a
//! stand-in that loads what the deck put in its home and nothing else, and
//! that does not come up without it, as the real one would stop at a question
//! or start without the deck's plugins. Each takes a task, falls asleep once
//! it is done, which it does only when its card reads idle and nothing it
//! runs counts as work, and is woken by a second. Codex's are in
//! `tests/e2e_inbox_codex_doorbell.rs`.
dot_agent_deck_test_harness::link!();
#[path = "support/directory_repository.rs"]
mod directory;
#[path = "support/substrate_agent.rs"]
#[allow(dead_code)]
mod substrate;

use serde_json::{Value, json};
use spec::spec;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Long enough for a doorbell's settle window, its ring and a turn.
const WAIT: Duration = Duration::from_secs(60);

struct Sandboxed {
    // First, so the agent and its deck go before the files they read.
    daemon: common::DaemonProc,
    _on_panic: substrate::HostLogOnPanic,
    host: PathBuf,
    pane: &'static str,
    agent: String,
    /// The stand-in's own files.
    files: tempfile::TempDir,
}

impl Sandboxed {
    /// Start `program`, a shell script of `body` with `$FILES` naming a
    /// folder of its own, as a deck whose agents run in Substrate starts it.
    fn start(program: &str, agent_type: &str, pane: &'static str, body: &str) -> Self {
        Self::start_as(program, program, agent_type, pane, body)
    }

    /// [`Self::start`], with the start asking for `command`.
    fn start_as(
        command: &str,
        program: &str,
        agent_type: &str,
        pane: &'static str,
        body: &str,
    ) -> Self {
        let files = common::harness_tempdir().unwrap();
        let bin = files.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let script = bin.join(program);
        std::fs::write(
            &script,
            format!("#!/bin/sh\nFILES={}\n{body}\n", quoted(files.path())),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = directory::path(Some(&bin));
        let daemon = common::spawn_daemon_serve_with_env(
            None,
            "0",
            &[
                ("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1"),
                ("DOT_AGENT_DECK_E2E_SUBSTRATE_SLEEP", "1"),
                ("DOT_AGENT_DECK_E2E_SLEEP_AFTER_MS", "1500"),
                ("DOT_AGENT_DECK_E2E_SLEEP_TICK_MS", "200"),
                ("PATH", &path),
            ],
        );
        let folder = daemon.home.join("project");
        std::fs::create_dir(&folder).unwrap();
        let reply = directory::start(
            &daemon.attach_socket,
            json!({"op":"start-agent","command":command,"agent_type":agent_type,"cwd":folder,
                "rows":40,"cols":180,"env":[["DOT_AGENT_DECK_PANE_ID",pane]]}),
        );
        assert_eq!(reply["ok"], true, "start {program}: {reply}");
        let host = substrate::host_dir(&daemon.home, pane);
        Self {
            _on_panic: substrate::HostLogOnPanic(host.clone()),
            host,
            pane,
            agent: reply["id"].as_str().unwrap().into(),
            files,
            daemon,
        }
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.files.path().join(name)).unwrap_or_default()
    }

    fn wait(&self, what: &str, done: impl Fn() -> bool) {
        assert!(
            common::wait_until(WAIT, done),
            "{what}; asleep: {:?}; its files: {}",
            self.asleep(),
            self.evidence()
        );
    }

    /// The stand-in's own small files, for a failure.
    fn evidence(&self) -> String {
        let mut said = String::new();
        for entry in std::fs::read_dir(self.files.path()).unwrap().flatten() {
            if let Ok(text) = std::fs::read_to_string(entry.path()) {
                let tail: String = text.chars().rev().take(3000).collect();
                let tail: String = tail.chars().rev().collect();
                said += &format!("\n--- {:?}\n{tail}", entry.file_name());
            }
        }
        said
    }

    fn asleep(&self) -> bool {
        let state = self
            .host
            .join(dot_agent_deck::agent_link::direct::SLEEP_STATE_FILE);
        std::fs::read_to_string(state).is_ok_and(|s| s.trim() == "suspended")
    }

    fn post(&self, body: &str) -> String {
        let request = json!({"op":"post-message","pane_id":self.pane,
            "expected_agent_id":self.agent,"subject":"a task","body":body,"origin":"seed"});
        let request = serde_json::from_value(request).unwrap();
        let reply: Value = serde_json::to_value(
            common::attach_request_on(&self.daemon.attach_socket, &request).unwrap(),
        )
        .unwrap();
        assert_eq!(reply["ok"], true, "post: {reply}");
        reply["id"].as_str().unwrap().into()
    }

    /// Two tasks, each done by `take`, given the message's id and its text,
    /// and each followed by sleep.
    fn takes_two_tasks(&self, take: impl Fn(&str, &str)) {
        for body in ["The first task.", "The second task."] {
            let id = self.post(body);
            take(&id, body);
            self.wait(&format!("after {body:?} it is idle and sleeps"), || {
                self.asleep()
            });
        }
    }
}

fn quoted(path: &Path) -> String {
    shlex::try_quote(&path.to_string_lossy())
        .unwrap()
        .into_owned()
}

fn fixture(name: &str) -> String {
    quoted(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name),
    )
}

/// Scenario: On a deck whose agents run in Substrate (the direct host stand-in), start `opencode` 2.x in a fresh sandbox. The deck starts it with a server of its own and its update check and model download off, and its plugins from the sandbox's home hand it a first task. Once that turn is done the agent goes to sleep, and a second task wakes it and is handed over too.
#[spec("substrate/opencode/002")]
#[test]
fn opencode_002_a_fresh_sandboxed_opencode_takes_its_tasks_and_sleeps() {
    let opencode = Sandboxed::start(
        "opencode",
        "open_code",
        "sandboxed-opencode",
        &format!(
            "[ \"$1\" = --version ] && {{ echo 'opencode v2.6.7'; exit; }}\n\
             echo \"$* $OPENCODE_DISABLE_AUTOUPDATE $OPENCODE_DISABLE_MODELS_FETCH\" >$FILES/started\n\
             root=$HOME/.config/opencode\n\
             cp $root/plugin/dot-agent-deck.js $FILES/server.mjs && cp $root/plugins/dot-agent-deck-tui/tui.js $FILES/tui.mjs || exec sleep 600\n\
             echo '{{}}' >$FILES/host.config\n\
             exec node {} $FILES/server.mjs $FILES/tui.mjs $FILES/host session",
            fixture("opencode-inbox/api-v2.mjs")
        ),
    );
    let events = |kind: &str| -> Vec<Value> {
        let lines = opencode.read("host.events");
        let events = lines.lines().filter_map(|l| serde_json::from_str(l).ok());
        events.filter(|e: &Value| e["kind"] == kind).collect()
    };
    opencode.takes_two_tasks(|_, body| {
        let handed = || {
            let all = events("user-message");
            let prompt = events("prompt").pop()?;
            let ours = prompt["request"]["text"].as_str()?.contains(body);
            (ours && all.len() == events("prompt").len()).then(|| all.last().cloned())?
        };
        opencode.wait(&format!("{body:?} is handed over"), || handed().is_some());
        let finish = json!({"finish":handed().unwrap()["id"]});
        let control = opencode.files.path().join("host.control");
        let before = std::fs::read_to_string(&control).unwrap_or_default();
        std::fs::write(&control, format!("{before}{finish}\n")).unwrap();
    });
    assert_eq!(opencode.read("started"), "--standalone 1 1\n");
}

/// Scenario: On a deck whose agents run in Substrate, start OpenCode 2.x with a variable set in front of it, `NAME='a value' opencode`. It is started with a server of its own, and with that variable.
#[spec("substrate/opencode/004")]
#[test]
fn opencode_004_a_variable_in_front_leaves_opencode_its_own_server() {
    let opencode = Sandboxed::start_as(
        "SET_FIRST='a value' OTHER=1 opencode",
        "opencode",
        "open_code",
        "sandboxed-opencode-set",
        "[ \"$1\" = --version ] && { echo 'opencode v2.6.7'; exit; }\necho \"args:$* $SET_FIRST\" >$FILES/started\nexec sleep 600",
    );
    opencode.wait("it starts", || !opencode.read("started").is_empty());
    assert_eq!(opencode.read("started"), "args:--standalone a value\n");
}

/// Scenario: On a deck whose agents run in Substrate, start `opencode` from an image that holds OpenCode 1.x, which has no `--standalone`. It is started as it was asked for, without that option.
#[spec("substrate/opencode/003")]
#[test]
fn opencode_003_an_older_opencode_is_started_as_asked() {
    let opencode = Sandboxed::start(
        "opencode",
        "open_code",
        "sandboxed-opencode-1",
        "[ \"$1\" = --version ] && { echo 1.18.35; exit; }\necho \"args:$*\" >$FILES/started\nexec sleep 600",
    );
    opencode.wait("it starts", || !opencode.read("started").is_empty());
    assert_eq!(opencode.read("started"), "args:\n");
}

/// Scenario: On a deck whose agents run in Substrate (the direct host stand-in), start `pi` in a fresh sandbox. It is told to fetch nothing as it starts, it has the project recorded as trusted, and the deck's extension from the sandbox's home hands it a first task. Once that turn is done the agent goes to sleep, and a second task wakes it and is handed over too.
#[spec("substrate/pi/002")]
#[test]
fn pi_002_a_fresh_sandboxed_pi_takes_its_tasks_and_sleeps() {
    let pi = Sandboxed::start(
        "pi",
        "pi",
        "sandboxed-pi",
        &format!(
            "echo \"$PI_OFFLINE\" >$FILES/started\n\
             grep -q \"\\\"$PWD\\\": *true\" $HOME/.pi/agent/trust.json || exec sleep 600\n\
             export FAKE_PI_START_MS=200\n\
             exec node {} $HOME/.pi/agent/extensions/dot-agent-deck/index.ts slow $FILES/pi",
            fixture("pi-inbox/fake-pi.mjs")
        ),
    );
    pi.takes_two_tasks(|id, body| {
        pi.wait(&format!("{body:?} is handed over"), || {
            pi.read("pi.log").contains(&format!("committed {id}"))
        });
    });
    assert_eq!(pi.read("started"), "1\n");
}

/// Scenario: On a deck whose agents run in Substrate (the direct host stand-in), start `agy` in a fresh sandbox. It comes up at its prompt with its first-run screens answered, its project trusted and its update check off, and the deck types a line into it for a first task, which its hook then hands over. Once that turn is done the agent goes to sleep, and a second task wakes it and is handed over too.
#[spec("substrate/antigravity/002")]
#[test]
fn antigravity_002_a_fresh_sandboxed_antigravity_takes_its_tasks_and_sleeps() {
    let agy = Sandboxed::start(
        "agy",
        "antigravity",
        "sandboxed-antigravity",
        &format!(
            "echo \"$AGY_CLI_DISABLE_AUTO_UPDATE $AGY_CLI_OSC7501\" >$FILES/started\n\
             cli=$HOME/.gemini/antigravity-cli\n\
             grep -q '\"onboardingComplete\": *true' $cli/cache/onboarding.json || exec sleep 600\n\
             grep -q \"\\\"$PWD\\\"\" $cli/settings.json || exec sleep 600\n\
             export AGY_TEST_DECK_BIN=$(grep -o '/[^\" \\]*/dot-agent-deck' $HOME/.gemini/config/hooks.json | head -1)\n\
             cp {}/*.json $FILES && cd $FILES\n\
             echo '[{{\"osc\":\"idle\"}}]' >request-0.json\n\
             exec {}/agy",
            fixture("antigravity"),
            fixture("antigravity")
        ),
    );
    let turn = std::cell::Cell::new(0);
    agy.takes_two_tasks(|_, body| {
        agy.wait(&format!("{body:?} is handed over"), || {
            agy.read("doorbell-answer.json").contains(body)
        });
        turn.set(turn.get() + 1);
        let next = agy.files.path().join("next.tmp");
        std::fs::write(&next, r#"[{"hook":"stop.json"},{"osc":"idle"}]"#).unwrap();
        let request = format!("request-{}.json", turn.get());
        std::fs::rename(&next, agy.files.path().join(request)).unwrap();
    });
    assert_eq!(agy.read("started"), "true on\n");
}

//! Shared setup for real interactive Codex inbox tests, never the host config.
#![allow(dead_code)]

use crate::{common, inbox};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;

pub const BUDGET: Duration = Duration::from_secs(120);
/// How long [`Codex::submit_once_shown`] waits after the text is shown:
/// past Codex's 120 ms paste-burst window with room for a slow draw.
pub const CODEX_PASTE_WINDOW_MARGIN: Duration = Duration::from_millis(500);

pub fn prepare(deck: &common::TuiDeck) {
    let home = deck.home_dir().join(".codex");
    let binary = common::contained_deck_binary();
    let installed = deck.home_dir().join(".local/bin/dot-agent-deck");
    std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
    if !installed.exists() && std::fs::hard_link(binary, &installed).is_err() {
        std::fs::copy(binary, &installed).unwrap();
    }
    // Complete the app-server migration and hook trust probe BEFORE the TUI
    // starts. A fresh CODEX_HOME otherwise races two SQLite initializers.
    let last = std::cell::RefCell::new(String::new());
    let ready = common::wait_until(BUDGET, || {
        let output = std::process::Command::new(binary)
            .args(["hooks", "install", "--agent", "codex"])
            .env_clear()
            .env("HOME", deck.home_dir())
            .env("CODEX_HOME", &home)
            .env("XDG_CONFIG_HOME", deck.home_dir().join(".config"))
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    installed.parent().unwrap().display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .env("DOT_AGENT_DECK_TEST_CONFIG_WRITE", "1")
            .env("DOT_AGENT_DECK_TEST_CONFIG_ROOT", deck.workdir())
            .current_dir(deck.workdir())
            .output()
            .unwrap();
        *last.borrow_mut() = format!("{output:?}");
        if !output.status.success() {
            return false;
        }
        let config: toml::Value =
            toml::from_str(&std::fs::read_to_string(home.join("config.toml")).unwrap()).unwrap();
        config
            .get("hooks")
            .and_then(|hooks| hooks.get("state"))
            .and_then(toml::Value::as_table)
            .is_some_and(|table| {
                ["session_start", "user_prompt_submit", "stop"]
                    .iter()
                    .all(|event| {
                        table.iter().any(|(key, value)| {
                            key.contains(&format!(":{event}:"))
                                && value.get("trusted_hash").is_some()
                        })
                    })
            })
    });
    assert!(
        ready,
        "Codex fixture must finish trusting all deck hooks before starting the TUI; {}",
        last.borrow()
    );
}

/// The installed Codex release, read from `codex --version`
/// (`codex-cli 0.164.0`).
pub fn installed_codex_release() -> Result<String, String> {
    let output = std::process::Command::new("codex")
        .arg("--version")
        .current_dir(std::env::temp_dir())
        .output()
        .map_err(|e| format!("`codex --version` did not run: {e}"))?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.split_whitespace()
        .find(|word| semver::Version::parse(word).is_ok())
        .map(str::to_string)
        .ok_or_else(|| format!("`codex --version` printed no release: {text:?}"))
}

/// The preflight of a test that needs the doorbell typed into Codex: the
/// deck's Codex facts admit the installed release, as they admit every
/// release, a pre-release included (the facts are the agent's, not a
/// release's), so this fails only when the facts themselves are not `Go`,
/// with the reason, so the test reports `SKIP:` (UNVERIFIED under
/// `DOT_AGENT_DECK_REQUIRE_REAL_E2E`).
pub fn codex_facts_admit_installed_release() -> Result<(), String> {
    use dot_agent_deck::doorbell_activation::{
        AGENT_FACTS, Activation, LatchedRelease, activation,
    };
    use dot_agent_deck::event::AgentType;
    let installed = installed_codex_release()?;
    eprintln!("Codex release under test: {installed}");
    let version = semver::Version::parse(&installed).map_err(|e| e.to_string())?;
    match activation(
        &AGENT_FACTS,
        &AgentType::Codex,
        &LatchedRelease::Known(version),
    ) {
        Activation::Go { .. } => Ok(()),
        Activation::NoGo(no_go) => Err(format!(
            "the deck's Codex facts are not Go ({}), so it types no doorbell into Codex {installed}",
            no_go.clause()
        )),
    }
}

/// The folder Codex starts in: `project` in the fixture's working directory,
/// created on first use. It is inside the fixture's git repository, whose
/// trust the harness records, and it doesn't hold the deck's HOME, so the
/// Codex home is outside the folder Codex's `workspace-write` sandbox may
/// write, as a user's `~/.codex` is. With the home inside it the deck can't
/// check Codex's input box, and holds every check (`Keymap(CodexHome)`): a
/// box a person touched was then never checked, and never rung.
pub fn project_dir(deck: &common::TuiDeck) -> PathBuf {
    let dir = deck.workdir().join("project");
    std::fs::create_dir_all(&dir).expect("the Codex project folder");
    dir
}

pub struct Codex {
    pub pane: inbox::Pane,
    pub deck: common::TuiDeck,
}

impl Codex {
    pub fn new(folder_dialog: bool) -> Self {
        Self::with_hooks(folder_dialog, true)
    }

    /// [`Self::new`], with every one of the deck's Codex hooks switched off
    /// in Codex's own trust records when `hooks_on` is false: Codex runs none
    /// of them, and the deck, which leaves a switched-off hook off, cannot
    /// turn them back on (PRD #1666 part 3, H4: the untrusted-hooks path).
    pub fn with_hooks(folder_dialog: bool, hooks_on: bool) -> Self {
        Self::with_pane_env(folder_dialog, hooks_on, &[])
    }

    /// [`Self::with_hooks`], with `pane_env` added to the environment Codex,
    /// and so each of its hooks, is started with.
    pub fn with_pane_env(folder_dialog: bool, hooks_on: bool, pane_env: &[(&str, &str)]) -> Self {
        Self::launched(folder_dialog, hooks_on, pane_env, None, |_, flags| {
            format!("exec codex {flags}")
        })
    }

    /// [`Self::with_pane_env`], recorded as an agent of `kind` and started
    /// with the command `launch` makes of Codex's folder and its flags.
    pub fn launched(
        folder_dialog: bool,
        hooks_on: bool,
        pane_env: &[(&str, &str)],
        kind: Option<&str>,
        launch: impl Fn(&std::path::Path, &str) -> String,
    ) -> Self {
        let deck = common::TuiDeck::builder()
            .with_pty_size(180, 50)
            .with_imported_codex_credentials()
            .with_env("DOT_AGENT_DECK_LOG", "codex-inbox-live.log")
            .with_env("DOT_AGENT_DECK_DOORBELL_SCHEDULE_MS", "30000")
            // A held task shows its reason after five seconds, not two
            // minutes (`inbox/codex/009`).
            .with_env("DOT_AGENT_DECK_INBOX_WAKE_STALL_AFTER_MS", "5000")
            // A `dot-agent-deck` the model runs by name (the doorbell's
            // `inbox fetch`) is the build under test, not one on the host.
            .with_env("PATH", common::path_with_binary_dir())
            .launch_with_fixture("minimal");
        assert!(
            deck.wait_for_grid_string_within("No active agents", BUDGET),
            "scratch dashboard must start before launching Codex: {}",
            deck.snapshot_grid()
        );
        prepare(&deck);
        if !hooks_on {
            let config_path = deck.home_dir().join(".codex/config.toml");
            let mut config: toml::Value =
                toml::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
            let state = config
                .get_mut("hooks")
                .and_then(|hooks| hooks.get_mut("state"))
                .and_then(toml::Value::as_table_mut)
                .expect("the deck recorded its hooks' trust");
            for (_, entry) in state.iter_mut() {
                if let Some(entry) = entry.as_table_mut() {
                    entry.insert("enabled".to_string(), toml::Value::Boolean(false));
                }
            }
            std::fs::write(config_path, toml::to_string(&config).unwrap()).unwrap();
        }
        if folder_dialog {
            // The harness normally trusts this fixture. Remove only that
            // scratch project entry, preserving the hooks' trusted hashes.
            let config_path = deck.home_dir().join(".codex/config.toml");
            let mut config: toml::Value =
                toml::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
            config.as_table_mut().unwrap().remove("projects");
            std::fs::write(config_path, toml::to_string(&config).unwrap()).unwrap();
        }
        let flags = format!(
            "--model {} --sandbox workspace-write --ask-for-approval never -c 'sandbox_workspace_write.network_access=true' -c 'model_reasoning_effort=\"low\"'",
            common::codex_test_model()
        );
        let command = common::capability_export_command(&launch(&project_dir(&deck), &flags));
        let mut env = vec![
            json!(["CODEX_HOME", deck.home_dir().join(".codex")]),
            json!(["DOT_AGENT_DECK_PANE_ID", "codex-inbox-live"]),
        ];
        env.extend(pane_env.iter().map(|(key, value)| json!([key, value])));
        let reply = inbox::attach(
            &deck,
            json!({"op":"start-agent", "command":command,
            "agent_type":"codex", "client_seeded_kind":kind, "cwd":project_dir(&deck), "rows":40,"cols":140,
            "display_name":"codex-inbox-live", "env":env}),
        );
        assert_eq!(reply["ok"], true, "wrapped Codex spawn: {reply}");
        let agent = reply["id"].as_str().unwrap().to_string();
        let token = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(common::recorded_hook_capability(
                &project_dir(&deck),
                &agent,
            ))
            .unwrap();
        let pane = inbox::Pane {
            id: "codex-inbox-live".into(),
            agent,
            token,
            pid: 0,
            capture: PathBuf::new(),
            attach_socket: deck.attach_socket_path().into(),
        };
        let result = Self { pane, deck };
        if folder_dialog {
            result.wait_screen("Trust this folder?");
        } else {
            result.wait_screen("? for shortcuts");
        }
        result.deck.wait_for_string("codex-inbox-live");
        result.deck.send_bytes(b"1");
        assert!(
            result.deck.wait_for_grid_string_within(
                if folder_dialog {
                    "Trust this folder?"
                } else {
                    "? for shortcuts"
                },
                BUDGET
            ),
            "real Codex surface must be visible in attached deck; {}",
            result.evidence()
        );
        result
    }

    /// The folder Codex works in ([`project_dir`]), where it writes the
    /// files it is asked to.
    pub fn project(&self) -> PathBuf {
        project_dir(&self.deck)
    }
    pub fn screen(&self) -> String {
        let record = self.record();
        let rows = record["rows"].as_u64().unwrap() as u16;
        let cols = record["cols"].as_u64().unwrap() as u16;
        let mut parser = dot_agent_deck::vt_grid::parser(rows, cols, 0);
        parser.process(&common::pane_snapshot_on(
            self.deck.attach_socket_path(),
            &self.pane.agent,
        ));
        parser.screen().contents()
    }
    pub fn wait_screen(&self, needle: &str) {
        assert!(
            common::wait_until(BUDGET, || self.screen().contains(needle)),
            "Codex must show {needle:?}; {}",
            self.evidence()
        );
    }
    pub fn log(&self) -> String {
        std::fs::read_to_string(self.deck.workdir().join("codex-inbox-live.log"))
            .unwrap_or_default()
    }
    pub fn evidence(&self) -> String {
        format!(
            "Pane:\n{}\nGrid:\n{}\nInbox:{}\nLog:\n{}",
            self.screen(),
            self.deck.snapshot_grid(),
            inbox::listing(&self.deck, &self.pane),
            self.log()
        )
    }
    pub fn post(&self, name: &str) -> String {
        inbox::enqueue(
            &self.deck,
            &self.pane,
            &format!(
                // Appended, so a task Codex runs twice leaves two lines
                // and fails [`Self::done`]'s exact read.
                "Run exactly this shell command: printf '%s\\n' 'codex-inbox-action' >> '{}'. Then reply DONE and end your turn.",
                // PRD #1666: the absolute path, not "the current directory".
                self.project().join(name).display()
            ),
        )
    }
    pub fn done(&self, id: &str, name: &str) {
        common::wait_for_file_trimmed_eq(&self.project().join(name), "codex-inbox-action", BUDGET)
            .unwrap_or_else(|why| panic!("Codex must act on {id}: {why}; {}", self.evidence()));
        inbox::state(&self.deck, &self.pane, id, "acknowledged");
        // PRD #1666 part 3 (H4): settled by its receipt, whichever one-shot
        // handed it over, never by an id-only ack.
        let summary = inbox::listing(&self.deck, &self.pane)["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == id)
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            summary["ack_how"],
            "plugin_confirmed",
            "{id} settled by its receipt: {summary}; {}",
            self.evidence()
        );
        assert!(
            common::wait_until(BUDGET, || self.record()["live"]["status"] == "Idle"),
            "Codex must finish its visible reply after writing the sentinel; {}",
            self.evidence()
        );
        self.deck.send_bytes(b"\x04");
        self.deck.wait_for_string("[New Agent n/Ctrl+N]");
    }
    /// Press Enter on text typed through `input` once Codex shows `needle`,
    /// and only after Codex's paste-burst window has passed since then. Codex
    /// takes an Enter within 120 ms of the last character it read as a pasted
    /// newline, and the screen showing the text says only that it has read
    /// it, not when: on Codex 0.178.0 an Enter written straight after the
    /// paint stayed in the box (issue #2467, the same fault the deck's own
    /// doorbell had).
    pub fn submit_once_shown(&self, input: &mut common::AttachInput, needle: &str) {
        self.wait_screen(needle);
        std::thread::sleep(CODEX_PASTE_WINDOW_MARGIN);
        input.write("\r");
    }
    pub fn input(&self, bytes: &str) -> common::AttachInput {
        let mut input =
            common::AttachInput::attach(self.deck.attach_socket_path(), &self.pane.agent);
        input.write(bytes);
        input
    }
    pub fn record(&self) -> Value {
        inbox::attach(&self.deck, json!({"op":"list-agents"}))["agent_records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == self.pane.agent)
            .unwrap()
            .clone()
    }
}

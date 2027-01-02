//! The deck wakes an agent in a Windows pane by typing one line into it, and
//! types what the user writes to it from an older desktop (PRD #2828). It may do neither
//! into a line somebody is editing: a shell's, or any program's whose console
//! has line input and echo on. Catalog area `inbox/windows-doorbell`.
//!
//! The real daemon runs the real hooks and, once it has one, its real helper
//! that reads a pane's input mode; nothing here replaces it. The agent is a
//! stand-in (`tests/support/pane_stand_in.rs`) that draws Claude Code's or
//! Codex's screen, writes down each key it is sent and submits what its input
//! box holds on Enter.
//!
//! Where a test says that nothing is typed, it first waits until the deck has
//! said why it does not type, and then lets the same agent take keys: the
//! message has to arrive, so the mode was the one thing in the way.
//!
//! Fast tier, because `build-windows` runs no other: no agent and no
//! credential.
#![cfg(windows)]

#[path = "support/pane_stand_in.rs"]
mod pane_stand_in;
#[path = "support/windows_deck.rs"]
mod windows_deck;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use dot_agent_deck::authoring_seeds::AuthoringKind;
use dot_agent_deck::daemon_client::{GatedQuery, StartAgentOptions};
use dot_agent_deck::doorbell_screen::{CLAUDE_PROFILE, CODEX_PROFILE};
use dot_agent_deck::event::AgentType;
use dot_agent_deck::evidence_state::EvidenceState;
use dot_agent_deck::inbox::{MessageSummary, StateName};
use dot_agent_deck::inbox_display::{HoldCause, WakeHold};
use dot_agent_deck::inbox_hub::PostOrigin;
use dot_agent_deck::state::SessionStatus;
use dot_agent_deck::typed_delivery::{
    PressSource, TypedPressRequest, TypedPressResult, TypedState, WaitReason,
};
use pane_stand_in::{COLS, Plays, ROWS};
use spec::spec;
use windows_deck::*;

/// The daemon's environment: its doorbell says at debug level why it holds a
/// message back, and says so on the agent's card after five seconds, not two
/// minutes.
const DOORBELL: &[(&str, &str)] = &[
    ("RUST_LOG", "doorbell=debug"),
    ("DOT_AGENT_DECK_INBOX_WAKE_STALL_AFTER_MS", "5000"),
];

/// Not a test of its own: the agent in this file's panes.
#[test]
fn stand_in_agent() {
    pane_stand_in::be_an_agent();
}

/// The stand-in reads what its console makes of keys as Codex does, so the tests
/// below see what was typed whichever form it came in, cut anywhere.
#[test]
fn a_console_record_is_read_as_the_key_it_stands_for() {
    let record = |unit: u16, down: u8| format!("\x1b[0;0;{unit};{down};0;1_");
    let sent = "(b)\x1b[200~é😀\x1b[201~\r";
    let records_of = |text: &str| -> String {
        text.encode_utf16()
            .flat_map(|unit| [record(unit, 1), record(unit, 0)])
            .collect()
    };
    let records = records_of(sent);
    let mut read = pane_stand_in::Records::default();
    assert_eq!(read.plain(&records), sent);
    assert_eq!(read.plain(sent), sent, "nothing to undo");
    let (first, rest) = "\x1b[0;0;98;1;0;1_".split_at(5);
    assert_eq!(read.plain(first), "");
    assert_eq!(read.plain(rest), "b");
    // A read of the console takes 512 characters at most, so a long paste is cut
    // anywhere, also right after a record's Escape.
    let sent = "\x1b[67;46;99;1;0;1_\x1b[67;46;99;0;0;1_x\x1b[200~";
    for cut in 0..=sent.len() {
        let typed: String = [&sent[..cut], &sent[cut..]]
            .into_iter()
            .filter(|part| !part.is_empty())
            .map(|part| read.plain(part))
            .collect();
        assert_eq!(typed, "cx\x1b[200~", "cut after {cut}");
    }
    // A read can end anywhere in a record, right after its ESC too.
    let sent = "(b)\x1b[200~é\x1b[201~\r";
    let records = records_of(sent);
    for at in 1..records.len() {
        let (first, rest) = records.split_at(at);
        let text = read.plain(first) + &read.plain(rest);
        assert_eq!(text, sent, "cut at {at}");
    }
    // An ESC nothing follows is the Escape key.
    assert_eq!(read.plain("\x1b"), "");
    assert_eq!(read.plain(""), "\x1b");
}

/// Not a test of its own: the `codex app-server` the deck asks for its hooks.
#[test]
fn stand_in_codex_app_server() {
    answer_as_codexs_app_server();
}

/// The command of a pane whose Codex is the stand-in under the name `program`.
/// A batch file starts it, as npm's does, so that the arguments the deck puts
/// before a `codex`'s own don't reach the test harness in it.
fn started_by_a_launcher(daemon: &Daemon, program: &str) -> String {
    let folder = daemon.dir.path().join("codex-program");
    let line = stand_in_called(program, &folder, "stand_in_agent");
    std::fs::create_dir_all(codex_home(daemon)).expect("create Codex's home");
    let launcher = folder.join("launch.cmd");
    std::fs::write(&launcher, format!("@{line}\r\n")).expect("write the launcher");
    format!("\"{}\"", launcher.display())
}

/// The Codex home of the daemon's panes, a scratch one.
fn codex_home(daemon: &Daemon) -> PathBuf {
    let home = isolated(daemon.dir.path(), "deck")
        .into_iter()
        .find_map(|(name, value)| (name == "CODEX_HOME").then_some(value));
    home.expect("a scratch Codex home").into()
}

/// How an agent's console starts and what it does with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Input {
    /// Reads single keys, as an agent does.
    Raw,
    /// Line input and echo on from its start.
    EditsLines,
    /// Raw until the deck's whole notice is in its box, which it draws only
    /// after it turned line input and echo on.
    EditsLinesOnceNotified,
    /// Reads single keys, and is handed a paste as single keys too.
    PastesAsKeys,
    /// Asks its console about pastes, as Codex does, and goes by the answer.
    AsksAboutPastes,
}

/// A stand-in agent in a pane, named by its pane id.
struct Agent<'a> {
    daemon: &'a Daemon,
    pane: &'static str,
    id: String,
    dir: PathBuf,
}

impl<'a> Agent<'a> {
    /// Start one, and wait until it has drawn its ready screen, the deck's own
    /// reading of what ConPTY made of it agrees, and its start is reported.
    fn start(daemon: &'a Daemon, pane: &'static str, plays: Plays, input: Input) -> Self {
        Self::start_as(daemon, pane, plays, input, None, "codex.exe")
    }

    /// [`Self::start`] for a Codex whose program is called `program`.
    fn start_codex_called(daemon: &'a Daemon, pane: &'static str, program: &str) -> Self {
        Self::start_as(daemon, pane, Plays::Codex, Input::Raw, None, program)
    }

    /// [`Self::start`] for a Claude Code started as a dispatcher, which the
    /// deck takes an older desktop's messages for.
    fn start_dispatcher(daemon: &'a Daemon, pane: &'static str, input: Input) -> Self {
        let kind = Some(AuthoringKind::Dispatcher);
        Self::start_as(daemon, pane, Plays::Claude, input, kind, "")
    }

    fn start_as(
        daemon: &'a Daemon,
        pane: &'static str,
        plays: Plays,
        input: Input,
        kind: Option<AuthoringKind>,
        program: &str,
    ) -> Self {
        let (dir, mut env) = Self::folder(daemon, pane, plays);
        let folder = dir.to_str().expect("UTF-8").to_string();
        env.push(("DOT_AGENT_DECK_PANE_ID".to_string(), pane.to_string()));
        match input {
            Input::Raw => {}
            Input::EditsLines => env.push((pane_stand_in::EDITS_LINES.into(), "1".into())),
            Input::EditsLinesOnceNotified => {
                env.push((pane_stand_in::EDITS_LINES_AT.into(), " inbox fetch".into()));
            }
            Input::PastesAsKeys => env.push((pane_stand_in::PASTES_AS_KEYS.into(), "1".into())),
            Input::AsksAboutPastes => env.push((pane_stand_in::ASKS_PASTES.into(), "1".into())),
        }
        let agent_type = match plays {
            Plays::Claude => AgentType::ClaudeCode,
            Plays::Codex => AgentType::Codex,
        };
        let options = StartAgentOptions {
            command: Some(match plays {
                Plays::Claude => stand_in("stand_in_agent"),
                Plays::Codex => started_by_a_launcher(daemon, program),
            }),
            cwd: Some(folder),
            display_name: Some(pane.into()),
            rows: ROWS,
            cols: COLS,
            env,
            agent_type: Some(agent_type),
            ..StartAgentOptions::default()
        };
        let id = match kind {
            None => daemon.start_agent_with(options),
            kind => {
                let client = daemon.client();
                let started = client.start_client_seeded_form_agent(options, kind);
                let started = daemon.runtime.block_on(started);
                started.expect("start the dispatcher").agent_id
            }
        };
        Self::started(daemon, pane, plays, id, dir)
    }

    /// The folder a stand-in shares with its test, and what tells it so.
    fn folder(daemon: &Daemon, pane: &str, plays: Plays) -> (PathBuf, Vec<(String, String)>) {
        let dir = daemon.dir.path().join(pane);
        std::fs::create_dir_all(&dir).expect("create the agent's folder");
        let env = vec![
            (
                pane_stand_in::DIR.into(),
                dir.to_str().expect("UTF-8").to_string(),
            ),
            (pane_stand_in::AGENT.into(), plays.name().into()),
            (
                pane_stand_in::DECK.into(),
                daemon.program.to_str().expect("UTF-8").into(),
            ),
        ];
        (dir, env)
    }

    /// The stand-in started as `id`, once it is ready as [`Self::start`] says.
    fn started(
        daemon: &'a Daemon,
        pane: &'static str,
        plays: Plays,
        id: String,
        dir: PathBuf,
    ) -> Self {
        let profile = match plays {
            Plays::Claude => &CLAUDE_PROFILE,
            Plays::Codex => &CODEX_PROFILE,
        };
        let agent = Self {
            daemon,
            pane,
            id,
            dir,
        };

        let mut shown = daemon.pane(&agent.id);
        let mut screen = EvidenceState::new(Some(profile), ROWS, COLS);
        let deadline = Instant::now() + WAIT;
        let mut bytes = Vec::new();
        while !screen
            .clean_frame()
            .is_some_and(|frame| profile.empty_and_ready(&frame))
        {
            let left = deadline.saturating_duration_since(Instant::now());
            let more = shown.next(left).unwrap_or_else(|| {
                panic!(
                    "{pane}: the stand-in's own screen does not read as ready ({:?}): {:?}; hooks: {}",
                    screen.status(),
                    String::from_utf8_lossy(&bytes),
                    agent.file("hooks"),
                )
            });
            screen.push(&more, |_| Vec::new());
            bytes.extend(more);
        }
        written(&agent.dir, "ready");
        if plays == Plays::Claude {
            assert!(
                wait_until(WAIT, || agent.status() == Some(SessionStatus::Idle)),
                "{pane}: the stand-in's start never reached the deck, which reads {:?}; hooks: {}",
                agent.status(),
                agent.file("hooks")
            );
        }
        agent
    }

    /// What the stand-in has written to `name` so far.
    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }

    /// The status its card and its row show.
    fn status(&self) -> Option<SessionStatus> {
        self.daemon
            .runtime
            .block_on(self.daemon.client().list_agents())
            .expect("list the agents")
            .into_iter()
            .find(|record| record.id == self.id)
            .and_then(|record| record.live)
            .map(|live| live.status)
    }

    /// Set the stand-in's console to read single keys, and wait until it is.
    fn take_keys(&self) {
        std::fs::write(self.dir.join("raw"), "").expect("order the mode");
        assert!(
            wait_until(WAIT, || !self.dir.join("raw").exists()),
            "{}: the stand-in never took the order",
            self.pane
        );
    }

    /// Have the stand-in run the deck with `args`, as an agent does.
    fn run(&self, args: &[&str]) {
        publish(&self.dir, "run", &serde_json::to_string(args).unwrap());
        assert!(
            wait_until(WAIT, || self.file("ran").contains(args[0])),
            "{}: the stand-in never ran {args:?}",
            self.pane
        );
        assert!(
            self.file("ran").contains("ExitStatus(ExitStatus(0))"),
            "{}: {}",
            self.pane,
            self.file("ran")
        );
    }

    fn post(&self, body: &str) -> String {
        post(self.daemon, self.pane, &self.id, body)
    }

    fn message(&self, id: &str) -> MessageSummary {
        message(self.daemon, self.pane, id)
    }

    /// Everything the stand-in and the deck know about this agent, for a
    /// failure.
    fn state(&self) -> String {
        format!(
            "{}: it was sent the keys {:?}; its card says {:?} with hold {:?}; its messages: {:?}; its hooks: {}",
            self.pane,
            self.file("keys"),
            self.status(),
            hold(self.daemon, &self.id),
            messages(self.daemon, self.pane)
                .iter()
                .map(|m| (m.id.to_string(), m.state, m.deliveries))
                .collect::<Vec<_>>(),
            self.file("hooks"),
        )
    }

    /// Wait until message `id` reached the agent: the deck typed its notice,
    /// the agent submitted it, and its prompt hook handed `body` over once.
    fn assert_delivered(&self, id: &str, body: &str) {
        assert!(
            wait_until(WAIT, || self.notices(id) > 0),
            "the deck never typed its notice of {id}. {}",
            self.state()
        );
        assert!(
            wait_until(WAIT, || self.message(id).state == StateName::Acknowledged),
            "the notice was typed and the message never settled. {}",
            self.state()
        );
        // A Codex's message settles while its prompt hook still runs, and the
        // stand-in writes down what the hook handed it once the hook has ended.
        assert!(
            wait_until(WAIT, || self.file("taken").contains(body)),
            "the message settled and its text never reached the agent. {}",
            self.state()
        );
        assert_eq!(self.notices(id), 1, "{}", self.state());
        assert_eq!(self.message(id).deliveries, 1, "{}", self.state());
        assert_eq!(
            self.file("taken").matches(body).count(),
            1,
            "{}",
            self.state()
        );
    }

    /// How often the notice of message `id` was typed.
    fn notices(&self, id: &str) -> usize {
        self.file("keys")
            .matches(&format!("message {id} waiting"))
            .count()
    }

    /// How often Enter was pressed.
    fn enters(&self) -> usize {
        self.file("keys").matches('\r').count()
    }
}

fn post(daemon: &Daemon, pane: &str, agent: &str, body: &str) -> String {
    let posted = daemon
        .runtime
        .block_on(daemon.client().post_message(
            pane,
            Some(agent),
            "a task",
            body,
            None,
            PostOrigin::Seed,
        ))
        .expect("post a message");
    match posted {
        GatedQuery::Answered(id) => id,
        other => panic!("the daemon has no inbox: {other:?}"),
    }
}

fn messages(daemon: &Daemon, pane: &str) -> Vec<MessageSummary> {
    let listed = daemon
        .runtime
        .block_on(daemon.client().list_inbox(Some(pane)))
        .expect("list the messages");
    match listed {
        GatedQuery::Answered(messages) => messages,
        GatedQuery::Unsupported => panic!("the daemon has no inbox"),
    }
}

fn message(daemon: &Daemon, pane: &str, id: &str) -> MessageSummary {
    messages(daemon, pane)
        .into_iter()
        .find(|message| message.id.to_string() == id)
        .unwrap_or_else(|| panic!("{pane} has no message {id}"))
}

/// Why the deck holds `agent`'s messages back, as both clients show it.
fn hold(daemon: &Daemon, agent: &str) -> Option<WakeHold> {
    daemon
        .runtime
        .block_on(daemon.client().list_agents())
        .expect("list the agents")
        .into_iter()
        .find(|record| record.id == agent)
        .and_then(|record| record.inbox)
        .and_then(|inbox| inbox.wake_hold)
}

/// What the card of `agent` says more of why its messages wait.
fn hold_cause(daemon: &Daemon, agent: &str) -> Option<HoldCause> {
    daemon
        .runtime
        .block_on(daemon.client().list_agents())
        .expect("list the agents")
        .into_iter()
        .find(|record| record.id == agent)
        .and_then(|record| record.inbox)
        .and_then(|inbox| inbox.hold_detail)
        .map(|detail| detail.cause)
}

/// Wait until the deck says on the card of `agent`, which got message `id`,
/// that it does not type into it because of `cause`, and assert that it typed
/// nothing and keeps the message.
fn assert_held_for(agent: &Agent, id: &str, cause: HoldCause) {
    assert_held(agent.daemon, &agent.id);
    assert!(
        wait_until(WAIT, || hold_cause(agent.daemon, &agent.id) == Some(cause)),
        "the card gives the cause {:?}. {}",
        hold_cause(agent.daemon, &agent.id),
        agent.state()
    );
    assert_eq!(agent.file("keys"), "", "{}", agent.state());
    assert_eq!(agent.message(id).state, StateName::Queued);
}

/// Assert that the notice of message `id` came to Codex as a few keys and then
/// one paste, its markers around it, and that Enter came after it.
fn assert_pasted(agent: &Agent, id: &str) {
    let keys = agent.file("keys");
    let pasted = keys
        .split_once("\x1b[200~")
        .and_then(|(head, rest)| Some((head, rest.split_once("\x1b[201~")?)));
    let Some((head, (paste, after))) = pasted else {
        panic!("no paste with its markers. {}", agent.state());
    };
    assert!(
        head.starts_with('(') && head.ends_with(')') && head.chars().count() == 8,
        "keys before the paste: {head:?}. {}",
        agent.state()
    );
    assert!(
        paste.contains(&format!("message {id} waiting")),
        "{paste:?}"
    );
    assert_eq!(after, "\r", "{}", agent.state());
}

/// Wait until the deck shows on `agent`'s card that it does not type into it.
fn assert_held(daemon: &Daemon, agent: &str) {
    assert!(
        wait_until(WAIT, || hold(daemon, agent) == Some(WakeHold::CannotType)),
        "the deck never said that it does not type into the pane, but {:?}",
        hold(daemon, agent)
    );
}

/// The lines of the daemon's log on why it holds `pane`'s messages back.
fn refusals(daemon: &Daemon, pane: &str) -> Vec<String> {
    daemon
        .log()
        .lines()
        .filter(|line| line.contains("doorbell hold") && line.contains(pane))
        .map(str::to_string)
        .collect()
}

/// Scenario: Post a message to an agent waiting at its empty input box. The deck types its one-line notice into the box and presses Enter once; the agent's prompt hook hands it the message, which is settled.
#[spec("inbox/windows-doorbell/001")]
#[test]
fn windows_doorbell_001_a_waiting_agent_is_told_of_its_message() {
    let daemon = Daemon::start_with(Start::Detached, DOORBELL);
    let agent = Agent::start(&daemon, "raw-agent", Plays::Claude, Input::Raw);
    let body = "WINDOWS-NOTICE-TASK-41c7";
    let id = agent.post(body);
    agent.assert_delivered(&id, body);
    assert_eq!(agent.enters(), 1, "{}", agent.state());
}

/// Scenario: Post a message to an agent whose screen is ready but whose console edits lines. The deck types nothing and says on the card that it does not type there; the message stays waiting. Once the console reads single keys, the deck types its notice once and the message arrives.
#[spec("inbox/windows-doorbell/002")]
#[test]
fn windows_doorbell_002_nothing_is_typed_while_the_console_edits_lines() {
    let daemon = Daemon::start_with(Start::Detached, DOORBELL);
    let agent = Agent::start(&daemon, "editing-agent", Plays::Claude, Input::EditsLines);
    let body = "WINDOWS-EDITED-LINE-TASK-8d20";
    let id = agent.post(body);

    assert_held(&daemon, &agent.id);
    assert_eq!(agent.file("keys"), "", "{}", agent.state());
    assert_eq!(agent.message(&id).state, StateName::Queued);
    let refusals = refusals(&daemon, agent.pane);
    assert!(
        refusals
            .iter()
            .any(|line| line.contains("input_mode_cooked")),
        "the deck held the message back without having read the console's mode: {refusals:?}"
    );

    agent.take_keys();
    agent.assert_delivered(&id, body);
    assert_eq!(agent.enters(), 1, "{}", agent.state());
}

/// Scenario: In a `cmd.exe` pane the user has typed a command and not pressed Enter when a message arrives for that pane. The card says why the message waits, and another agent still gets its own message. The user then finishes the command: it runs exactly as they typed it, and the message is still waiting.
#[spec("inbox/windows-doorbell/003")]
#[test]
fn windows_doorbell_003_a_command_half_typed_in_cmd_is_left_alone() {
    let daemon = Daemon::start_with(Start::Detached, DOORBELL);
    let agent = Agent::start(&daemon, "raw-agent", Plays::Claude, Input::Raw);
    let shell = daemon.start_agent_with(StartAgentOptions {
        command: Some("cmd.exe".into()),
        rows: ROWS,
        cols: COLS,
        env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "shell".into())],
        agent_type: Some(AgentType::ClaudeCode),
        ..StartAgentOptions::default()
    });
    let mut pane = daemon.pane(&shell);
    pane.wait_for(">", WAIT).expect("the prompt");
    // The card reads idle, as after a Claude Code that ended and left its
    // shell: the deck passes over a pane whose agent has not reported.
    std::fs::write(
        daemon.dir.path().join("started.json"),
        r#"{"session_id":"shell-session","hook_event_name":"SessionStart","source":"startup"}"#,
    )
    .expect("write the hook's input");
    pane.type_bytes(
        format!(
            "\"{}\" hook --agent claude-code < started.json & echo %OS%-reported\r",
            env!("CARGO_BIN_EXE_dot-agent-deck")
        )
        .as_bytes(),
    );
    pane.wait_for("Windows_NT-reported", WAIT)
        .expect("the hook ran");
    pane.type_bytes(b"echo half-%OS%");
    pane.wait_for("half-%OS%", WAIT).expect("the half command");

    let waiting = post(&daemon, "shell", &shell, "WINDOWS-SHELL-TASK-c1f9");
    // Which check refuses is not said here: nothing on the screen is Claude
    // Code's either.
    assert!(
        wait_until(WAIT, || hold(&daemon, &shell).is_some()),
        "the deck never said why the message waits"
    );
    let body = "WINDOWS-BESIDE-THE-SHELL-TASK-70e4";
    let id = agent.post(body);
    agent.assert_delivered(&id, body);

    pane.type_bytes(b"-whole\r");
    pane.wait_for("half-Windows_NT-whole", WAIT)
        .expect("the command, as the user typed it");
    let message = message(&daemon, "shell", &waiting);
    assert_eq!(message.state, StateName::Queued, "{message:?}");
}

/// Scenario: The deck types its notice into an agent's box, and the console goes back to editing lines before the notice shows there. The deck presses no Enter and deletes nothing: the notice stays in the box, and the card asks the user to look at the pane.
#[spec("inbox/windows-doorbell/004")]
#[test]
fn windows_doorbell_004_no_enter_once_the_console_edits_lines_again() {
    let daemon = Daemon::start_with(Start::Detached, DOORBELL);
    let agent = Agent::start(
        &daemon,
        "ending-agent",
        Plays::Claude,
        Input::EditsLinesOnceNotified,
    );
    let id = agent.post("WINDOWS-NO-ENTER-TASK-59ab");
    assert!(
        wait_until(WAIT, || agent.file("keys").ends_with(" inbox fetch")
            || agent.enters() > 0),
        "the deck never typed its whole notice. {}",
        agent.state()
    );
    let asked = wait_until(WAIT, || {
        agent.enters() > 0 || hold(&daemon, &agent.id) == Some(WakeHold::UncertainInput)
    });
    assert_eq!(
        agent.enters(),
        0,
        "the deck pressed Enter in a console that edits lines. {}",
        agent.state()
    );
    assert!(
        asked,
        "the card never asked to look at the pane. {}",
        agent.state()
    );
    assert_eq!(agent.notices(&id), 1, "{}", agent.state());
    assert!(
        agent.file("keys").ends_with(" inbox fetch"),
        "something followed the notice. {}",
        agent.state()
    );
    assert_eq!(agent.message(&id).state, StateName::Queued);
}

/// Send `text` as the "Message the dispatcher" field of a desktop from before
/// PRD #3014 does, and answer the press's id.
fn message_dispatcher(agent: &Agent, text: &str) -> String {
    let request_id = "windows-press-1".to_string();
    let pressed = agent
        .daemon
        .runtime
        .block_on(agent.daemon.client().typed_press(&TypedPressRequest {
            request_id: request_id.clone(),
            press: PressSource::FleetMessage {
                dispatcher_pane_id: agent.pane.into(),
                expected_agent_id: agent.id.clone(),
                text: text.into(),
            },
        }))
        .expect("send the message");
    match pressed {
        GatedQuery::Answered(result) if result.outcome == "accepted" => request_id,
        other => panic!("the deck did not take the press: {other:?}"),
    }
}

/// What became of the press `request_id`.
fn press_status(agent: &Agent, request_id: &str) -> TypedPressResult {
    let status = agent
        .daemon
        .runtime
        .block_on(agent.daemon.client().typed_press_status(request_id))
        .expect("ask about the press");
    match status {
        GatedQuery::Answered(status) => status,
        GatedQuery::Unsupported => panic!("the daemon takes no presses"),
    }
}

/// Assert that the press `request_id` waits because the deck may not type into
/// the agent, and that nothing was typed.
fn assert_press_cannot_be_typed(agent: &Agent, request_id: &str) {
    let waits = wait_until(WAIT, || {
        let status = press_status(agent, request_id);
        status.state == Some(TypedState::Waiting)
            && status.wait_reason == Some(WaitReason::CannotType)
    });
    assert!(
        waits,
        "the press does not wait for that reason: {:?}. {}",
        press_status(agent, request_id),
        agent.state()
    );
    assert_eq!(agent.file("keys"), "", "{}", agent.state());
}

/// Wait until the press `request_id` is delivered, and assert that `text` was
/// typed once, followed by one Enter.
fn assert_pressed(agent: &Agent, request_id: &str, text: &str) {
    let delivered = wait_until(WAIT, || {
        press_status(agent, request_id).state == Some(TypedState::Delivered)
    });
    assert!(
        delivered,
        "the press was never delivered: {:?}. {}",
        press_status(agent, request_id),
        agent.state()
    );
    let keys = agent.file("keys");
    assert_eq!(keys.matches(text).count(), 1, "{}", agent.state());
    assert_eq!(agent.enters(), 1, "{}", agent.state());
    assert!(keys.ends_with('\r'), "{}", agent.state());
}

/// Scenario: Write a line to a dispatcher from an older desktop. The deck types the line into the agent's box and presses Enter once, and the press reads as delivered.
#[spec("inbox/windows-doorbell/005")]
#[test]
fn windows_doorbell_005_a_message_to_a_dispatcher_is_typed_and_submitted() {
    let daemon = Daemon::start_with(Start::Detached, DOORBELL);
    let agent = Agent::start_dispatcher(&daemon, "raw-agent", Input::Raw);
    let text = "Please review the plan first";
    let press = message_dispatcher(&agent, text);
    assert_pressed(&agent, &press, text);
}

/// Scenario: Write a line from an older desktop to a dispatcher whose console edits lines. The press waits, saying that the deck cannot type there, and nothing is typed. Once the console reads single keys, the line is typed once and submitted.
#[spec("inbox/windows-doorbell/006")]
#[test]
fn windows_doorbell_006_a_message_to_a_dispatcher_waits_while_the_console_edits_lines() {
    let daemon = Daemon::start_with(Start::Detached, DOORBELL);
    let agent = Agent::start_dispatcher(&daemon, "editing-agent", Input::EditsLines);
    let text = "Please review the plan first";
    let press = message_dispatcher(&agent, text);
    assert_press_cannot_be_typed(&agent, &press);

    agent.take_keys();
    assert_pressed(&agent, &press, text);
}

/// Scenario: Post a message to Codex, which runs in a console of its own inside the pane. The deck types its notice and presses Enter once, and Codex's prompt hook hands it the message, which is settled.
#[spec("inbox/windows-doorbell/007")]
#[test]
fn windows_doorbell_007_codex_is_told_of_its_message() {
    let daemon = Daemon::start_installed(Start::Detached, DOORBELL);
    let agent = Agent::start(&daemon, "codex-agent", Plays::Codex, Input::Raw);
    let body = "WINDOWS-CODEX-TASK-e6b3";
    let id = agent.post(body);
    agent.assert_delivered(&id, body);
    assert_eq!(agent.enters(), 1, "{}", agent.state());
}

/// Scenario: Post a message to Codex while its own console, inside the pane's, edits lines. The deck types nothing and says so on the card. Once Codex's console reads single keys, the notice is typed once and the message arrives.
#[spec("inbox/windows-doorbell/008")]
#[test]
fn windows_doorbell_008_the_mode_that_counts_is_codexs_own() {
    let daemon = Daemon::start_installed(Start::Detached, DOORBELL);
    let agent = Agent::start(&daemon, "codex-agent", Plays::Codex, Input::EditsLines);
    let body = "WINDOWS-CODEX-EDITED-LINE-TASK-2f58";
    let id = agent.post(body);

    assert_held(&daemon, &agent.id);
    assert_eq!(agent.file("keys"), "", "{}", agent.state());
    assert_eq!(agent.message(&id).state, StateName::Queued);

    agent.take_keys();
    agent.assert_delivered(&id, body);
    assert_eq!(agent.enters(), 1, "{}", agent.state());
}

/// Scenario: Post a message to Codex in a console that keeps a paste whole. Codex gets the first eight characters of the deck's notice as keys and the rest as one paste with its markers, then one Enter, through the deck's wrapper and both consoles.
#[spec("inbox/windows-doorbell/013")]
#[test]
fn windows_doorbell_013_codex_gets_the_notice_as_a_paste() {
    let daemon = Daemon::start_installed(Start::Detached, DOORBELL);
    let agent = Agent::start(&daemon, "codex-pasted", Plays::Codex, Input::Raw);
    let body = "WINDOWS-CODEX-PASTED-TASK-41d7";
    let id = agent.post(body);
    agent.assert_delivered(&id, body);
    assert_pasted(&agent, &id);
}

/// Scenario: Post a message to a Codex that says it takes pastes while its console would hand it one as single keys. The deck types nothing and the card says why. Once the console keeps a paste whole, the notice arrives as one. A line written to such a Codex from an older desktop waits and arrives the same way.
#[spec("inbox/windows-doorbell/014")]
#[test]
fn windows_doorbell_014_nothing_is_typed_where_a_paste_arrives_as_keys() {
    let daemon = Daemon::start_installed(Start::Detached, DOORBELL);
    let agent = Agent::start(&daemon, "codex-keys", Plays::Codex, Input::PastesAsKeys);
    let body = "WINDOWS-CODEX-KEYS-TASK-90ce";
    let id = agent.post(body);
    assert_held_for(&agent, &id, HoldCause::PasteAsKeys);

    std::fs::write(agent.dir.join("takes-pastes"), "").expect("order the mode");
    agent.assert_delivered(&id, body);
    assert_pasted(&agent, &id);

    // A message from an older desktop is a paste too, and waits for the same.
    let agent = Agent::start_as(
        &daemon,
        "codex-keys-press",
        Plays::Codex,
        Input::PastesAsKeys,
        Some(AuthoringKind::Dispatcher),
        "codex.exe",
    );
    let text = "Please review the plan first";
    let press = message_dispatcher(&agent, text);
    assert_press_cannot_be_typed(&agent, &press);

    std::fs::write(agent.dir.join("takes-pastes"), "").expect("order the mode");
    assert_pressed(&agent, &press, text);
    // The deck adds nothing to what the person wrote (PRD #3014).
    let typed = press_status(&agent, &press).typed_text.expect("the text");
    assert_eq!(typed, text);
    assert_eq!(
        agent.file("keys"),
        format!("\x1b[200~{typed}\x1b[201~\r"),
        "{}",
        agent.state()
    );
}

/// Scenario: Bind `b`, which the deck's notice can type, to accept a row of a list in the config of the Codex in a pane, and post it a message. The deck types nothing, also after the binding is gone again, and the card names the key binding.
#[spec("inbox/windows-doorbell/015")]
#[test]
fn windows_doorbell_015_a_codex_that_binds_a_letter_of_the_notice_is_not_rung() {
    use std::io::Write as _;
    let daemon = Daemon::start_installed(Start::Detached, DOORBELL);
    let agent = Agent::start(&daemon, "codex-binding", Plays::Codex, Input::Raw);
    let config = codex_home(&daemon).join("config.toml");
    let before = std::fs::read(&config).unwrap_or_default();
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&config)
        .and_then(|mut file| file.write_all(b"\n[tui.keymap.list]\naccept = \"b\"\n"))
        .expect("bind the letter");
    let id = agent.post("WINDOWS-CODEX-BINDING-TASK-7b1a");
    assert_held_for(&agent, &id, HoldCause::KeyBinding);

    std::fs::write(&config, before).expect("take the binding back");
    let second = agent.post("WINDOWS-CODEX-BINDING-TASK-7b1b");
    // Long enough for several rounds of the doorbell.
    std::thread::sleep(Duration::from_secs(8));
    assert_held_for(&agent, &second, HoldCause::KeyBinding);
}

/// Scenario: Post a message to a Codex pane whose Codex runs under a program name the deck does not know, so it can't tell which config files that Codex reads. The deck types nothing and the card says that it can't read the key bindings.
#[spec("inbox/windows-doorbell/016")]
#[test]
fn windows_doorbell_016_a_codex_whose_bindings_cannot_be_read_is_not_rung() {
    let daemon = Daemon::start_installed(Start::Detached, DOORBELL);
    let agent = Agent::start_codex_called(&daemon, "codex-unknown", "renamed.exe");
    let id = agent.post("WINDOWS-CODEX-UNKNOWN-TASK-c25e");
    assert_held_for(&agent, &id, HoldCause::BindingsUnreadable);
}

/// Scenario: A stand-in asks its console how pastes arrive, with the questions Codex 0.178.0 asks, and goes by the answer as Codex does. Where this Windows answers, a message's notice arrives as a paste; where it does not, the deck types nothing and the card says why. The answer is printed, since it says whether Codex gets notices on this Windows.
#[spec("inbox/windows-doorbell/017")]
#[test]
fn windows_doorbell_017_the_deck_goes_by_what_this_windows_says_of_pastes() {
    let daemon = Daemon::start_installed(Start::Detached, DOORBELL);
    let agent = Agent::start(&daemon, "codex-asks", Plays::Codex, Input::AsksAboutPastes);
    let answer = agent.file("pastes-answer");
    let version = std::process::Command::new("cmd")
        .args(["/d", "/c", "ver"])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string());
    println!("{version:?}: a paste reaches Codex as one: {answer}");
    let body = "WINDOWS-CODEX-ASKS-TASK-5a03";
    let id = agent.post(body);
    if answer.starts_with("true") {
        agent.assert_delivered(&id, body);
        assert_pasted(&agent, &id);
    } else {
        assert!(answer.starts_with("false"), "{}", agent.state());
        assert_held_for(&agent, &id, HoldCause::PasteAsKeys);
    }
}

/// Scenario: The same Codex stand-in in a pane of the console the desktop app ships, which leaves the questions to its terminal, and with no window attached. It is answered in time, and a message's notice arrives as a paste.
#[spec("inbox/windows-doorbell/019")]
#[test]
fn windows_doorbell_019_codex_gets_the_notice_on_the_shipped_console() {
    let Some(daemon) = Daemon::start_with_shipped_console(Start::Detached, DOORBELL) else {
        return;
    };
    let agent = Agent::start(
        &daemon,
        "codex-asks-shipped",
        Plays::Codex,
        Input::AsksAboutPastes,
    );
    let answer = agent.file("pastes-answer");
    println!("the shipped console: {answer}");
    assert!(answer.starts_with("true"), "{}", agent.state());
    let body = "WINDOWS-CODEX-SHIPPED-TASK-91c4";
    let id = agent.post(body);
    agent.assert_delivered(&id, body);
    assert_pasted(&agent, &id);
}

/// The processes `parent` started that run the deck's program.
fn decks_started_by(parent: Process) -> Vec<Process> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    // SAFETY: no pointer is passed; the handle is checked below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    assert_ne!(snapshot, INVALID_HANDLE_VALUE);
    // SAFETY: plain old data for which zeroes are valid.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut found = Vec::new();
    // SAFETY: the snapshot is open and the entry says its size.
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) };
    while more != 0 {
        let name = String::from_utf16_lossy(&entry.szExeFile);
        let name = name.split('\0').next().unwrap_or_default();
        if entry.th32ParentProcessID == parent.pid
            && name.eq_ignore_ascii_case("dot-agent-deck.exe")
        {
            // The snapshot is older than this line, so its pid may have gone
            // to another process since. Held, the pid names one process, so
            // its parent is asked of that process. An older one was started
            // by a process that had the parent's pid before.
            let deck = Process::of(entry.th32ProcessID);
            found.extend(deck.filter(|deck| {
                deck.born >= parent.born
                    && deck.hold().is_some_and(|_held| {
                        dot_agent_deck::platform::proc::parent_pid_of(deck.pid) == Some(parent.pid)
                    })
            }));
        }
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot, &mut entry) };
    }
    // SAFETY: opened above and closed once.
    unsafe { CloseHandle(snapshot) };
    found
}

/// Scenario: Post a message to each of two agents and close the pane of one at once: the other must still get its message. Then end the helper process the daemon reads the consoles with, and post again: the agent must get that message too, each of the two once.
#[spec("inbox/windows-doorbell/009")]
#[test]
fn windows_doorbell_009_a_closed_pane_and_a_dead_helper_stop_nothing() {
    let daemon = Daemon::start_with(Start::Detached, DOORBELL);
    let closing = Agent::start(&daemon, "closing-agent", Plays::Claude, Input::Raw);
    let staying = Agent::start(&daemon, "staying-agent", Plays::Claude, Input::Raw);
    closing.post("WINDOWS-CLOSING-TASK-9a0d");
    let body = "WINDOWS-STAYING-TASK-ONE-66f2";
    let id = staying.post(body);
    daemon
        .runtime
        .block_on(daemon.client().stop_agent(&closing.id))
        .expect("close the pane");
    staying.assert_delivered(&id, body);

    let helpers = decks_started_by(daemon.process);
    assert!(!helpers.is_empty(), "the daemon runs no helper");
    for helper in &helpers {
        helper.end();
    }
    assert!(
        wait_until(WAIT, || helpers.iter().all(|helper| !helper.runs())),
        "the helper did not end"
    );
    let body = "WINDOWS-STAYING-TASK-TWO-b7c5";
    let id = staying.post(body);
    staying.assert_delivered(&id, body);
    assert_eq!(staying.enters(), 2, "{}", staying.state());
}

/// Scenario: While an agent has a message waiting, press Ctrl-C in a second pane that runs `ping -t`. Ping stops, the agent gets its message, and the daemon is still running.
#[spec("inbox/windows-doorbell/010")]
#[test]
fn windows_doorbell_010_ctrl_c_in_another_pane_stops_only_the_program_there() {
    let daemon = Daemon::start_with(Start::Detached, DOORBELL);
    let agent = Agent::start(&daemon, "raw-agent", Plays::Claude, Input::Raw);
    let shell = daemon.start_agent("cmd.exe", &[]);
    let mut pane = daemon.pane(&shell);
    pane.wait_for(">", WAIT).expect("the prompt");
    pane.type_bytes(b"ping -t 127.0.0.1\r");
    pane.wait_for("TTL=", WAIT).expect("ping is running");

    let body = "WINDOWS-CTRL-C-TASK-15de";
    let id = agent.post(body);
    pane.type_bytes(b"\x03");
    pane.wait_for("Control-C", Duration::from_secs(15))
        .expect("ping was not stopped");
    agent.assert_delivered(&id, body);
    assert_eq!(
        serving(&daemon.runtime, &daemon.attach),
        Some(daemon.process),
        "the daemon did not survive the Ctrl-C"
    );
}

/// Scenario: A team of two is prepared and started over the protocol. Its orchestrator delegates a task to the worker, which is told of it, reads it and reports back; the orchestrator is told of the report and reads it.
#[spec("inbox/windows-doorbell/011")]
#[test]
fn windows_doorbell_011_a_prepared_team_delegates_and_reports_back() {
    const TEAM: &str = "loop";
    const TASK: &str = "WINDOWS-DELEGATED-TASK-5e83";
    const REPORT: &str = "WINDOWS-WORKER-REPORT-b91f";
    let role = |index, name, pane| Role {
        team: TEAM,
        index,
        name,
        pane,
    };
    let daemon = Daemon::start_with(Start::Detached, DOORBELL);
    let project = daemon.dir.path().join("Team Übung");
    std::fs::create_dir(&project).expect("create the project");
    let command = stand_in("stand_in_agent");
    std::fs::write(
        project.join(".dot-agent-deck.toml"),
        format!(
            r#"
[[orchestrations]]
name = "{TEAM}"

[[orchestrations.roles]]
name = "planner"
command = '''{command}'''
agent = "claude"
start = true
prompt_template = "Delegate the work."

[[orchestrations.roles]]
name = "builder"
command = '''{command}'''
agent = "claude"
description = "Does the work."
clear = false
"#
        ),
    )
    .expect("write the config");
    daemon.approve(&project, TEAM);
    let prepared = daemon
        .prepare(&project, TEAM, "Have the builder do it.")
        .unwrap_or_else(|why| panic!("the deck does not prepare a team on Windows: {why}"));
    let start = |role: Role| {
        let (dir, env) = Agent::folder(&daemon, role.pane, Plays::Claude);
        let options = StartAgentOptions {
            rows: ROWS,
            cols: COLS,
            env,
            ..StartAgentOptions::default()
        };
        let id = daemon
            .start_role(&prepared, role, options)
            .unwrap_or_else(|why| panic!("{role:?} was not started: {why}"));
        Agent::started(&daemon, role.pane, Plays::Claude, id, dir)
    };
    let planner = start(role(0, "planner", "planner-pane"));
    let builder = start(role(1, "builder", "builder-pane"));

    planner.run(&["delegate", "--to", "builder", "--task", TASK]);
    assert!(
        wait_until(WAIT, || builder.file("taken").contains(TASK)),
        "the task never reached the worker. {}",
        builder.state()
    );
    let taken = builder.file("taken");
    let id: String = taken
        .split_once("--task-id ")
        .unwrap_or_else(|| panic!("the task names no id to report with: {taken}"))
        .1
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    builder.assert_delivered(&id, TASK);

    builder.run(&["work-done", "--task-id", &id, "--task", REPORT]);
    assert!(
        wait_until(WAIT, || planner.file("taken").contains(REPORT)),
        "the report never reached the orchestrator. {}",
        planner.state()
    );
    assert_eq!(planner.file("taken").matches(REPORT).count(), 1);
    assert_eq!(planner.enters(), 1, "{}", planner.state());
}

/// Scenario: An agent works on a message when its turn is interrupted, which Claude Code says only in its session's transcript. The card turns Idle, and a message posted then is not typed until the hold after an interrupt is over; it arrives after that.
#[spec("inbox/windows-doorbell/012")]
#[test]
fn windows_doorbell_012_an_interrupted_turn_reads_idle_and_holds_the_next_message() {
    // Long enough that a notice nothing held back would come well inside it.
    const HOLD: Duration = Duration::from_secs(20);
    let hold = HOLD.as_millis().to_string();
    let mut env = DOORBELL.to_vec();
    env.push(("DOT_AGENT_DECK_INBOX_INTERRUPT_HOLD_MS", &hold));
    let daemon = Daemon::start_with(Start::Detached, &env);
    let agent = Agent::start(&daemon, "raw-agent", Plays::Claude, Input::Raw);

    // The deck starts the turn, and no Esc is typed: once the user has typed
    // into an agent's pane, the deck types no notice there on Windows, where
    // it cannot check the input box, so the end of the hold would not show.
    publish(&agent.dir, "keep-working", "");
    let first_body = "WINDOWS-INTERRUPTED-TASK-3d18";
    let first = agent.post(first_body);
    assert!(
        wait_until(WAIT, || agent.status() == Some(SessionStatus::Thinking)),
        "the turn never started. {}",
        agent.state()
    );
    let interrupted = Instant::now();
    publish(&agent.dir, "interrupt", "");
    assert!(
        wait_until(WAIT, || agent.status() == Some(SessionStatus::Idle)),
        "the interrupted turn does not read Idle. {}",
        agent.state()
    );
    assert!(
        !agent.file("hooks").contains("Stop: "),
        "a hook ended the turn, not the transcript. {}",
        agent.state()
    );

    let body = "WINDOWS-HELD-TASK-a94e";
    let id = agent.post(body);
    let typed = wait_until(WAIT, || agent.notices(&id) > 0);
    let after = interrupted.elapsed();
    assert!(typed, "the hold never ended. {}", agent.state());
    assert!(
        after >= HOLD,
        "the notice was typed {after:?} after the interrupt, inside the hold. {}",
        agent.state()
    );
    agent.assert_delivered(&id, body);
    agent.assert_delivered(&first, first_body);
    assert_eq!(agent.enters(), 2, "{}", agent.state());
}

/// Scenario: Claude Code starts in a folder it does not trust yet and is about to ask its terminal whether it reads status reports. The deck answers before it is asked, and the answer arrives byte for byte, once, so the agent reports the question it waits at, and its card reads Needs Input. Nothing is typed at the question; once it is answered the session starts, the card reads Idle, and a message arrives.
#[spec("startup-trust/windows/001")]
#[test]
fn startup_trust_windows_001_the_decks_answer_reaches_claude_code() {
    let daemon = Daemon::start_with(Start::Detached, DOORBELL);
    let pane = "trust-agent";
    let (dir, mut env) = Agent::folder(&daemon, pane, Plays::Claude);
    env.push(("DOT_AGENT_DECK_PANE_ID".into(), pane.into()));
    env.push((pane_stand_in::ASKS_TRUST.into(), "1".into()));
    let id = daemon.start_agent_with(StartAgentOptions {
        command: Some(stand_in("stand_in_agent")),
        cwd: Some(dir.to_str().expect("UTF-8").into()),
        display_name: Some(pane.into()),
        rows: ROWS,
        cols: COLS,
        env,
        agent_type: Some(AgentType::ClaudeCode),
        ..StartAgentOptions::default()
    });
    assert_eq!(
        written(&dir, "answer").as_bytes(),
        dot_agent_deck::status_osc::AHEAD_REPLY,
        "the deck's answer did not arrive, as it was sent, before it was asked"
    );
    let agent = Agent {
        daemon: &daemon,
        pane,
        id: id.clone(),
        dir: dir.clone(),
    };
    assert!(
        wait_until(WAIT, || agent.status()
            == Some(SessionStatus::WaitingForInput)),
        "the card does not say that the agent waits. {}",
        agent.state()
    );
    publish(&dir, "trusted", "");
    assert_eq!(
        written(&dir, "at-the-question"),
        "",
        "typed at the question"
    );

    let agent = Agent::started(&daemon, pane, Plays::Claude, id, dir);
    assert_eq!(agent.file("keys"), "", "{}", agent.state());
    let body = "WINDOWS-AFTER-TRUST-TASK-6e27";
    let message = agent.post(body);
    agent.assert_delivered(&message, body);
}

/// Scenario: A Codex asks a question as it starts, and a person answers it in the pane with Enter. The deck can't check the box of a Codex on Windows, so it types no notice for the message that comes then, and the card says that the message waits for the agent to fetch it, instead of showing Idle with no reason. A prompt typed in the pane hands the message over when its turn ends, once: the next turn brings nothing more.
#[spec("inbox/windows-doorbell/018")]
#[test]
fn windows_doorbell_018_the_card_says_why_after_a_startup_question_was_answered() {
    let daemon = Daemon::start_installed(Start::Detached, DOORBELL);
    let pane = "codex-asked-first";
    let (dir, mut env) = Agent::folder(&daemon, pane, Plays::Codex);
    env.push(("DOT_AGENT_DECK_PANE_ID".into(), pane.into()));
    env.push((pane_stand_in::ASKS_FIRST.into(), "1".into()));
    let id = daemon.start_agent_with(StartAgentOptions {
        command: Some(started_by_a_launcher(&daemon, "codex.exe")),
        cwd: Some(dir.to_str().expect("UTF-8").into()),
        display_name: Some(pane.into()),
        rows: ROWS,
        cols: COLS,
        env,
        agent_type: Some(AgentType::Codex),
        ..StartAgentOptions::default()
    });
    let mut person = daemon.pane(&id);
    person
        .wait_for("trust this folder", WAIT)
        .expect("the question");
    person.type_bytes(b"\r");

    let agent = Agent::started(&daemon, pane, Plays::Codex, id, dir);
    let body = "WINDOWS-CODEX-ASKED-FIRST-TASK-4d17";
    let message = agent.post(body);
    assert_held(&daemon, &agent.id);
    // Issue #2468: the answer is something typed into a box nobody can check.
    assert_eq!(
        hold_cause(&daemon, &agent.id),
        Some(HoldCause::BoxNotChecked),
        "{}",
        agent.state()
    );
    assert_eq!(agent.file("keys"), "", "{}", agent.state());
    assert_eq!(agent.message(&message).state, StateName::Queued);

    person.type_bytes(b"go on\r");
    assert!(
        wait_until(WAIT, || agent.message(&message).state
            == StateName::Acknowledged),
        "{}",
        agent.state()
    );
    // Codex takes a waiting message from its turn-end hook, whose record the
    // stand-in writes once the hook has ended. A second whole turn hands over
    // nothing more.
    let turns = |n| {
        wait_until(WAIT, || agent.file("hooks").matches("Stop: ").count() == n)
            && agent.file("hooks").matches(body).count() == 1
    };
    assert!(turns(1), "{}", agent.state());
    person.type_bytes(b"and on\r");
    assert!(turns(2), "{}", agent.state());
    assert_eq!(agent.message(&message).deliveries, 1, "{}", agent.state());
    assert_eq!(agent.notices(&message), 0, "{}", agent.state());
}

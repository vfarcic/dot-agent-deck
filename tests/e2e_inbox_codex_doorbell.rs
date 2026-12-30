#![cfg(all(feature = "e2e", unix))]

//! PRD #1666 part 3, Q27 and Q28 (`inbox/codex/027`, `inbox/codex/028`): the
//! doorbell rung into a Codex generation on Codex's facts, through the
//! real wrapper, writer, hook CLI and daemon, against a scripted Codex screen
//! (`tests/support/codex_composer.py`) that draws the measured header,
//! composer, transcript and dialogs. No Codex CLI, model or credential is
//! used.
//!
//! What is synthetic, and so not proven here: the screen is a script, not
//! Codex; 027's generations are made ready by its own hooks run by hand
//! (`Deck::idle`), where a real Codex sends its first only with its first
//! prompt (028 has no such step); the hooks are trusted through a `codex
//! app-server` stand-in, so the wrapper reports nothing from the screen's
//! output (the untrusted-hooks path is not covered here), except where the
//! launch command can move Codex to another folder ([`Launch`], issue #2995).
//! `fleet-view/typed/034` sends the user's own message into the same stand-in
//! (issue #2997), whose drawing of a pasted text is Codex 0.180.0's; what the
//! real one draws is replayed in `tests/doorbell_screen_profiles.rs`. The daemon reads
//! Codex's shipped facts, `head_echo` included, as production does: nothing
//! assumes a measurement here.
dot_agent_deck_test_harness::link!();
#[path = "support/directory_repository.rs"]
mod directory;
#[path = "support/inbox_doorbell.rs"]
mod inbox;

use inbox::*;
use serde_json::{Value, json};
use spec::spec;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// The measured release.
const MEASURED: &str = "0.164.0";
/// The settle window the deck gives every Codex: the slowest start-up dialog
/// recorded on any Codex release (4.461 s, on 0.160.0) plus half.
const MEASURED_SETTLE: Duration = Duration::from_micros(6_691_500);
/// Long enough for a fresh generation's settle window and its ring.
const RING_WAIT: Duration = Duration::from_secs(40);

/// The daemon's and the pane's `PATH`: first the `codex app-server`
/// stand-in the deck's wrapper asks for its hooks' trust hashes, so the hooks
/// are trusted and the wrapper reports nothing from the screen's output.
fn path() -> String {
    let stand_in = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/codex-synthetic");
    format!("{}:/usr/bin:/bin", stand_in.display())
}

/// What that stand-in answers to `hooks/list`: the deck's own hooks, by the
/// command the install wrote (`tests/e2e_codex_status.rs` answers the same).
fn hook_list_response() -> String {
    let entry = |event: &str, camel: &str| {
        json!({
            "key": format!("__CODEX_HOME__/hooks.json:{event}:0:0"),
            "eventName": camel, "handlerType": "command", "matcher": null,
            "command": "__DECK_COMMAND__", "timeoutSec": 600, "statusMessage": null,
            "sourcePath": "__CODEX_HOME__/hooks.json", "source": "user", "pluginId": null,
            "displayOrder": 0, "enabled": true, "isManaged": false,
            "currentHash": format!("sha256:{event}"), "trustStatus": "untrusted"
        })
    };
    json!({"id": 2, "result": {"data": [{"cwd": "/workspace", "hooks": [
        entry("session_start", "sessionStart"),
        entry("user_prompt_submit", "userPromptSubmit"),
        entry("pre_tool_use", "preToolUse"),
        entry("post_tool_use", "postToolUse"),
        entry("permission_request", "permissionRequest"),
        entry("stop", "stop"),
    ], "warnings": [], "errors": []}]}})
    .to_string()
}

/// One sandbox daemon with its log.
struct Deck {
    daemon: common::DaemonProc,
    log: PathBuf,
    script: PathBuf,
    _bin: tempfile::TempDir,
}

/// One scripted Codex generation in a pane.
struct Codex {
    pane: Pane,
    base: PathBuf,
}

impl Deck {
    fn new() -> Self {
        Self::with(&[])
    }

    /// [`Self::new`] with `extra` in the daemon's environment after its own.
    fn with(extra: &[(&str, &str)]) -> Self {
        let bin = common::harness_tempdir().unwrap();
        let script = bin.path().join("codex-composer.py");
        std::fs::write(
            bin.path().join("composer_external_edit.py"),
            include_str!("support/composer_external_edit.py"),
        )
        .unwrap();
        std::fs::write(&script, include_str!("support/codex_composer.py")).unwrap();
        let log = bin.path().join("deck.log");
        let hooks = hook_list_response();
        let mut env = vec![
            ("PATH", path()),
            ("CODEX_HOOK_LIST_RESPONSE", hooks),
            ("DOT_AGENT_DECK_LOG", log.to_str().unwrap().to_string()),
            ("RUST_LOG", "doorbell=debug".to_string()),
            // A held task shows its reason after two seconds, not two minutes.
            (
                "DOT_AGENT_DECK_INBOX_WAKE_STALL_AFTER_MS",
                "2000".to_string(),
            ),
        ];
        env.extend(extra.iter().map(|&(k, v)| (k, v.to_string())));
        let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let daemon = daemon_unbound(&env);
        Deck {
            daemon,
            log,
            script,
            _bin: bin,
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// The log's lines naming `agent` (quoted, as the doorbell's lines put
    /// it, or bare, as `pane release` puts it) and containing `needle`.
    fn lines(&self, agent: &str, needle: &str) -> Vec<String> {
        let quoted = format!("agent_id=\"{agent}\"");
        let bare = format!("agent_id={agent} ");
        self.log()
            .lines()
            .filter(|l| (l.contains(&quoted) || l.contains(&bare)) && l.contains(needle))
            .map(str::to_string)
            .collect()
    }

    /// Start the scripted Codex screen drawing `release` in pane `name`,
    /// spawned as `agent_type`, or with none for the deck to learn from the
    /// agent's own hooks; `before` is written beside it first.
    fn codex(
        &self,
        name: &str,
        release: &str,
        agent_type: Option<&str>,
        before: &[(&str, &str)],
    ) -> Codex {
        self.codex_with(name, release, agent_type, before, (40, 140), "")
    }

    /// [`Self::codex`] at `size` (rows, columns), with `launcher` run in the
    /// pane's shell before the screen starts, as a launcher prints before the
    /// agent it runs.
    fn codex_with(
        &self,
        name: &str,
        release: &str,
        agent_type: Option<&str>,
        before: &[(&str, &str)],
        size: (u16, u16),
        launcher: &str,
    ) -> Codex {
        let base = self.daemon.home.join(name);
        for (suffix, text) in before {
            std::fs::write(format!("{}{suffix}", base.display()), text).unwrap();
        }
        let quote = |path: &Path| path.to_string_lossy().replace('\'', "'\\''");
        let command = common::capability_export_command(&format!(
            "{launcher}exec python3 '{}' '{}' '{}' '{release}'",
            quote(&self.script),
            quote(&base),
            quote(Path::new(env!("CARGO_BIN_EXE_dot-agent-deck")))
        ));
        let reply = attach(
            &self.daemon,
            json!({"op":"start-agent","command":command,"agent_type":agent_type,
            "cwd":self.daemon.home,"rows":size.0,"cols":size.1,
            "env":[["DOT_AGENT_DECK_PANE_ID",name],["CODEX_HOME",self.daemon.home.join(".codex")],
                ["PATH",path()]],
            "display_name":name}),
        );
        assert_eq!(reply["ok"], true, "start the scripted Codex: {reply}");
        let agent = reply["id"].as_str().unwrap().to_string();
        let pid = base.with_extension("pid");
        assert!(
            common::wait_until(common::child_boot_budget(), || std::fs::read_to_string(
                &pid
            )
            .is_ok_and(|text| text.parse::<u32>().is_ok())),
            "the scripted Codex must start"
        );
        let token = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(common::recorded_hook_capability(&self.daemon.home, &agent))
            .expect("the pane's capability");
        let pane = Pane {
            id: name.into(),
            agent,
            token,
            pid: std::fs::read_to_string(&pid).unwrap().parse().unwrap(),
            capture: base.with_extension("bytes"),
            attach_socket: self.daemon.attach_socket.clone(),
        };
        Codex { pane, base }
    }

    /// The scripted Codex screen started as a direct Codex in pane `name`:
    /// its command a plain argv whose first word is a `codex` of its own (a
    /// shim that records the pane's capability, as
    /// `common::capability_export_command` does, then runs the screen), so
    /// the deck installs its helper under the e2e assumption and prepares
    /// Codex's export directory in `$CODEX_HOME` first.
    fn direct_codex(&self, name: &str, release: &str) -> Codex {
        self.codex_through(name, release, "")
    }

    /// [`Self::direct_codex`] with `launcher` (words, ending in a blank)
    /// before the shim on the pane's command, so the deck classes the pane
    /// as a launcher of its declared Codex (`env '<shim>' …`).
    fn codex_through(&self, name: &str, release: &str, launcher: &str) -> Codex {
        self.codex_in(name, release, launcher, &self.daemon.home, "")
    }

    /// [`Self::codex_through`] in a pane that starts in `cwd`, with `flags`
    /// (words, ending in a blank) right after the shim, as Codex's own.
    fn codex_in(
        &self,
        name: &str,
        release: &str,
        launcher: &str,
        cwd: &Path,
        flags: &str,
    ) -> Codex {
        self.codex_as(name, release, launcher, cwd, flags, None)
    }

    /// [`Self::codex_in`], recorded as an agent of `kind`: the user's own
    /// message is typed only into a `dispatcher`.
    fn codex_as(
        &self,
        name: &str,
        release: &str,
        launcher: &str,
        cwd: &Path,
        flags: &str,
        kind: Option<&str>,
    ) -> Codex {
        let bin = self.daemon.home.join(format!("bin-{name}"));
        std::fs::create_dir(&bin).unwrap();
        let shim = bin.join("codex");
        let quote = |path: &Path| path.to_string_lossy().replace('\'', "'\\''");
        std::fs::write(
            &shim,
            format!(
                "#!/bin/sh\n(umask 077; printf '%s' \"$DOT_AGENT_DECK_PANE_CAPABILITY\" > '{}'/\".test-capability-$DOT_AGENT_DECK_AGENT_ID\")\nexec python3 '{}' \"$@\"\n",
                quote(&self.daemon.home),
                quote(&self.script)
            ),
        )
        .unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o700)).unwrap();
        let base = self.daemon.home.join(name);
        let command = format!(
            "{launcher}'{}' {flags}'{}' '{}' '{release}'",
            quote(&shim),
            quote(&base),
            quote(Path::new(env!("CARGO_BIN_EXE_dot-agent-deck")))
        );
        let reply = attach(
            &self.daemon,
            json!({"op":"start-agent","command":command,"agent_type":"codex",
            "client_seeded_kind":kind,"cwd":cwd,"rows":40,"cols":140,
            "env":[["DOT_AGENT_DECK_PANE_ID",name],["CODEX_HOME",self.daemon.home.join(".codex")],
                ["PATH",path()]],
            "display_name":name}),
        );
        assert_eq!(
            reply["ok"], true,
            "start the direct scripted Codex: {reply}"
        );
        let agent = reply["id"].as_str().unwrap().to_string();
        let pid = base.with_extension("pid");
        assert!(
            common::wait_until(common::child_boot_budget(), || std::fs::read_to_string(
                &pid
            )
            .is_ok_and(|text| text.parse::<u32>().is_ok())),
            "the scripted Codex must start"
        );
        let token = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(common::recorded_hook_capability(&self.daemon.home, &agent))
            .expect("the pane's capability");
        let pane = Pane {
            id: name.into(),
            agent,
            token,
            pid: std::fs::read_to_string(&pid).unwrap().parse().unwrap(),
            capture: base.with_extension("bytes"),
            attach_socket: self.daemon.attach_socket.clone(),
        };
        Codex { pane, base }
    }

    /// The deck's own Codex hook for `event`, run with the pane's identity.
    fn hook(&self, codex: &Codex, event: &str) {
        // The generation's own session, never another pane's or its
        // predecessor's.
        let payload = json!({"hook_event_name":event,"session_id":format!("{}-session", codex.pane.agent),
            "cwd":self.daemon.home});
        let mut child = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
            .args(["hook", "--agent", "codex"])
            .env_clear()
            .env("HOME", &self.daemon.home)
            .env("CODEX_HOME", self.daemon.home.join(".codex"))
            .env("DOT_AGENT_DECK_SOCKET", &self.daemon.hook_socket)
            .env("DOT_AGENT_DECK_PANE_ID", &codex.pane.id)
            .env("DOT_AGENT_DECK_AGENT_ID", &codex.pane.agent)
            .env("DOT_AGENT_DECK_PANE_CAPABILITY", &codex.pane.token)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "hook {event}: {output:?}");
    }

    /// The generation's own SessionStart and Stop: started, then idle.
    fn idle(&self, codex: &Codex) {
        self.hook(codex, "SessionStart");
        self.hook(codex, "Stop");
    }

    /// The deck latched `release` from the generation's start-up header.
    fn latched(&self, codex: &Codex, release: &str) {
        let want = format!("release={release}");
        assert!(
            common::wait_until(WAIT, || !self
                .lines(&codex.pane.agent, "pane release")
                .iter()
                .all(|l| !l.contains(&want))),
            "the deck latches {release}: {}",
            self.log()
        );
    }

    /// The settle anchor the deck took for the generation (CLOCK_MONOTONIC
    /// ns).
    fn anchor(&self, codex: &Codex) -> u64 {
        let line = self
            .lines(&codex.pane.agent, "settle anchor")
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("a settle anchor: {}", self.log()));
        let at = line.find("anchor=").unwrap() + "anchor=".len();
        line[at..]
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap()
            .parse()
            .unwrap()
    }

    /// The agent's record, as `list-agents` and the desktop read it.
    fn record(&self, codex: &Codex) -> Value {
        attach(&self.daemon, json!({"op":"list-agents"}))["agent_records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == codex.pane.agent)
            .cloned()
            .unwrap_or_default()
    }

    /// Stop the generation in `codex`'s pane, keeping the pane's name free.
    fn stop(&self, codex: Codex) {
        assert_eq!(
            attach(
                &self.daemon,
                json!({"op":"stop-agent","id":codex.pane.agent})
            )["ok"],
            true
        );
        let base = codex.base.clone();
        // Its drop asks for the same stop again, which the daemon ignores.
        drop(codex);
        for suffix in [
            "pid",
            "bytes",
            "inputs",
            "turns",
            "hooks",
            "dialog_bytes",
            "dialog",
            "dialog_on_head",
            "keep",
            "swallow",
            "extra",
            "hidden",
            "redraw",
            "noheader",
            "late",
            "late_enter",
            "stall_on_head",
            "browser_on_rest",
            "browser_state",
        ] {
            let _ = std::fs::remove_file(base.with_extension(suffix));
        }
    }
}

impl Codex {
    fn file(&self, suffix: &str) -> PathBuf {
        PathBuf::from(format!("{}{suffix}", self.base.display()))
    }

    fn set(&self, suffix: &str, text: &str) {
        std::fs::write(self.file(suffix), text).unwrap();
    }

    fn clear(&self, suffix: &str) {
        let _ = std::fs::remove_file(self.file(suffix));
    }

    /// Each read the screen took from its terminal: when, and the bytes.
    fn inputs(&self) -> Vec<(u64, String)> {
        std::fs::read_to_string(self.base.with_extension("inputs"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .map(|v| {
                (
                    v["t"].as_u64().unwrap(),
                    v["bytes"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    fn typed(&self) -> String {
        String::from_utf8_lossy(&bytes(&self.pane)).into_owned()
    }

    fn dialog_bytes(&self) -> Vec<u8> {
        std::fs::read(self.base.with_extension("dialog_bytes")).unwrap_or_default()
    }

    /// The doorbell line the deck typed for `id`, once submitted.
    fn rung(&self, id: &str) -> Option<String> {
        rung_line(&self.pane, id)
    }
}

/// The token head `(xxxxxx)` of a ring line.
fn head(line: &str) -> &str {
    &line[..8]
}

/// Every byte the deck writes to ring `line` into a Codex pane: the token
/// head as keys, the rest as one bracketed paste, and one Enter.
fn typed_ring(line: &str) -> String {
    format!("{}\r", ring_bytes("codex", line))
}

/// Ring `id` into `codex` and wait for it to be submitted and the task taken
/// by the prompt hook; returns the line.
fn delivered(deck: &Deck, codex: &Codex, id: &str) -> String {
    assert!(
        common::wait_until(RING_WAIT, || codex.rung(id).is_some()),
        "the doorbell rings {id}: {:?}\n{}",
        codex.typed(),
        deck.log()
    );
    state(&deck.daemon, &codex.pane, id, "acknowledged");
    codex.rung(id).unwrap()
}

/// Scenario: Start the scripted Codex screen drawing measured release 0.164.0 behind the real wrapper, report its own SessionStart and Stop, and queue a task. No byte reaches it before its settle window (the slowest recorded start-up dialog plus half, 6.69 s after the anchor) has passed; then the deck types the token head `(xxxxxx)` alone, the rest of the line as one bracketed paste once the head is on screen, and one Enter, nothing else; Codex's own prompt hook hands the task over and it is acknowledged, and the record's WAKE names Codex's turn-end hand-over with nothing holding the doorbell.
#[spec("inbox/codex/027")]
#[test]
fn codex_027_a_measured_codex_is_rung_in_two_stages_after_its_settle_window() {
    let deck = Deck::new();
    let codex = deck.codex("codex-027", MEASURED, Some("codex"), &[]);
    deck.latched(&codex, MEASURED);
    deck.idle(&codex);
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    let line = delivered(&deck, &codex, &id);
    assert!(is_ring_line(&line, &id), "{line}");
    assert_eq!(
        codex.typed(),
        typed_ring(&line),
        "the head as keys, the rest as one bracketed paste, and one Enter, nothing else"
    );
    let inputs = codex.inputs();
    assert_eq!(
        inputs[0].1,
        head(&line),
        "the first write is the token head alone: {inputs:?}"
    );
    let anchor = deck.anchor(&codex);
    assert!(
        inputs[0].0 >= anchor + MEASURED_SETTLE.as_nanos() as u64,
        "no byte before the settle window: first {} ns after the anchor",
        inputs[0].0.saturating_sub(anchor)
    );
    let attempts = deck.lines(&codex.pane.agent, "doorbell attempt");
    assert!(
        attempts
            .iter()
            .any(|l| l.contains("staged=true") && l.contains("release=\"0.164.0\"")),
        "{attempts:?}"
    );
    // Codex's own Stop hook takes its messages at turn end, the route WAKE
    // names first; nothing holds the doorbell behind it.
    let record = deck.record(&codex);
    assert_eq!(record["inbox"]["wake"], "turn_end", "{record}");
    assert!(record["inbox"]["wake_hold"].is_null(), "{record}");
}

/// Scenario: Start the scripted Codex screen drawing measured release 0.164.0 with its hooks switched off, so a submitted line runs no hook, and queue a task. The deck rings with a line naming its absolute path, longer than the 140-column row, which Codex draws over more than one row; with no hook to report the ring, the attempt still ends Submitted, proved by the submitted line in Codex's transcript alone.
#[spec("inbox/codex/027")]
#[test]
fn codex_027_a_long_line_is_proved_submitted_by_the_transcript_alone() {
    let deck = Deck::new();
    let codex = deck.codex(
        "codex-027-transcript",
        MEASURED,
        Some("codex"),
        &[(".nohook", "")],
    );
    deck.latched(&codex, MEASURED);
    deck.idle(&codex);
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    let ended = || {
        deck.lines(&codex.pane.agent, "doorbell attempt ended")
            .into_iter()
            .find(|l| l.contains("attempt=1"))
    };
    assert!(
        common::wait_until(RING_WAIT, || ended().is_some()),
        "the first ring ends: {:?}\n{}",
        codex.typed(),
        deck.log()
    );
    let line = codex.rung(&id).expect("the ring's line was submitted");
    // Issue #1730: the line names the deck's absolute path, so it is wider
    // than the composer's 138 columns and its transcript row wraps.
    assert!(line.chars().count() > 138, "{line}");
    assert!(
        ended().is_some_and(|l| l.contains("outcome=Submitted")),
        "proved submitted with no hook: {:?}\n{}",
        ended(),
        deck.log()
    );
    assert!(
        codex.hook_events().is_empty(),
        "no hook ran: {:?}",
        codex.hook_events()
    );
}

/// Scenario: With measured Codex 0.164.0's header latched and the generation idle, open each of its post-ready dialogs in turn (update, folder trust, hooks review) and queue a task. After the settle window the deck's admission sees the dialog and types nothing, neither into the dialog nor anywhere else, and logs the dialog as why; once the dialog closes the empty composer is rung and the task delivered.
#[spec("inbox/codex/027")]
#[test]
fn codex_027_a_dialog_at_admission_gets_no_byte() {
    for dialog in ["update", "trust", "hooks"] {
        let deck = Deck::new();
        let codex = deck.codex(&format!("codex-027-{dialog}"), MEASURED, Some("codex"), &[]);
        deck.latched(&codex, MEASURED);
        codex.set(".dialog", dialog);
        deck.idle(&codex);
        let id = enqueue(&deck.daemon, &codex.pane, BODY);
        let why = format!("Dialog(\"{dialog}\")");
        assert!(
            common::wait_until(RING_WAIT, || !deck
                .lines(&codex.pane.agent, &why)
                .is_empty()),
            "{dialog}: admission refuses the dialog: {}",
            deck.log()
        );
        unchanged(&codex.pane, Duration::from_millis(1500));
        assert!(
            bytes(&codex.pane).is_empty(),
            "{dialog}: {:?}",
            codex.typed()
        );
        assert!(codex.dialog_bytes().is_empty(), "{dialog}");
        state(&deck.daemon, &codex.pane, &id, "queued");

        codex.clear(".dialog");
        let line = delivered(&deck, &codex, &id);
        assert_eq!(codex.typed(), typed_ring(&line), "{dialog}");
    }
}

/// Scenario: Measured Codex 0.164.0 opens its folder-trust dialog the moment the deck's token head lands in its composer. The deck types nothing more: no rest of the line, no Enter and no delete, so the dialog receives no byte; the attempt ends unresolved with the dialog named, and the card says a dialog opened while the deck was typing.
#[spec("inbox/codex/027")]
#[test]
fn codex_027_a_dialog_on_the_head_gets_nothing_more() {
    let deck = Deck::new();
    let codex = deck.codex(
        "codex-027-head",
        MEASURED,
        Some("codex"),
        &[(".dialog_on_head", "")],
    );
    deck.latched(&codex, MEASURED);
    deck.idle(&codex);
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    assert!(
        common::wait_until(RING_WAIT, || !deck
            .lines(&codex.pane.agent, "doorbell attempt ended")
            .is_empty()),
        "the attempt ends: {}",
        deck.log()
    );
    let ended = deck.lines(&codex.pane.agent, "doorbell attempt ended");
    assert!(
        ended[0].contains("DialogAfterTyping"),
        "the dialog is the cause: {ended:?}"
    );
    unchanged(&codex.pane, Duration::from_millis(1500));
    let typed = codex.typed();
    assert_eq!(typed.len(), 8, "the head alone: {typed:?}");
    assert!(typed.starts_with('(') && typed.ends_with(')'), "{typed:?}");
    let inputs = codex.inputs();
    assert!(
        inputs[0].0 >= deck.anchor(&codex) + MEASURED_SETTLE.as_nanos() as u64,
        "no byte before the measured settle window"
    );
    assert!(
        codex.dialog_bytes().is_empty(),
        "{:?}",
        codex.dialog_bytes()
    );
    state(&deck.daemon, &codex.pane, &id, "queued");
    assert!(
        common::wait_until(WAIT, || deck.record(&codex)["inbox"]["wake_hold"]
            == "dialog_during_ring"),
        "{}",
        deck.record(&codex)
    );
}

/// Scenario: Measured Codex 0.164.0 opens its hooks browser on reading the first byte after the deck's token head, so the browser, drawn as Codex 0.178.0 draws it, takes the rest of the line. No hook is trusted or turned off and no Enter reaches the pane; the browser still says three hooks need review and the task stays queued, and once the user closes it and clears the box their own prompt hands the task over.
#[spec("inbox/codex/027")]
#[test]
fn codex_027_a_hooks_browser_that_takes_the_rest_trusts_no_hook() {
    let deck = Deck::new();
    let codex = deck.codex(
        "codex-027-browser",
        MEASURED,
        Some("codex"),
        &[(".browser_on_rest", "")],
    );
    deck.latched(&codex, MEASURED);
    deck.idle(&codex);
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    assert!(
        common::wait_until(RING_WAIT, || !deck
            .lines(&codex.pane.agent, "doorbell attempt ended")
            .is_empty()),
        "the attempt ends: {}",
        deck.log()
    );
    unchanged(&codex.pane, Duration::from_millis(1500));
    let browser: Value = std::fs::read_to_string(codex.base.with_extension("browser_state"))
        .map(|text| serde_json::from_str(&text).unwrap())
        .unwrap_or_else(|error| {
            panic!(
                "set-up: the rest opens the browser: {error}\n{:?}\n{}",
                codex.typed(),
                deck.log()
            )
        });
    for hook in browser["hooks"].as_array().unwrap() {
        assert_eq!(
            (&hook["trusted"], &hook["enabled"]),
            (&json!(false), &json!(true)),
            "the deck's line acted on a hook in Codex's hooks browser: {browser}"
        );
    }
    assert!(
        !codex.typed().contains('\r'),
        "no Enter: {:?}",
        codex.typed()
    );
    let shown = screen(&deck.daemon, &codex.pane);
    assert!(
        shown.contains("3 hooks need review") && shown.contains("esc close"),
        "the browser as it opened: {shown}"
    );
    state(&deck.daemon, &codex.pane, &id, "queued");

    let mut user = common::AttachInput::attach(&deck.daemon.attach_socket, &codex.pane.agent);
    user.write("\x1b");
    assert!(
        common::wait_until(WAIT, || !screen(&deck.daemon, &codex.pane)
            .contains("esc close")),
        "Esc closes the browser"
    );
    user.write("\x15user-prompt\r");
    state(&deck.daemon, &codex.pane, &id, "acknowledged");
    assert!(codex.rung(&id).is_none(), "{:?}", codex.typed());
}

/// A direct Codex whose `$CODEX_HOME/config.toml` is `config`, idle with a
/// task queued for it.
fn codex_with_config(name: &str, config: &str) -> (Deck, Codex, String) {
    let deck = Deck::with(PREPARED);
    let home = codex_home(&deck);
    std::fs::write(home.join("config.toml"), config).unwrap();
    let codex = deck.direct_codex(name, MEASURED);
    deck.latched(&codex, MEASURED);
    deck.idle(&codex);
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    (deck, codex, id)
}

/// How a [`codex_with_project`] stand-in gets to the project folder.
#[derive(Debug, Clone, Copy, PartialEq)]
enum EntersBy {
    /// The pane starts there.
    ItsPane,
    /// The pane starts in the home folder; its command names the project.
    ItsCommand,
    /// The same, but the command reads the project's path from a file, so
    /// only the running stand-in shows where it is. It runs as a script named
    /// `codex`, as npm's Codex does. Linux: elsewhere the deck reads no
    /// process.
    #[cfg(target_os = "linux")]
    AFile,
}

/// A Codex stand-in, idle with a task queued, whose project folder binds `b`
/// to accept a list row and is recorded in Codex's own config as `trust`.
fn codex_with_project(name: &str, trust: &str, enters: EntersBy) -> (Deck, Codex, String) {
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut deck = Deck::with(PREPARED);
    let project = deck.daemon.home.join("project");
    std::fs::create_dir_all(project.join(".codex")).unwrap();
    std::fs::write(
        project.join(".codex/config.toml"),
        "[tui.keymap.list]\naccept = [\"enter\", \"b\"]\n",
    )
    .unwrap();
    let project = std::fs::canonicalize(project).unwrap();
    std::fs::write(
        codex_home(&deck).join("config.toml"),
        format!(
            "[projects.\"{}\"]\ntrust_level = \"{trust}\"\n",
            project.display()
        ),
    )
    .unwrap();
    let codex = match enters {
        EntersBy::ItsPane => deck.codex_in(name, MEASURED, "", &project, ""),
        EntersBy::ItsCommand => {
            let enter = format!("cd '{}' && ", project.display());
            deck.codex_through(name, MEASURED, &enter)
        }
        #[cfg(target_os = "linux")]
        EntersBy::AFile => {
            let named = deck.script.with_file_name("codex");
            std::fs::rename(&deck.script, &named).unwrap();
            deck.script = named;
            let file = deck.daemon.home.join("project-path");
            std::fs::write(&file, project.to_str().unwrap()).unwrap();
            let enter = format!("cd \"$(cat '{}')\" && ", file.display());
            deck.codex_through(name, MEASURED, &enter)
        }
    };
    deck.latched(&codex, MEASURED);
    deck.idle(&codex);
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    (deck, codex, id)
}

/// Scenario: Start a Codex stand-in in a trusted project whose own `.codex/config.toml` binds `b`, a letter the token head can hold, to accept a list row, once in a pane that starts in the project, once with the command `cd <project> && codex` from another folder, and once with a command that reads the project's path from a file, and queue a task. The deck types nothing, through the settle window and after, and the card's reason is the key binding.
#[spec("inbox/codex/027")]
#[test]
fn codex_027_a_projects_key_binding_on_a_head_letter_is_never_rung() {
    let ways = [
        EntersBy::ItsPane,
        EntersBy::ItsCommand,
        #[cfg(target_os = "linux")]
        EntersBy::AFile,
    ];
    for (n, enters) in ways.into_iter().enumerate() {
        let (deck, codex, id) =
            codex_with_project(&format!("codex-027-project-{n}"), "trusted", enters);
        let held = || {
            let inbox = &deck.record(&codex)["inbox"];
            inbox["wake_hold"] == "cannot_type" && inbox["hold_detail"]["cause"] == "key_binding"
        };
        common::wait_until(RING_WAIT, || !bytes(&codex.pane).is_empty() || held());
        assert!(
            bytes(&codex.pane).is_empty(),
            "{enters:?}: the deck rang a Codex whose project binds `b`: {:?}",
            codex.typed()
        );
        assert!(held(), "{enters:?}: {}", deck.record(&codex));
        unchanged(&codex.pane, MEASURED_SETTLE + Duration::from_secs(3));
        state(&deck.daemon, &codex.pane, &id, "queued");
    }
}

/// Scenario: Start the same Codex stand-in in its project, the project binding `b` as before but marked untrusted in Codex's own config, so Codex skips the project's file. The deck rings it once and the task is delivered.
#[spec("inbox/codex/027")]
#[test]
fn codex_027_an_untrusted_projects_key_binding_is_still_rung() {
    let (deck, codex, id) =
        codex_with_project("codex-027-untrusted", "untrusted", EntersBy::ItsPane);
    let line = delivered(&deck, &codex, &id);
    assert_eq!(codex.typed(), typed_ring(&line));
}

/// Scenario: Start a direct Codex stand-in whose `config.toml` binds `b`, a letter the token head can hold, to accept a list row, and separately to approve a command, and queue a task. The deck types nothing, through the settle window and past it; the record holds with `cannot_type` and the cause `key_binding`, an attached TUI's card says a Codex key binding uses a letter the deck types, and the user's own prompt hands the task over.
#[spec("inbox/codex/027")]
#[test]
fn codex_027_a_key_binding_on_a_head_letter_is_never_rung() {
    let words: Value = serde_json::from_str(include_str!("fixtures/inbox-display.json")).unwrap();
    // A sidebar card cuts its notice row short; `inbox/probe/017` reads the
    // whole sentence.
    let expected: String = words["cannotTypeDetails"]["key_binding"]
        .as_str()
        .unwrap()
        .chars()
        .take(40)
        .collect();
    for (context, config) in [
        ("list", "[tui.keymap.list]\naccept = [\"enter\", \"b\"]\n"),
        (
            "approval",
            "[tui.keymap.approval]\napprove = [\"y\", \"b\"]\n",
        ),
    ] {
        let (deck, codex, id) = codex_with_config(&format!("codex-027-bound-{context}"), config);
        let held = || {
            let inbox = &deck.record(&codex)["inbox"];
            inbox["wake_hold"] == "cannot_type" && inbox["hold_detail"]["cause"] == "key_binding"
        };
        common::wait_until(RING_WAIT, || !bytes(&codex.pane).is_empty() || held());
        assert!(
            bytes(&codex.pane).is_empty(),
            "{context}: the deck rang a Codex whose key binding uses `b`: {:?}",
            codex.typed()
        );
        assert!(held(), "{context}: {}", deck.record(&codex));
        unchanged(&codex.pane, MEASURED_SETTLE + Duration::from_secs(3));
        state(&deck.daemon, &codex.pane, &id, "queued");

        let tui = common::TuiDeck::builder()
            .with_pty_size(200, 50)
            .with_env(
                "DOT_AGENT_DECK_ATTACH_SOCKET",
                deck.daemon.attach_socket.to_string_lossy(),
            )
            .with_env(
                "DOT_AGENT_DECK_SOCKET",
                deck.daemon.hook_socket.to_string_lossy(),
            )
            .launch_with_fixture("minimal");
        assert!(
            common::wait_until(WAIT, || tui.snapshot_grid().contains(&expected)),
            "{context}: the card says why:\n{}",
            tui.snapshot_grid()
        );
        assert!(
            bytes(&codex.pane).is_empty(),
            "{context}: {:?}",
            codex.typed()
        );

        let mut user = common::AttachInput::attach(&deck.daemon.attach_socket, &codex.pane.agent);
        user.write("user-prompt\r");
        state(&deck.daemon, &codex.pane, &id, "acknowledged");
        assert!(
            codex.rung(&id).is_none(),
            "{context}: the prompt route, not a ring: {:?}",
            codex.typed()
        );
    }
}

/// Scenario: The control for the test above: the same direct Codex stand-in whose `config.toml` binds a modified stroke (`alt-b`) and a letter the token head never holds (`u`) to accept a list row, and `b` to scroll the pager. None of them can act on the head, so the deck rings and the task is delivered.
#[spec("inbox/codex/027")]
#[test]
fn codex_027_a_harmless_key_binding_is_still_rung() {
    let (deck, codex, id) = codex_with_config(
        "codex-027-harmless",
        "[tui.keymap.list]\naccept = [\"enter\", \"alt-b\", \"u\"]\n\n[tui.keymap.pager]\nscroll_up = [\"up\", \"b\"]\n",
    );
    delivered(&deck, &codex, &id);
}

/// Scenario: Type a doorbell-shaped line naming another message into measured Codex 0.164.0's composer, as a user would, and queue a task: the deck adds no byte (no line, no Enter, no delete) through its settle window and well past it. Clearing the composer leaves a box no check can read (the deck never finds a Codex process below this launched stand-in to check it with), so the task stays held, the card saying the box can't be checked, and nothing is typed; the user's own prompt hands it over. The deck's own old line typed back is `codex_027_the_decks_own_line_typed_back_gets_no_byte_and_the_next_ring_a_fresh_token`, where a check can read the box.
#[spec("inbox/codex/027")]
#[test]
fn codex_027_a_doorbell_shaped_line_the_deck_did_not_type_gets_no_byte() {
    let deck = Deck::new();
    let codex = deck.codex("codex-027-foreign", MEASURED, Some("codex"), &[]);
    deck.latched(&codex, MEASURED);
    deck.idle(&codex);
    let mut user = common::AttachInput::attach(&deck.daemon.attach_socket, &codex.pane.agent);
    let foreign = format!("(zzzzzz){}", fixed_line("m-crafted0-0000000000000000"));
    user.write(&foreign);
    assert!(common::wait_until(WAIT, || codex.typed() == foreign));
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    unchanged(&codex.pane, MEASURED_SETTLE + Duration::from_secs(3));
    assert_eq!(
        codex.typed(),
        foreign,
        "nothing added to a line it did not type"
    );
    state(&deck.daemon, &codex.pane, &id, "queued");

    // Q35-21 (Q128b rulings (ii) and (iv)): the cleared box is one no check
    // can read on this stand-in, so it holds with its reason and the
    // prompt route delivers. Since the Codex activation a launched Codex is
    // installed, and its permission waits for a native Codex below the
    // pane, which this Python stand-in never shows: `cannot_check`
    // (`cannot_type` before, when the launcher class was not rolled out).
    user.write("\x15");
    let cleared = format!("{foreign}\x15");
    assert!(common::wait_until(WAIT, || codex.typed() == cleared));
    assert!(
        common::wait_until(WAIT, || deck.record(&codex)["inbox"]["wake_hold"]
            == "cannot_check"),
        "{}",
        deck.record(&codex)
    );
    unchanged(&codex.pane, Duration::from_millis(600));
    assert_eq!(codex.typed(), cleared, "nothing typed into the cleared box");
    state(&deck.daemon, &codex.pane, &id, "queued");
    user.write("user-prompt\r");
    state(&deck.daemon, &codex.pane, &id, "acknowledged");
    assert!(
        codex.rung(&id).is_none(),
        "the prompt route, not a ring: {:?}",
        codex.typed()
    );
}

/// Scenario: Start the scripted Codex screen with no agent type, under a command the deck does not recognise, drawing measured release 0.164.0's header; its own hooks then report it as Codex and it redraws. The deck takes the type from its hooks and the release from its header, and rings it: an absent spawn type is no reason to hold it.
#[spec("inbox/codex/027")]
#[test]
fn codex_027_a_pane_its_hooks_call_codex_is_rung() {
    let deck = Deck::new();
    let codex = deck.codex("codex-027-untyped", MEASURED, None, &[]);
    deck.idle(&codex);
    codex.set(".redraw", "");
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    let line = delivered(&deck, &codex, &id);
    assert_eq!(codex.typed(), typed_ring(&line));
    assert_eq!(head(&codex.inputs()[0].1), head(&line));
}

/// Scenario: On measured Codex 0.164.0, an unrecognised screen gets no byte, and a later swallowed Enter leaves the task queued with no submit evidence. A fresh generation with a transcript row reading "Update now" still delivers its task because that row is not a dialog.
#[spec("inbox/codex/027")]
#[test]
fn codex_027_unrecognised_screen_and_missing_submit_evidence_stay_safe() {
    let deck = Deck::new();
    let codex = deck.codex(
        "codex-027-measured-generic",
        MEASURED,
        Some("codex"),
        &[(".hidden", "")],
    );
    deck.latched(&codex, MEASURED);
    deck.idle(&codex);
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    unchanged(&codex.pane, MEASURED_SETTLE + Duration::from_secs(2));
    assert!(bytes(&codex.pane).is_empty(), "{:?}", codex.typed());

    codex.set(".swallow", "");
    codex.clear(".hidden");
    assert!(
        common::wait_until(RING_WAIT, || deck
            .lines(&codex.pane.agent, "doorbell attempt ended")
            .iter()
            .any(|l| l.contains("NoSubmitEvidence"))),
        "the Enter gets no submit evidence: {}",
        deck.log()
    );
    state(&deck.daemon, &codex.pane, &id, "queued");

    // A fresh generation, a transcript row reading "Update now".
    deck.stop(codex);
    let next = deck.codex(
        "codex-027-measured-generic",
        MEASURED,
        Some("codex"),
        &[(".extra", "Update now")],
    );
    deck.latched(&next, MEASURED);
    deck.idle(&next);
    let id = enqueue(&deck.daemon, &next.pane, "AFTER-UPDATE-NOW-027");
    delivered(&deck, &next, &id);
}

// ---------------------------------------------------------------------------
// Q28 (`inbox/codex/028`): a Codex rung before its first prompt. No case here
// runs a hook by hand before the ring: a real Codex's first hook comes with
// its first prompt, which is what the doorbell types.
// ---------------------------------------------------------------------------

impl Codex {
    /// Whether any hook of the generation's own has run yet.
    fn hooked(&self) -> bool {
        self.base.with_extension("hooks").exists()
    }

    /// The hook events the generation ran, in order.
    fn hook_events(&self) -> Vec<String> {
        std::fs::read_to_string(self.base.with_extension("hooks"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .map(|v| v["event"].as_str().unwrap_or_default().to_string())
            .collect()
    }
}

/// No byte reaches `codex` for `long`, and `id` is still queued.
fn held(deck: &Deck, codex: &Codex, id: &str, long: Duration, why: &str) {
    unchanged(&codex.pane, long);
    assert!(
        bytes(&codex.pane).is_empty(),
        "{why}: {:?}\n{}",
        codex.typed(),
        deck.log()
    );
    state(&deck.daemon, &codex.pane, id, "queued");
}

/// The card's hold for `codex` becomes `hold`.
fn holds(deck: &Deck, codex: &Codex, hold: &str) {
    assert!(
        common::wait_until(WAIT, || deck.record(codex)["inbox"]["wake_hold"] == hold),
        "the card holds as {hold}: {}",
        deck.record(codex)
    );
}

/// Scenario: Start the scripted Codex screen behind the real wrapper, which cannot get the deck's hooks trusted, so none runs, and queue a task. The deck types its notice and one Enter, which asks the agent to fetch the task itself; this one doesn't, so the task waits, and the card says to ask the agent to fetch it and to reinstall the integration.
#[spec("inbox/codex/028")]
#[test]
fn codex_028_a_codex_without_trusted_hooks_says_how_to_get_its_message() {
    let deck = Deck::with(&[("CODEX_HOOK_LIST_RESPONSE", "{}")]);
    let codex = deck.codex(
        "codex-028-untrusted",
        MEASURED,
        Some("codex"),
        &[(".nohook", "")],
    );
    deck.latched(&codex, MEASURED);
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    // Its settling time, the notice and the stall window come first.
    assert!(
        common::wait_until(3 * WAIT, || deck.record(&codex)["inbox"]["wake_hold"]
            == "needs_fetch"),
        "{}\n{}",
        deck.record(&codex),
        deck.log()
    );
    state(&deck.daemon, &codex.pane, &id, "queued");
    let line = codex.rung(&id).expect("the notice went in");
    assert!(
        codex.typed().starts_with(&typed_ring(&line)),
        "{:?}",
        codex.typed()
    );
}

/// Scenario: Start the scripted Codex screen drawing measured release 0.164.0 behind the real wrapper and queue a task, running no hook by hand: like a real Codex worker the deck has just started, it reports nothing until its first prompt. After its settle window the deck types the token head, the rest of the line and one Enter on the generation's own proof, assuming no hook route; the Enter brings the generation's first own hook, whose prompt hook hands the task over, and it is acknowledged.
#[spec("inbox/codex/028")]
#[test]
fn codex_028_a_fresh_codex_is_rung_before_its_first_prompt() {
    let deck = Deck::new();
    let codex = deck.codex("codex-028-fresh", MEASURED, Some("codex"), &[]);
    deck.latched(&codex, MEASURED);
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    let line = delivered(&deck, &codex, &id);
    assert_eq!(codex.typed(), typed_ring(&line));
    let inputs = codex.inputs();
    assert_eq!(inputs[0].1, head(&line), "{inputs:?}");
    assert!(
        inputs[0].0 >= deck.anchor(&codex) + MEASURED_SETTLE.as_nanos() as u64,
        "no byte before the settle window"
    );
    let attempts = deck.lines(&codex.pane.agent, "doorbell attempt");
    assert!(
        attempts
            .iter()
            .any(|l| l.contains("hook_route=false") && l.contains("staged=true")),
        "rung with no hook route assumed: {attempts:?}"
    );
    // The fake Codex appends a hook's record only once its `deck hook`
    // subprocess has returned, and the daemon acknowledges the message while
    // handling that hook: an acknowledged message does not yet mean a record.
    assert!(
        common::wait_until(WAIT, || !codex.hook_events().is_empty()),
        "no hook record arrived after the acknowledgement"
    );
    assert_eq!(
        codex.hook_events().first().map(String::as_str),
        Some("UserPromptSubmit"),
        "its first own hook is the one the ring's Enter brought"
    );
}

/// Scenario: Start the scripted Codex screen as a Codex the deck has just started, on a machine so loaded that it draws what it is sent 2.5 seconds later, and queue its first task. The deck waits for the token head to show, types the rest once, waits again, and presses Enter once; the task arrives and is acknowledged, with nothing typed twice.
#[spec("inbox/codex/028")]
#[test]
fn codex_028_a_fresh_codex_that_draws_late_gets_its_first_task() {
    let deck = Deck::new();
    let codex = deck.codex(
        "codex-028-late",
        MEASURED,
        Some("codex"),
        &[(".late", "2.5")],
    );
    deck.latched(&codex, MEASURED);
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    let line = delivered(&deck, &codex, &id);
    assert_eq!(codex.typed(), typed_ring(&line));
    let inputs = codex.inputs();
    assert_eq!(inputs[0].1, head(&line), "{inputs:?}");
    assert!(
        inputs[1].0 >= inputs[0].0 + 2_500_000_000,
        "the rest waits for the head's late echo: {inputs:?}"
    );
}

/// Scenario: Start the scripted Codex screen so slow that it draws what it is sent 12 seconds later, queue a task, and type a key into the pane while the deck waits for its token head to show. The deck deletes the head it typed before the key goes in, so once Codex catches up its box holds the key alone; no Enter is pressed.
#[spec("inbox/codex/028")]
#[test]
fn codex_028_a_ring_that_fails_midway_leaves_the_box_as_it_was() {
    let deck = Deck::new();
    let codex = deck.codex(
        "codex-028-midway",
        MEASURED,
        Some("codex"),
        &[(".late", "12")],
    );
    deck.latched(&codex, MEASURED);
    let mut user = common::AttachInput::attach(&deck.daemon.attach_socket, &codex.pane.agent);
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    assert!(
        common::wait_until(RING_WAIT, || codex.typed().len() == 8),
        "the head is typed: {:?}\n{}",
        codex.typed(),
        deck.log()
    );
    user.write("k");
    // The screen reads what came meanwhile only once its 12 seconds are over.
    assert!(
        common::wait_until(RING_WAIT, || codex.typed().ends_with('k')),
        "{:?}",
        codex.typed()
    );
    let typed = codex.typed();
    assert_eq!(typed[8..], format!("{}k", "\u{7f}".repeat(8)), "{typed:?}");
    state(&deck.daemon, &codex.pane, &id, "queued");
}

/// Scenario: Start the scripted Codex screen on a machine so loaded that, sent the token head of the deck's line, it stops part-way through a redraw for 10 seconds, longer than the deck's ring goes on, and queue its first task. Once Codex draws its box again, with the head in it, the deck deletes the head and rings again: the task arrives and is acknowledged from a line that stood alone in the box, and one Enter was pressed.
#[spec("inbox/codex/028")]
#[test]
fn codex_028_a_head_left_by_a_ring_that_gave_up_is_removed_and_the_task_arrives() {
    let deck = Deck::with(&[("DOT_AGENT_DECK_DOORBELL_SCHEDULE_MS", "500")]);
    let codex = deck.codex(
        "codex-028-stalled",
        MEASURED,
        Some("codex"),
        &[(".stall_on_head", "10")],
    );
    deck.latched(&codex, MEASURED);
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    assert!(
        common::wait_until(RING_WAIT, || deck
            .lines(&codex.pane.agent, "doorbell attempt ended")
            .iter()
            .any(|l| l.contains("Unresolved"))),
        "the first ring gives up: {:?}\n{}",
        codex.typed(),
        deck.log()
    );
    let left = codex.typed();
    assert_eq!(left.len(), 8, "only the head was typed: {left:?}");
    let line = delivered(&deck, &codex, &id);
    assert_ne!(head(&line), left, "a second ring");
    assert_eq!(
        codex.typed(),
        format!("{left}{}{}", "\u{7f}".repeat(8), typed_ring(&line)),
        "the head, its deletes, and one whole line with its Enter"
    );
}

/// Scenario: Start the scripted Codex screen so loaded that it draws what it is sent, and acts on an Enter, 2.5 seconds later, and queue its first task. The task still arrives and is acknowledged from one submitted line, and no second ring is typed.
#[spec("inbox/codex/028")]
#[test]
fn codex_028_a_fresh_codex_that_submits_late_gets_its_first_task_once() {
    let deck = Deck::new();
    let codex = deck.codex(
        "codex-028-late-enter",
        MEASURED,
        Some("codex"),
        &[(".late", "2.5"), (".late_enter", "")],
    );
    deck.latched(&codex, MEASURED);
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    let line = delivered(&deck, &codex, &id);
    assert!(
        common::wait_until(WAIT, || !deck
            .lines(&codex.pane.agent, "doorbell attempt ended")
            .is_empty()),
        "the ring ends\n{}",
        deck.log()
    );
    let typed = codex.typed();
    assert_eq!(typed, typed_ring(&line), "one line and one Enter");
}

/// Scenario: Start the scripted Codex screen behind the real wrapper drawing a pre-release header, `OpenAI Codex (v0.172.0-alpha.2)`, as a Codex alpha build does, and queue a task with no hook run by hand. The deck latches the whole pre-release version from the header, logs no `unknown_release` once it has, and types the token-led line and one Enter into the box after the settle window, the same as for a release; the prompt hook hands the task over (issue #2128).
#[spec("inbox/codex/028")]
#[test]
fn codex_028_a_fresh_pre_release_codex_is_rung_before_its_first_prompt() {
    const PRE_RELEASE: &str = "0.172.0-alpha.2";
    let deck = Deck::new();
    let codex = deck.codex("codex-028-pre-release", PRE_RELEASE, Some("codex"), &[]);
    deck.latched(&codex, PRE_RELEASE);
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    let line = delivered(&deck, &codex, &id);
    assert_eq!(codex.typed(), typed_ring(&line));
    let inputs = codex.inputs();
    assert_eq!(inputs[0].1, head(&line), "{inputs:?}");
    assert!(
        inputs[0].0 >= deck.anchor(&codex) + MEASURED_SETTLE.as_nanos() as u64,
        "no byte before the settle window"
    );
    let latch = format!("release={PRE_RELEASE}");
    let after_latch: Vec<String> = deck
        .lines(&codex.pane.agent, "")
        .into_iter()
        .skip_while(|l| !(l.contains("pane release") && l.contains(&latch)))
        .skip(1)
        .collect();
    assert!(
        !after_latch.iter().any(|l| l.contains("unknown_release")),
        "no unknown_release once {PRE_RELEASE} latched: {}",
        deck.log()
    );
    assert!(
        deck.lines(&codex.pane.agent, "doorbell attempt")
            .iter()
            .any(|l| l.contains(&format!("release=\"{PRE_RELEASE}\""))),
        "the attempt names the pre-release: {}",
        deck.log()
    );
}

/// Scenario: A measured Codex 0.164.0 generation reports its own SessionStart and Stop, holds a task of its own behind a screen that is not its composer, and is stopped. A replacement starts in the same pane, also showing no composer yet, and a shell-idle report carrying the predecessor's session arrives for it; a task is queued for it. Nothing reaches the replacement through its settle window and beyond: neither the predecessor's Idle nor that report is its readiness. Once its own composer is drawn it is rung on its own proof, with no hook of its own, and only its own task is delivered.
#[spec("inbox/codex/028")]
#[test]
fn codex_028_a_predecessors_idle_never_readies_its_replacement() {
    let deck = Deck::new();
    let old = deck.codex(
        "codex-028-respawn",
        MEASURED,
        Some("codex"),
        &[(".hidden", "")],
    );
    deck.latched(&old, MEASURED);
    deck.idle(&old);
    let old_id = enqueue(&deck.daemon, &old.pane, "PREDECESSOR-TASK-028");
    held(&deck, &old, &old_id, Duration::from_secs(2), "no composer");
    let old_session = format!("{}-session", old.pane.agent);
    deck.stop(old);

    let new = deck.codex(
        "codex-028-respawn",
        MEASURED,
        Some("codex"),
        &[(".hidden", "")],
    );
    deck.latched(&new, MEASURED);
    let event = json!({"session_id":old_session,
        "pane_id":new.pane.id,"agent_id":new.pane.agent,"token":new.pane.token,
        "agent_type":"none","event_type":"shell_idle",
        "timestamp":chrono::Utc::now(),"metadata":{}});
    let mut socket = connect(&deck.daemon, &event).into_inner();
    socket.shutdown(std::net::Shutdown::Write).unwrap();
    std::io::Read::read_to_end(&mut socket, &mut Vec::new()).unwrap();
    let id = enqueue(&deck.daemon, &new.pane, BODY);
    held(
        &deck,
        &new,
        &id,
        MEASURED_SETTLE + Duration::from_secs(3),
        "the replacement has shown no composer of its own",
    );
    assert!(!new.hooked(), "no hook of its own ran");

    new.clear(".hidden");
    let line = delivered(&deck, &new, &id);
    assert_eq!(new.typed(), typed_ring(&line));
    assert!(
        !new.typed().contains(&old_id),
        "the predecessor's task rang"
    );
}

/// Scenario: A fresh measured Codex 0.164.0 that has run no hook draws its header and composer, then raises one of its post-ready dialogs (update, folder trust, hooks review) before a task is queued. After its settle window the deck types nothing, neither into the dialog nor anywhere else, and logs the dialog as why. Once the dialog is answered and closes, with no prompt typed, the empty composer is rung and the task delivered.
#[spec("inbox/codex/028")]
#[test]
fn codex_028_a_fresh_codex_behind_a_dialog_gets_no_byte_until_it_closes() {
    for dialog in ["update", "trust", "hooks"] {
        let deck = Deck::new();
        let codex = deck.codex(&format!("codex-028-{dialog}"), MEASURED, Some("codex"), &[]);
        deck.latched(&codex, MEASURED);
        // Codex raises these after its composer is drawn (M2).
        codex.set(".dialog", dialog);
        let title = match dialog {
            "update" => "Update available!",
            "trust" => "Folder access",
            _ => "Hooks need review",
        };
        assert!(
            common::wait_until(WAIT, || screen(&deck.daemon, &codex.pane).contains(title)),
            "{dialog}: the dialog is up"
        );
        let id = enqueue(&deck.daemon, &codex.pane, BODY);
        let why = format!("Dialog(\"{dialog}\")");
        assert!(
            common::wait_until(RING_WAIT, || !deck
                .lines(&codex.pane.agent, &why)
                .is_empty()),
            "{dialog}: admission refuses the dialog: {}",
            deck.log()
        );
        held(&deck, &codex, &id, Duration::from_millis(1500), dialog);
        assert!(codex.dialog_bytes().is_empty(), "{dialog}");

        codex.clear(".dialog");
        let line = delivered(&deck, &codex, &id);
        assert_eq!(codex.typed(), typed_ring(&line), "{dialog}");
    }
}

/// Scenario: A Codex screen that draws no start-up header, as a resumed session's screen does not, shows its empty composer behind the real wrapper, with an earlier prompt in its transcript, and a task is queued. With no release read from its own header, the deck types nothing, logs `unknown_release` as why, and the card shows that it cannot type.
#[spec("inbox/codex/028")]
#[test]
fn codex_028_a_codex_without_its_header_gets_no_byte() {
    let deck = Deck::new();
    let codex = deck.codex(
        "codex-028-resume",
        MEASURED,
        Some("codex"),
        &[(".noheader", ""), (".extra", "an earlier prompt")],
    );
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    assert!(
        common::wait_until(WAIT, || deck
            .lines(&codex.pane.agent, "doorbell off")
            .iter()
            .any(|l| l.contains("unknown_release"))),
        "held as unknown_release: {}",
        deck.log()
    );
    held(
        &deck,
        &codex,
        &id,
        MEASURED_SETTLE + Duration::from_secs(3),
        "no header",
    );
    holds(&deck, &codex, "cannot_type");
    assert!(deck.lines(&codex.pane.agent, "pane release").is_empty());
}

/// Scenario: A launcher prints its own line in the pane and then runs the scripted Codex screen, as `devbox run` does: the fresh generation is still rung on its own measured proof once that screen is up. A second pane's launcher prints a line laid out like Codex 0.164.0's header, so the deck reads a release off it, puts its terminal in raw mode and then only records what it is sent, drawing no composer: it gets no byte, and its card says it waits for a prompt.
#[spec("inbox/codex/028")]
#[test]
fn codex_028_launcher_output_is_no_readiness() {
    let deck = Deck::new();
    let codex = deck.codex_with(
        "codex-028-launcher",
        MEASURED,
        Some("codex"),
        &[],
        (40, 140),
        "printf 'Info: Running script \"codex-big\" on /work\\r\\n'; ",
    );
    deck.latched(&codex, MEASURED);
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    let line = delivered(&deck, &codex, &id);
    assert_eq!(codex.typed(), typed_ring(&line));

    let base = deck.daemon.home.join("codex-028-launcher-only");
    let capture = base.with_extension("bytes");
    let command = common::capability_export_command(&format!(
        "stty raw -echo; printf '\\r\\n     OpenAI Codex (v{MEASURED})\\r\\n'; exec cat > '{}'",
        capture.display()
    ));
    let reply = attach(
        &deck.daemon,
        json!({"op":"start-agent","command":command,"agent_type":"codex",
        "cwd":deck.daemon.home,"rows":40,"cols":140,
        "env":[["DOT_AGENT_DECK_PANE_ID","codex-028-launcher-only"],
            ["CODEX_HOME",deck.daemon.home.join(".codex")],["PATH",path()]],
        "display_name":"codex-028-launcher-only"}),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    let agent = reply["id"].as_str().unwrap().to_string();
    let token = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(common::recorded_hook_capability(&deck.daemon.home, &agent))
        .expect("the pane's capability");
    let launcher = Codex {
        pane: Pane {
            id: "codex-028-launcher-only".into(),
            agent,
            token,
            pid: 0,
            capture,
            attach_socket: deck.daemon.attach_socket.clone(),
        },
        base,
    };
    deck.latched(&launcher, MEASURED);
    let id = enqueue(&deck.daemon, &launcher.pane, BODY);
    held(
        &deck,
        &launcher,
        &id,
        MEASURED_SETTLE + Duration::from_secs(3),
        "a header with no composer",
    );
    holds(&deck, &launcher, "awaiting_prompt");
}

/// Scenario: A fresh measured Codex 0.164.0 starts at 24 × 80, where Codex draws no logo before its first prompt, so its start-up frame carries no width witness. Its pane has only ever had one width, so the deck reads that frame as Clean on agreement (issue #2262) rather than holding it until a prompt: a queued task gets no byte before the settle window, then the token head, the rest of the line and one Enter, and Codex's prompt hook hands the task over.
#[spec("inbox/codex/028")]
#[test]
fn codex_028_a_small_fresh_codex_without_a_width_witness_is_rung() {
    let deck = Deck::new();
    let codex = deck.codex_with(
        "codex-028-small",
        MEASURED,
        Some("codex"),
        &[],
        (24, 80),
        "",
    );
    deck.latched(&codex, MEASURED);
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    let line = delivered(&deck, &codex, &id);
    assert_eq!(codex.typed(), typed_ring(&line));
    let inputs = codex.inputs();
    assert_eq!(inputs[0].1, head(&line), "{inputs:?}");
    assert!(
        inputs[0].0 >= deck.anchor(&codex) + MEASURED_SETTLE.as_nanos() as u64,
        "no byte before the settle window"
    );
}

/// How a pane's command starts Codex, issue #2995.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Launch {
    /// `codex`: its hooks decide the card's status.
    Plain,
    /// `cd <dir> && codex`: the wrapper also reads the status from the
    /// screen's output, the echo of the deck's own line included.
    Cd,
    /// `codex -C <dir>`: the same.
    Dir,
}

impl Launch {
    /// A fresh stand-in started this way, `before` written beside it first,
    /// its header latched and a task queued for it.
    fn start(self, deck: &Deck, name: &str, before: &[(&str, &str)]) -> (Codex, String) {
        let codex = self.start_as(deck, name, before, None);
        let id = enqueue(&deck.daemon, &codex.pane, BODY);
        (codex, id)
    }

    /// [`Self::start`] as a dispatcher and with no task queued, for a message
    /// the user sends it.
    fn dispatcher(self, deck: &Deck, name: &str, before: &[(&str, &str)]) -> Codex {
        self.start_as(deck, name, before, Some("dispatcher"))
    }

    fn start_as(
        self,
        deck: &Deck,
        name: &str,
        before: &[(&str, &str)],
        kind: Option<&str>,
    ) -> Codex {
        let work = deck.daemon.home.join(format!("work-{name}"));
        std::fs::create_dir(&work).unwrap();
        let base = deck.daemon.home.join(name);
        for (suffix, text) in before {
            std::fs::write(format!("{}{suffix}", base.display()), text).unwrap();
        }
        let (launcher, flags) = match self {
            Launch::Plain => (String::new(), String::new()),
            Launch::Cd => (format!("cd '{}' && ", work.display()), String::new()),
            Launch::Dir => (String::new(), format!("-C '{}' ", work.display())),
        };
        let codex = deck.codex_as(name, MEASURED, &launcher, &deck.daemon.home, &flags, kind);
        deck.latched(&codex, MEASURED);
        codex
    }
}

/// The log line that ends `codex`'s first ring, once it is there.
fn first_ring_ended(deck: &Deck, codex: &Codex) -> String {
    let ended = || {
        deck.lines(&codex.pane.agent, "doorbell attempt ended")
            .into_iter()
            .find(|l| l.contains("attempt=1"))
    };
    assert!(
        common::wait_until(RING_WAIT, || ended().is_some()),
        "the first ring ends: {:?}\n{}",
        codex.typed(),
        deck.log()
    );
    ended().unwrap()
}

/// `codex`'s first ring submitted the line for `id`: exactly the ring's bytes
/// reached the pane, and it took one turn.
fn rung_at_first_ring(deck: &Deck, codex: &Codex, id: &str, what: &str) {
    let ended = first_ring_ended(deck, codex);
    let moved = deck.lines(&codex.pane.agent, "admission moved");
    assert!(
        ended.contains("outcome=Submitted"),
        "{what}: the deck's first ring was not submitted.\nended: {ended}\nadmission: {moved:#?}\ntyped: {:?}",
        codex.typed()
    );
    let line = codex.rung(id).expect("the ring's line was submitted");
    assert!(is_ring_line(&line, id), "{what}: {line}");
    unchanged(&codex.pane, Duration::from_millis(1500));
    assert_eq!(codex.typed(), typed_ring(&line), "{what}");
    assert_eq!(turns(&codex.pane).len(), 1, "{what}");
}

/// Scenario: Start a fresh Codex stand-in with `cd <dir> && codex` and queue a task. The deck's first ring types its line and one Enter, the line is submitted once as one exact line, and the task is delivered (issue #2995).
#[spec("inbox/codex/028")]
#[test]
fn codex_028_a_codex_started_with_cd_is_rung_at_the_first_ring() {
    let deck = Deck::new();
    let (codex, id) = Launch::Cd.start(&deck, "codex-028-cd", &[]);
    rung_at_first_ring(&deck, &codex, &id, "cd <dir> && codex");
    state(&deck.daemon, &codex.pane, &id, "acknowledged");
}

/// Scenario: Start a fresh Codex stand-in with `codex -C <dir>` and queue a task. The deck's first ring types its line and one Enter, the line is submitted once as one exact line, and the task is delivered (issue #2995).
#[spec("inbox/codex/028")]
#[test]
fn codex_028_a_codex_started_with_dash_c_is_rung_at_the_first_ring() {
    let deck = Deck::new();
    let (codex, id) = Launch::Dir.start(&deck, "codex-028-dir", &[]);
    rung_at_first_ring(&deck, &codex, &id, "codex -C <dir>");
    state(&deck.daemon, &codex.pane, &id, "acknowledged");
}

/// Scenario: Start a fresh Codex stand-in whose session does not exist yet: it draws its empty box, keeps the deck's Enter and says so in its footer, and any edit drops that Enter. Its session comes 6 seconds after the Enter. The deck deletes nothing meanwhile, so Codex submits the line by itself, once, and the task arrives.
#[spec("inbox/codex/028")]
#[test]
fn codex_028_an_enter_a_starting_codex_keeps_is_left_to_it() {
    let deck = Deck::new();
    let (codex, id) = Launch::Plain.start(&deck, "codex-028-starting", &[(".starting", "")]);
    assert!(
        common::wait_until(RING_WAIT, || screen(&deck.daemon, &codex.pane)
            .contains("Waiting for startup")),
        "set-up: Codex keeps the deck's Enter: {:?}",
        codex.typed()
    );
    unchanged(&codex.pane, Duration::from_secs(6));
    codex.clear(".starting");
    rung_at_first_ring(&deck, &codex, &id, "an Enter kept while starting");
    state(&deck.daemon, &codex.pane, &id, "acknowledged");
}

/// Scenario: Start a fresh Codex stand-in with `cd <dir> && codex` whose hooks are switched off, and have a turn start in it as the deck's token head lands: a `Working` row redraws above its composer, and no hook reports it. The composer still shows exactly the deck's line, so the deck presses Enter once and sends nothing else, no Esc and no delete, that could stop the turn.
#[spec("inbox/codex/028")]
#[test]
fn codex_028_a_turn_only_output_shows_gets_the_line_and_one_enter() {
    let deck = Deck::new();
    let (codex, id) = Launch::Cd.start(
        &deck,
        "codex-028-turn",
        &[(".turn_on_head", ""), (".nohook", "")],
    );
    rung_at_first_ring(&deck, &codex, &id, "a turn on the head");
    assert!(
        screen(&deck.daemon, &codex.pane).contains("esc to interrupt"),
        "set-up: the turn runs"
    );
    assert!(!codex.hooked(), "set-up: no hook ran");
}

/// Scenario: Start fresh Codex stand-ins, one with plain `codex` and the others with `cd <dir> && codex`, and have each run one of Codex's hooks (a tool call or a permission request) after the deck's first byte and before its Enter: as the token head lands, or once the whole line has been read, when the head's own drawing has already been reported as activity. The deck sends no Enter, takes its line back, and the task stays queued. A stand-in started with `cd` that opens a dialog on the head gets no byte after the head.
#[spec("inbox/codex/028")]
#[test]
fn codex_028_a_hook_or_a_dialog_after_the_first_byte_still_stops_the_ring() {
    let deck = Deck::new();
    let (dialog, dialog_id) =
        Launch::Cd.start(&deck, "codex-028-stop-dialog", &[(".dialog_on_head", "")]);
    let mut cases = vec![
        (Launch::Plain, ".hook_on_head", "PreToolUse"),
        (Launch::Plain, ".hook_on_rest", "PermissionRequest"),
        (Launch::Cd, ".hook_on_head", "PreToolUse"),
        (Launch::Cd, ".hook_on_head", "PermissionRequest"),
        (Launch::Cd, ".hook_on_rest", "PreToolUse"),
        (Launch::Cd, ".hook_on_rest", "PermissionRequest"),
    ];
    // The stand-in draws nothing while its hook runs. On a loaded machine that
    // can outlast the deck's 1.5 s wait for its echo, which takes the line back
    // too and says nothing about the hook: such a case runs again.
    for round in 0..3 {
        let started: Vec<_> = std::mem::take(&mut cases)
            .into_iter()
            .enumerate()
            .map(|(n, case)| {
                let name = format!("codex-028-stop-{round}-{n}");
                let (codex, id) = case.0.start(&deck, &name, &[(case.1, case.2)]);
                (case, codex, id)
            })
            .collect();
        for (case, codex, id) in started {
            let what = format!("{case:?}");
            let ended = first_ring_ended(&deck, &codex);
            assert!(ended.contains("outcome=Withdrawn"), "{what}: {ended}");
            assert!(
                !codex.typed().contains('\r'),
                "{what}: no Enter: {:?}",
                codex.typed()
            );
            state(&deck.daemon, &codex.pane, &id, "queued");
            let moved = !deck.lines(&codex.pane.agent, "admission moved").is_empty();
            if !moved || codex.hook_events() != [case.2] {
                eprintln!("{what}: run again, the hook did not stop round {round}: {ended}");
                cases.push(case);
            }
        }
        if cases.is_empty() {
            break;
        }
    }
    assert!(
        cases.is_empty(),
        "the hook never stopped the ring: {cases:?}\n{}",
        deck.log()
    );

    let ended = first_ring_ended(&deck, &dialog);
    assert!(ended.contains("DialogAfterTyping"), "{ended}");
    unchanged(&dialog.pane, Duration::from_millis(1500));
    assert_eq!(
        dialog.typed().len(),
        8,
        "the head alone: {:?}",
        dialog.typed()
    );
    assert!(dialog.dialog_bytes().is_empty());
    state(&deck.daemon, &dialog.pane, &dialog_id, "queued");
}

/// Send `text` to the dispatcher `codex` as the user's own message, as the
/// desktop's Brief tab does.
fn send_message(deck: &Deck, codex: &Codex, text: &str, request: &str) {
    let reply = attach(
        &deck.daemon,
        json!({"op":"typed-press","request_id":request,"press":{
            "kind":"fleet_message","dispatcher_pane_id":codex.pane.id,
            "expected_agent_id":codex.pane.agent,"text":text}}),
    );
    assert_eq!(reply["typed_press"]["outcome"], "accepted", "{reply}");
    assert_eq!(reply["typed_press"]["route"], "typed", "{reply}");
}

/// The lines `codex` submitted, in order.
fn submitted(codex: &Codex) -> Vec<String> {
    turns(&codex.pane)
        .iter()
        .map(|t| t["line"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// How `codex`'s first typed press ended, once it has.
fn first_press_ended(deck: &Deck, codex: &Codex) -> String {
    let ended = || {
        deck.lines(&codex.pane.agent, "typed press ended")
            .into_iter()
            .next()
    };
    assert!(
        common::wait_until(RING_WAIT, || ended().is_some()),
        "the first press ends: {:?}\n{}",
        codex.typed(),
        deck.log()
    );
    let ended = ended().unwrap();
    let outcome = ended.split("outcome=").nth(1).unwrap_or_default();
    outcome.split(' ').next().unwrap_or_default().to_string()
}

/// Scenario: Start idle dispatcher Codex stand-ins with `codex`, `cd <dir> && codex` and `codex -C <dir>` and send each a message: one line, several lines with a blank one, a line longer than the row, and one Codex shows only as `[Pasted Content N chars]`. Each message is typed as one paste and one Enter and becomes one exact turn, whichever way its Codex was started.
#[spec("fleet-view/typed/034")]
#[test]
fn typed_034_a_message_reaches_a_codex_however_it_was_started() {
    let deck = Deck::new();
    let texts = [
        "Merge PR 1".to_string(),
        "Merge PR 1\nthen report\n\n  1. what merged\n  2. what is left".to_string(),
        "Look at src/agent_pty_doorbell.rs and the follow-up, then say what is left to do. "
            .repeat(4)
            .trim_end()
            .to_string(),
        "A long message about the queue. "
            .repeat(40)
            .trim_end()
            .to_string(),
    ];
    assert!(texts[2].len() > 140 && texts[3].len() > 1000, "set-up");
    let mut started = Vec::new();
    for (l, launch) in [Launch::Plain, Launch::Cd, Launch::Dir]
        .into_iter()
        .enumerate()
    {
        for (t, text) in texts.iter().enumerate() {
            let name = format!("codex-typed-{l}-{t}");
            let codex = launch.dispatcher(&deck, &name, &[]);
            send_message(&deck, &codex, text, &name);
            started.push((launch, text, codex));
        }
    }
    let read: Vec<_> = started
        .iter()
        .map(|(launch, _, codex)| {
            let outcome = first_press_ended(&deck, codex);
            unchanged(&codex.pane, Duration::from_millis(1500));
            (*launch, outcome, codex.typed(), submitted(codex))
        })
        .collect();
    let want: Vec<_> = started
        .iter()
        .map(|(launch, text, _)| {
            (
                *launch,
                "Submitted".to_string(),
                format!("\x1b[200~{text}\x1b[201~\r"),
                vec![text.to_string()],
            )
        })
        .collect();
    assert_eq!(read, want, "\n{}", deck.log());
}

/// Scenario: Start idle dispatcher Codex stand-ins with `cd <dir> && codex`, send each a message, and have each run one of Codex's hooks (a tool call, a prompt or a permission request), open a dialog, or show something other than the message in its box once it has read the paste. The deck sends no Enter, so the message starts no turn and answers no dialog.
#[spec("fleet-view/typed/034")]
#[test]
fn typed_034_a_hook_a_dialog_or_another_text_after_the_paste_stops_the_message() {
    let deck = Deck::new();
    // The stand-in acts on a text shaped as a ring's token head.
    let long = "A long message about the queue. ".repeat(40);
    let cases = [
        (".hook_on_rest", "PreToolUse", "(abcdef) Merge PR 1"),
        (".hook_on_rest", "UserPromptSubmit", "(abcdef) Merge PR 1"),
        (".hook_on_rest", "PermissionRequest", "(abcdef) Merge PR 1"),
        (".dialog_on_head", "", "(abcdef)"),
        (".paste_adds", " and PR 2", "Merge PR 1"),
        (".paste_adds", "\n\nand PR 2", "Merge PR 1"),
        (".paste_adds", "!", long.trim_end()),
    ];
    let started: Vec<_> = cases
        .into_iter()
        .enumerate()
        .map(|(n, case)| {
            let name = format!("codex-typed-stop-{n}");
            let codex = Launch::Cd.dispatcher(&deck, &name, &[(case.0, case.1)]);
            send_message(&deck, &codex, case.2, &name);
            (case, codex)
        })
        .collect();
    for (case, codex) in started {
        assert_eq!(
            first_press_ended(&deck, &codex),
            "LeftInInput",
            "{case:?}\n{}",
            deck.log()
        );
        unchanged(&codex.pane, Duration::from_millis(1500));
        assert_eq!(
            codex.typed(),
            format!("\x1b[200~{}\x1b[201~", case.2),
            "{case:?}: the paste alone, no Enter"
        );
        assert!(turns(&codex.pane).is_empty(), "{case:?}");
        match case.0 {
            ".dialog_on_head" => {
                assert!(codex.file(".dialog").exists(), "set-up: the dialog opened");
                assert!(codex.dialog_bytes().is_empty(), "nothing into the dialog");
            }
            ".hook_on_rest" => assert_eq!(codex.hook_events(), [case.1], "set-up: the hook ran"),
            _ => assert!(!codex.file(".paste_adds").exists(), "set-up: added"),
        }
    }
}

/// Scenario: Type an unsent draft into a dispatcher Codex stand-in started with `cd <dir> && codex`, then send it a message: nothing is typed and the draft stays as it was. In a second one, send first and type `No, wait` and Enter as soon as the message's paste is in: the message and the person's own words arrive as two turns, never one.
#[spec("fleet-view/typed/034")]
#[test]
fn typed_034_a_message_never_joins_the_persons_own_text() {
    let deck = Deck::new();
    let drafted = Launch::Cd.dispatcher(&deck, "codex-typed-draft", &[]);
    let mut user = common::AttachInput::attach(&deck.daemon.attach_socket, &drafted.pane.agent);
    user.write("my own draft");
    assert!(common::wait_until(WAIT, || drafted.typed() == "my own draft"));
    send_message(&deck, &drafted, "Merge PR 1", "typed-draft");

    let codex = Launch::Cd.dispatcher(&deck, "codex-typed-keys", &[]);
    let mut user = common::AttachInput::attach(&deck.daemon.attach_socket, &codex.pane.agent);
    send_message(&deck, &codex, "Merge PR 1", "typed-keys");
    let paste = "\x1b[200~Merge PR 1\x1b[201~";
    assert!(
        common::wait_until(RING_WAIT, || codex.typed().contains(paste)),
        "{}",
        deck.log()
    );
    user.write("No, wait\r");
    assert!(
        common::wait_until(WAIT, || turns(&codex.pane).len() == 2),
        "{:?}\n{}",
        codex.typed(),
        deck.log()
    );
    assert_eq!(submitted(&codex), ["Merge PR 1", "No, wait"]);

    assert!(
        !drafted.typed().contains("Merge PR 1") && !drafted.typed().contains('\r'),
        "{:?}",
        drafted.typed()
    );
    assert!(screen(&deck.daemon, &drafted.pane).contains("my own draft"));
    assert!(turns(&drafted.pane).is_empty());
}

/// The daemon's environment for Q35-27's tests: the composer probe's lines
/// in the log. A direct Codex gets the helper from the shipped rollout since
/// the Codex activation.
const PREPARED: &[(&str, &str)] = &[("RUST_LOG", "doorbell=debug,composer_probe=info")];

/// The first directory from `/` down to `dir` on a filesystem outside the
/// export rule's allow-list, where the deck refuses whatever the test sets up
/// below it: a container's overlayfs root. Read by
/// `statfs(2)`, apart from the rule.
fn host_filesystem_refusal(dir: &Path) -> Option<PathBuf> {
    use dot_agent_deck::composer_probe::path_rule::ALLOWED_FILESYSTEMS;
    use std::os::unix::ffi::OsStrExt;
    let mut ancestors: Vec<&Path> = dir.ancestors().collect();
    ancestors.reverse();
    ancestors.into_iter().find_map(|at| {
        let path = std::ffi::CString::new(at.as_os_str().as_bytes()).unwrap();
        // SAFETY: `statfs` is plain data, so all-zero is a valid value.
        let mut info: libc::statfs = unsafe { std::mem::zeroed() };
        // SAFETY: a NUL-terminated path and a writable `statfs`.
        assert_eq!(unsafe { libc::statfs(path.as_ptr(), &mut info) }, 0);
        // `f_type`'s width varies by architecture.
        #[allow(clippy::unnecessary_cast)]
        let f_type = info.f_type as u32;
        (!ALLOWED_FILESYSTEMS
            .iter()
            .any(|&(allowed, _)| allowed == f_type))
        .then(|| at.to_path_buf())
    })
}

/// A private `$CODEX_HOME` for the daemon's panes.
fn codex_home(deck: &Deck) -> PathBuf {
    let home = deck.daemon.home.join(".codex");
    std::fs::create_dir(&home).unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
    home
}

/// The log's lines containing `needle`.
fn log_lines(deck: &Deck, needle: &str) -> Vec<String> {
    deck.log()
        .lines()
        .filter(|l| l.contains(needle))
        .map(str::to_string)
        .collect()
}

/// The log's `codex editor directory held` lines.
fn held_lines(deck: &Deck) -> Vec<String> {
    log_lines(deck, "codex editor directory held")
}

/// On a host whose own filesystem the rule refuses: one line saying Codex's
/// home wasn't prepared, naming that directory, and nothing held.
fn assert_home_refused_on_host(deck: &Deck, host: &Path) {
    eprintln!(
        "SKIP-POSITIVE: this host's {} isn't allow-listed",
        host.display()
    );
    let refused = log_lines(deck, "codex home isn't one the check can read");
    assert_eq!(refused.len(), 1, "{}", deck.log());
    assert!(
        refused[0].contains(&format!("dir={} ", host.display())),
        "{refused:?}"
    );
    assert!(held_lines(deck).is_empty(), "{}", deck.log());
}

/// Scenario: Start a direct Codex 0.164.0 stand-in, its helper installed, with `$CODEX_HOME` a private directory that has no `editor` in it. The deck creates `editor` before the agent starts, the user's and 0700, says so in its log, and holds nothing for it. On a host whose own filesystem the rule refuses (an overlayfs root), the deck instead logs that Codex's home wasn't prepared, naming that directory, and creates and holds nothing.
#[spec("inbox/probe/091")]
#[test]
fn probe_091_a_direct_codex_gets_a_private_editor_directory() {
    let deck = Deck::with(PREPARED);
    let home = codex_home(&deck);
    let codex = deck.direct_codex("codex-091-absent", MEASURED);
    let editor = home.join("editor");
    if let Some(host) = host_filesystem_refusal(&home) {
        assert_home_refused_on_host(&deck, &host);
        assert!(!editor.exists(), "nothing created past a refusal");
        return;
    }
    let mode = std::fs::metadata(&editor)
        .unwrap_or_else(|error| {
            panic!(
                "the deck created editor before the agent started: {error}\n{}",
                deck.log()
            )
        })
        .permissions()
        .mode();
    assert_eq!(mode & 0o7777, 0o700, "{mode:o}");
    assert!(
        deck.log()
            .contains("codex editor directory created, mode 0700"),
        "{}",
        deck.log()
    );
    assert!(held_lines(&deck).is_empty(), "{}", deck.log());
    assert!(
        deck.record(&codex)["inbox"]["hold_detail"].is_null(),
        "{}",
        deck.record(&codex)
    );
}

/// Scenario: Start a Codex 0.164.0 stand-in through a launcher (`env`), its helper installed, with `$CODEX_HOME` a private directory that has no `editor` in it. As for a direct Codex, the deck creates `editor` before the agent starts, the user's and 0700, and holds nothing for it, so Codex never creates it itself at a umask's 0775 (the revcxact review's MEDIUM-1). On a host whose own filesystem the rule refuses, the deck logs that Codex's home wasn't prepared and creates nothing.
#[spec("inbox/probe/091")]
#[test]
fn probe_091_a_launched_codex_gets_a_private_editor_directory() {
    let deck = Deck::with(PREPARED);
    let home = codex_home(&deck);
    let _codex = deck.codex_through("codex-091-launched", MEASURED, "env ");
    let editor = home.join("editor");
    if let Some(host) = host_filesystem_refusal(&home) {
        assert_home_refused_on_host(&deck, &host);
        assert!(!editor.exists(), "nothing created past a refusal");
        return;
    }
    let mode = std::fs::metadata(&editor)
        .unwrap_or_else(|error| {
            panic!(
                "the deck created editor before the launched agent started: {error}\n{}",
                deck.log()
            )
        })
        .permissions()
        .mode();
    assert_eq!(mode & 0o7777, 0o700, "{mode:o}");
    assert!(
        deck.log()
            .contains("codex editor directory created, mode 0700"),
        "{}",
        deck.log()
    );
    assert!(held_lines(&deck).is_empty(), "{}", deck.log());
}

/// Scenario: Start a direct Codex 0.164.0 stand-in whose `$CODEX_HOME/editor` already exists at 0775, as a umask of 002 leaves it. The deck leaves the directory at 0775, logs the directory with the exact `chmod g-w` that fixes it, and, once something is typed into the agent's box and a task waits, holds the task with `cannot_check` and a detail naming that directory as one others can write to, which both clients show with the `chmod g-w` remedy; nothing is typed into the box. On a host whose own filesystem the rule refuses, the deck logs that Codex's home wasn't prepared, naming that directory, holds nothing and leaves `editor` at 0775.
#[spec("inbox/probe/091")]
#[test]
fn probe_091_a_writable_editor_directory_is_held_with_its_path_and_chmod() {
    let deck = Deck::with(PREPARED);
    let home = codex_home(&deck);
    let editor = home.join("editor");
    std::fs::create_dir(&editor).unwrap();
    std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o775)).unwrap();
    let codex = deck.direct_codex("codex-091-writable", MEASURED);
    let never_touched = || {
        assert_eq!(
            std::fs::metadata(&editor).unwrap().permissions().mode() & 0o7777,
            0o775,
            "never touched"
        );
    };
    if let Some(host) = host_filesystem_refusal(&home) {
        assert_home_refused_on_host(&deck, &host);
        never_touched();
        return;
    }
    let held = held_lines(&deck);
    assert_eq!(held.len(), 1, "{}", deck.log());
    assert!(
        held[0].contains(&format!("chmod g-w '{}'", editor.display())),
        "the exact remedy: {held:?}"
    );
    never_touched();
    deck.latched(&codex, MEASURED);
    deck.idle(&codex);
    let mut user = common::AttachInput::attach(&deck.daemon.attach_socket, &codex.pane.agent);
    user.write("draft");
    assert!(common::wait_until(WAIT, || codex.typed() == "draft"));
    user.write("\x15");
    assert!(common::wait_until(WAIT, || codex.typed() == "draft\x15"));
    let id = enqueue(&deck.daemon, &codex.pane, BODY);
    assert!(
        common::wait_until(WAIT, || {
            let inbox = &deck.record(&codex)["inbox"];
            inbox["wake_hold"] == "cannot_check"
                && inbox["hold_detail"]["cause"] == "writable_directory"
                && inbox["hold_detail"]["path_component"] == editor.to_str().unwrap()
        }),
        "{}",
        deck.record(&codex)
    );
    unchanged(&codex.pane, Duration::from_millis(600));
    assert_eq!(
        codex.typed(),
        "draft\x15",
        "nothing typed into the held box"
    );
    state(&deck.daemon, &codex.pane, &id, "queued");
}

/// The scripted Codex screen as the `codex` of a sandbox on the direct host:
/// `codex app-server` answers `hooks/list` with `listed`, and the screen runs
/// the deck's prompt hook only when its home's `config.toml` trusts a hook, as
/// Codex does. It reports `idle` on its terminal as it starts, as Codex 0.180.0
/// did in a sandbox's home with no network. Started in pane `name` as a person's `codex`, or by its path
/// with a `codex` on the PATH that says nothing when `by_path`; answers the deck and the agent.
fn sandboxed_codex(name: &str, listed: &str, by_path: bool) -> (Deck, Codex) {
    let bin = common::harness_tempdir().unwrap();
    let path = directory::path(Some(bin.path()));
    let deck = Deck::with(&[
        ("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1"),
        ("PATH", &path),
    ]);
    let base = deck.daemon.home.join(name);
    let quote = |text: &str| shlex::try_quote(text).unwrap().into_owned();
    let quoted = |path: &Path| quote(&path.to_string_lossy());
    let stand_in =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/codex-synthetic/codex");
    let mut codex = bin.path().join("codex");
    let mut command = "codex".to_string();
    let runs = |file: &Path| {
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap()
    };
    if by_path {
        std::fs::write(&codex, "#!/bin/sh\nexit 1\n").unwrap();
        runs(&codex);
        std::fs::create_dir(bin.path().join("own")).unwrap();
        codex = bin.path().join("own/codex");
        command = format!("CODEX_TEST=1 {}", quoted(&codex));
    }
    std::fs::write(
        &codex,
        format!(
            "#!/bin/sh\nif [ \"${{1:-}}\" = app-server ]; then\n  export CODEX_HOOK_LIST_RESPONSE={}\n  exec sh {} app-server\nfi\n\
             grep -q trusted_hash \"$HOME/.codex/config.toml\" || : > {}\nprintf '\\033]7501;state=idle:app=codex\\007'\nexec python3 {} {} {} {MEASURED}\n",
            quote(listed),
            quoted(&stand_in),
            quoted(&base.with_extension("nohook")),
            quoted(&deck.script),
            quoted(&base),
            quoted(Path::new(env!("CARGO_BIN_EXE_dot-agent-deck"))),
        ),
    )
    .unwrap();
    runs(&codex);
    let folder = deck.daemon.home.join("project");
    std::fs::create_dir(&folder).unwrap();
    let reply = directory::start(
        &deck.daemon.attach_socket,
        json!({"op":"start-agent","command":command,"agent_type":"codex","cwd":folder,"rows":40,"cols":140,
            "env":[["DOT_AGENT_DECK_PANE_ID",name]],"display_name":name}),
    );
    assert_eq!(reply["ok"], true, "start the sandboxed Codex: {reply}");
    let pane = Pane {
        id: name.into(),
        agent: reply["id"].as_str().unwrap().into(),
        token: String::new(),
        pid: 0,
        capture: base.with_extension("bytes"),
        attach_socket: deck.daemon.attach_socket.clone(),
    };
    // Its programs are read as long as the agent runs.
    let _kept = bin.keep();
    (deck, Codex { pane, base })
}

/// Scenario: On a deck whose agents run in Substrate (the direct host stand-in), start `codex` in a fresh sandbox, a scripted Codex that reports nothing before its first prompt and runs the deck's hooks only when its own settings trust them. Queue a task, then a second one: the deck rings for each and Codex's prompt hook hands each over, with nobody having answered a question or trusted a hook.
#[cfg(target_os = "linux")]
#[spec("substrate/codex/003")]
#[test]
fn codex_003_a_fresh_sandboxed_codex_takes_its_tasks() {
    let (deck, codex) = sandboxed_codex("sandboxed-codex", &hook_list_response(), false);
    for (before, body) in ["The first task.", "The second task."].iter().enumerate() {
        let id = enqueue(&deck.daemon, &codex.pane, body);
        // Its turn over too: a task queued before Codex's Stop hook ran is
        // handed over by that one, with no ring.
        let handed = || {
            let hooks = std::fs::read_to_string(codex.base.with_extension("hooks"));
            let hooks = hooks.unwrap_or_default();
            hooks.contains(body) && hooks.matches(r#""event": "Stop""#).count() > before
        };
        assert!(
            common::wait_until(RING_WAIT, handed),
            "Codex's prompt hook hands over {body:?}; typed: {:?}; {}\n{}",
            codex.typed(),
            deck.record(&codex),
            deck.log()
        );
        assert!(codex.rung(&id).is_some(), "rung: {:?}", codex.typed());
    }
}

/// Scenario: On a deck whose agents run in Substrate (the direct host stand-in), start a `codex` that lists none of the deck's hooks. Codex is not started: the deck lists the agent with its start failed and says that Codex did not list the deck's hooks, instead of leaving an agent that never takes its task.
#[cfg(target_os = "linux")]
#[spec("substrate/codex/004")]
#[test]
fn codex_004_a_codex_without_the_decks_hooks_is_a_start_that_failed() {
    let none =
        r#"{"id":2,"result":{"data":[{"cwd":"/work","hooks":[],"warnings":[],"errors":[]}]}}"#;
    let (deck, codex) = sandboxed_codex("unhooked-codex", none, false);
    let why = || deck.record(&codex)["placement"]["start_error"].to_string();
    assert!(
        common::wait_until(RING_WAIT, || why()
            .contains("Codex did not list the deck's hooks")),
        "{}",
        deck.record(&codex)
    );
    assert!(!codex.base.with_extension("pid").exists(), "never started");
}

/// Scenario: On a deck whose agents run in Substrate (the direct host stand-in), start Codex by the path of its program, where the `codex` on the PATH is another one that does not answer. The deck asks the one it starts about the hooks, so it starts and a queued task is handed over.
#[cfg(target_os = "linux")]
#[spec("substrate/codex/005")]
#[test]
fn codex_005_a_codex_started_by_its_path_is_the_one_asked() {
    let (deck, codex) = sandboxed_codex("codex-by-path", &hook_list_response(), true);
    enqueue(&deck.daemon, &codex.pane, "The task.");
    let handed = || {
        std::fs::read_to_string(codex.base.with_extension("hooks"))
            .is_ok_and(|hooks| hooks.contains("The task."))
    };
    assert!(
        common::wait_until(RING_WAIT, handed),
        "Codex's prompt hook hands it over: {}\n{}",
        deck.record(&codex),
        deck.log()
    );
}

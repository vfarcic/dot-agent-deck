#![cfg(all(feature = "e2e", feature = "e2e-live"))]

//! PTY-attached real-Codex native-hook parity coverage for PRD #20 W1.

dot_agent_deck_test_harness::link!();

#[path = "support/codex_app_server.rs"]
mod codex_app_server;

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use common::TuiDeck;
use dot_agent_deck::codex_hooks_manage::expected_hook_command;
use dot_agent_deck::event::{AgentType, EventType};
use serde_json::{Value, json};
use spec::spec;

const HOOK_SENTINEL_NAME: &str = "codex_hooks_sentinel_f42e71.txt";
/// Codex's empty-composer placeholder, used here as the "this pane is ready to
/// accept a keystroke" gate.
///
/// It is a sound gate because nothing the DECK renders carries this string —
/// `grep -rn 'Ask Codex' src/` finds one unrelated doc comment in
/// `codex_hooks_manage.rs` and nothing in any render path — so a match on the
/// pane's grid is Codex's own TUI painting its composer.
///
/// Quoted **without** the `›` gutter glyph that precedes it on screen and
/// without any trailing decoration, which is the rule issues #878/#921 wrote
/// into `RealDelegateCase::input_ready_needles` over in
/// `tests/e2e_delegate_respawn_readiness.rs` rather than a style preference:
/// that test pinned OpenCode's placeholder as `Ask anything...` (ASCII `2e 2e
/// 2e`) while OpenCode had started painting `Ask anything…` (one U+2026), and
/// since nothing in CI runs lane 2 it spent months burning its full timeout on
/// runs where the agent had booted fine. Match the part that carries the
/// meaning; leave the decoration out.
const CODEX_COMPOSER_READY: &str = "Ask Codex to do anything";
/// Codex's footer while it holds a submitted prompt until its own startup
/// finishes (`Waiting for startup  · esc cancel` on codex-cli 0.160.0). Nothing
/// the deck renders carries it (`grep -rn 'Waiting for startup' src/` is
/// empty), so a match is Codex's own paint. Quoted without the `· esc cancel`
/// decoration for the reason [`CODEX_COMPOSER_READY`] gives.
const CODEX_STARTUP_HOLD: &str = "Waiting for startup";
const HOOK_SENTINEL_CONTENT: &str = "CODEX_HOOKS_OK";
const TRUST_BYPASS_FLAG: &str = "--dangerously-bypass-hook-trust";
const DECK_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session_start"),
    ("UserPromptSubmit", "user_prompt_submit"),
    ("PreToolUse", "pre_tool_use"),
    ("PostToolUse", "post_tool_use"),
    ("PermissionRequest", "permission_request"),
    ("Stop", "stop"),
    ("PreCompact", "pre_compact"),
    ("PostCompact", "post_compact"),
    ("SubagentStart", "subagent_start"),
    ("SubagentStop", "subagent_stop"),
    ("Interrupt", "interrupt"),
];

fn hook_list_response(entries: Vec<Value>) -> String {
    json!({
        "id": 2,
        "result": {
            "data": [{
                "cwd": "/workspace",
                "hooks": entries,
                "warnings": [],
                "errors": []
            }]
        }
    })
    .to_string()
}

/// Codex's `hooks/list` reply for the deck's ten installed events, every entry
/// carrying `command`.
///
/// **`command` is a parameter, and that is issue #730's doing.** Until this PR
/// the trust predicate was `DeckCommandMatch::Signature` — anything in our own
/// `hooks.json` ending in the deck's verb — so a hardcoded
/// `/opt/dot-agent-deck hook --agent codex` satisfied it whatever the install
/// had actually written. The predicate is now `Exact`: byte-equality with the
/// command this install wrote for the durable path it resolved. A stand-in that
/// echoes a command the deck never wrote therefore yields **zero** trust
/// records, no `config.toml`, and a failure that looks like a trust bug rather
/// than a stale fixture. Callers must hand this either
/// [`expected_hook_command`] for a durable path they seeded, or the
/// `__DECK_COMMAND__` placeholder the `codex-synthetic` stand-in substitutes out
/// of the installed `hooks.json`.
fn deck_hook_response(command: &str) -> String {
    hook_list_response(
        DECK_HOOK_EVENTS
            .iter()
            .enumerate()
            .map(|(index, (_event, event_key))| {
                json!({
                    "key": format!("__CODEX_HOME__/hooks.json:{event_key}:0:0"),
                    "eventName": event_key,
                    "handlerType": "command",
                    "matcher": null,
                    "command": command,
                    "timeoutSec": 600,
                    "statusMessage": null,
                    "sourcePath": "__CODEX_HOME__/hooks.json",
                    "source": "user",
                    "pluginId": null,
                    "displayOrder": index,
                    "enabled": true,
                    "isManaged": false,
                    "currentHash": format!("sha256:deck-{index}"),
                    "trustStatus": "untrusted"
                })
            })
            .collect(),
    )
}

/// Seed `<home>/.local/bin/dot-agent-deck` as a symlink to the binary under
/// test, and return the path the deck's resolver will therefore pin.
///
/// The same seeding `tests/common/lib.rs` does for every `TuiDeck` HOME, spelled
/// locally because this test spawns the binary directly rather than through the
/// harness. Load-bearing twice over: PRD #381's resolver refuses to pin a
/// `target/{debug,release}` path, so without a step-2a candidate it walks out to
/// whatever the developer has at `~/.local/bin/dot-agent-deck` — the host leak
/// that cost PR #733 a full CI round — and since #730's `Exact` trust predicate
/// the pinned path is also what the listing below has to echo back.
#[cfg(unix)]
fn seed_durable_binary(home: &Path) -> std::path::PathBuf {
    let bin_dir = home.join(".local").join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create durable bin dir");
    let durable = bin_dir.join("dot-agent-deck");
    std::os::unix::fs::symlink(common::contained_deck_binary(), &durable)
        .expect("seed durable deck symlink");
    durable
}

#[cfg(unix)]
fn write_executable(path: &Path, contents: &str) {
    use std::os::unix::fs::PermissionsExt as _;

    std::fs::write(path, contents).expect("write executable fixture");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .expect("make fixture executable");
}

fn trust_state_keys(home: &Path) -> Vec<String> {
    let config_path = home.join("config.toml");
    let contents = std::fs::read_to_string(&config_path).unwrap_or_else(|e| {
        panic!(
            "script-launched Codex trust config was not written at {}: {e}",
            config_path.display()
        )
    });
    let root: toml::Value = toml::from_str(&contents).expect("parse Codex config.toml");
    let mut keys = root
        .get("hooks")
        .and_then(|value| value.get("state"))
        .and_then(toml::Value::as_table)
        .expect("config.toml has [hooks.state] entries")
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    keys.sort();
    keys
}

/// Scenario: Wrap a launcher script explicitly identified as Codex while a deterministic app-server stand-in reports the deck's hooks. The launcher child must inherit the pinned home without a global bypass, and config.toml must trust exactly the ten deck hook keys.
#[spec("codex/hooks/002")]
#[test]
#[cfg(unix)]
fn codex_hooks_002_script_launch_installs_exact_scoped_trust() {
    let fixture = common::harness_tempdir().expect("create script launch fixture");
    let home = common::harness_tempdir().expect("create isolated Codex home");
    let deck_home = common::harness_tempdir().expect("create isolated deck HOME");
    let deck_command = expected_hook_command(
        seed_durable_binary(deck_home.path())
            .to_str()
            .expect("durable path is UTF-8"),
    );
    let bin_dir = fixture.path().join("bin");
    std::fs::create_dir(&bin_dir).expect("create fixture bin");
    let child_record = fixture.path().join("child.txt");
    write_executable(
        &bin_dir.join("codex"),
        "#!/bin/sh\nif [ \"${1:-}\" = app-server ]; then\n    IFS= read -r _initialize\n    printf '%s\\n' '{\"id\":1,\"result\":{\"userAgent\":\"hooks-e2e\",\"codexHome\":\"test\",\"platformFamily\":\"unix\",\"platformOs\":\"linux\"}}'\n    IFS= read -r _list\n    printf '%s\\n' \"$CODEX_HOOK_LIST_RESPONSE\" | sed \"s|__CODEX_HOME__|$CODEX_HOME|g\"\n    exit 0\nfi\nprintf 'home=%s\\n' \"$CODEX_HOME\" > \"$CODEX_CHILD_RECORD\"\nprintf 'arg=%s\\n' \"$@\" >> \"$CODEX_CHILD_RECORD\"\n",
    );
    let launcher = fixture.path().join("launcher.sh");
    write_executable(&launcher, "#!/bin/sh\nexec codex \"$@\"\n");
    let path = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let output = Command::new(common::contained_deck_binary())
        .args(["wrap", "--agent", "codex", "--"])
        .arg(&launcher)
        .env("PATH", path)
        // `HOME` pins the resolver's step-2a candidate at the seeded symlink
        // above, so the command this install writes is `deck_command` and the
        // listing below is byte-identical to it. Inheriting the developer's
        // `HOME` would let `~/.local/bin/dot-agent-deck` decide the pin instead.
        .env("HOME", deck_home.path())
        .env("CODEX_HOME", home.path())
        .env("CODEX_CHILD_RECORD", &child_record)
        .env(
            "CODEX_HOOK_LIST_RESPONSE",
            deck_hook_response(&deck_command),
        )
        .env("DOT_AGENT_DECK_PANE_ID", "script-codex-pane")
        // Pin the hook endpoint at a dead path inside the fixture — see the
        // same guard in `codex_hooks_safety.rs`. The wrapper resolves this at
        // emit time, so leaving it unset sends this test's events to the
        // developer's live daemon and mints a phantom card there.
        .env("DOT_AGENT_DECK_SOCKET", fixture.path().join("nowhere.sock"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run wrapped Codex launcher");

    assert!(
        output.status.success(),
        "wrapped launcher failed: {output:?}"
    );
    assert!(
        home.path().join("hooks.json").exists(),
        "hooks.json was not installed"
    );
    let child = std::fs::read_to_string(&child_record).expect("read launcher child record");
    assert!(
        child.contains(&format!("home={}", home.path().display())),
        "launcher child did not inherit the pinned CODEX_HOME: {child:?}"
    );
    assert!(
        !child.contains(&format!("arg={TRUST_BYPASS_FLAG}")),
        "launcher child received the invocation-global bypass: {child:?}"
    );
    let mut expected = DECK_HOOK_EVENTS
        .iter()
        .map(|(_, event_key)| format!("{}/hooks.json:{event_key}:0:0", home.path().display()))
        .collect::<Vec<_>>();
    expected.sort();
    assert_eq!(
        trust_state_keys(home.path()),
        expected,
        "script launch must trust exactly the deck-authored hook keys"
    );
}

/// Scenario: Start the real deck with a restored non-Codex-basename launcher while a Codex stand-in is available on PATH. Command-agnostic startup installation and scoped trust must let the launcher emit a Codex prompt event that visibly creates a Codex card and Thinking status.
#[spec("codex/hooks/003")]
#[test]
#[cfg(unix)]
fn codex_hooks_003_non_codex_launcher_gets_startup_integration() {
    let path = format!(
        "{}:{}",
        codex_app_server::dir().display(),
        common::path_with_binary_dir()
    );
    let deck = TuiDeck::builder()
        .with_pty_size(180, 45)
        .with_env("PATH", path)
        // `__DECK_COMMAND__`, not a literal: this deck runs under the harness's
        // per-test HOME, which does not exist yet at builder time, so the exact
        // command the startup install will write cannot be spelled here. The
        // `codex-synthetic` stand-in substitutes it out of the installed
        // `hooks.json` — which is what a real Codex reports. Command fidelity
        // itself is asserted by `codex_hooks_002` and by the fast-tier
        // `codex/trust/002`; what this test is about is that startup
        // install+trust happens at all for a non-Codex-basename launcher.
        .with_env(
            "CODEX_HOOK_LIST_RESPONSE",
            deck_hook_response("__DECK_COMMAND__"),
        )
        .with_continue_session("launcher-codex", "/bin/sh startup-parity-launcher.sh")
        // The install and trust under test are the startup install's own, so
        // the harness must not have done them first.
        .keeping_the_startup_hook_install()
        .launch_with_fixture("codex-synthetic");

    deck.wait_for_string("[Command Mode Ctrl+D]");
    codex_app_server::assert_hooks_trusted(deck.home_dir());
    deck.send_bytes(b"\x04");
    deck.wait_for_string("Dir:");
    assert!(
        deck.wait_for_grid_string_within("Codex ·", Duration::from_secs(15)),
        "the non-codex launcher never produced a Codex card after startup install+trust:\n{}",
        deck.snapshot_grid()
    );
    assert!(
        deck.wait_for_grid_string_within("Thinking", Duration::from_secs(15))
            && deck.wait_for_grid_string_within("STARTUP_CODEX_PARITY", Duration::from_secs(15)),
        "the launcher-delivered Codex prompt event was not visible on the card:\n{}",
        deck.snapshot_grid()
    );
}

/// The Codex card's header row, from its left edge to the first top-right
/// corner on that row: `┏ ▸ 1 Codex · <dir> ━━━ ● Idle ┓`, where the card shows
/// its status.
///
/// Scoped to the card because the dashboard also shows the focused agent's
/// pane, and that pane is real Codex painting its own words. PRD #1631's
/// lane-2 run failed `codex_hooks_001` on exactly that: a whole-grid check
/// found Codex's own `• Working (8s • esc to interrupt) · Running hook` status
/// line, which Codex paints while its turn-end hook runs, after the card had
/// already gone Idle on that hook's event. The card read `● Idle` throughout.
fn codex_card_header(grid: &str) -> Option<&str> {
    let row = grid.lines().find(|line| line.contains("Codex · "))?;
    let end = row.find(['┓', '┐']).unwrap_or(row.len());
    Some(&row[..end])
}

/// Issue #1493: the dashboard shows the Codex card as Idle, and only Idle, for
/// six seconds — longer than the wrapper's quiet window and several of the
/// daemon's shell-activity polls, either of which used to repaint it Working.
/// Judged on the card's own header ([`codex_card_header`]), never on Codex's
/// pane beside it.
fn assert_codex_card_holds_idle(deck: &TuiDeck, moment: &str) {
    const BUSY: [&str; 4] = ["Thinking", "Working", "Needs Input", "Compacting"];
    let shows_idle = |grid: &str| {
        codex_card_header(grid).is_some_and(|card| {
            card.contains("Idle") && BUSY.iter().all(|busy| !card.contains(busy))
        })
    };
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(30), shows_idle),
        "{moment}: the Codex card should read Idle:\n{}",
        deck.snapshot_grid()
    );
    let left =
        deck.wait_for_grid_predicate_within(Duration::from_secs(6), |grid| !shows_idle(grid));
    assert!(
        !left,
        "{moment}: the Codex card left Idle with nothing happening:\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Launch a real cheap-model Codex through a PATH launcher script and
/// the normal wrapped pane seam, wait for its composer to paint, and check on the
/// dashboard that the card reads Idle with no prompt sent. Then type a directive
/// that runs one shell command, press Enter, and confirm the composer emptied so
/// the turn really started. With no global trust bypass or manual review,
/// deck-installed hooks in the isolated home must show prompt/tool detail and
/// Idle while Codex stays live, and the card must stay Idle after the turn.
#[spec("codex/hooks/001")]
#[test]
#[cfg(unix)]
fn codex_hooks_001_real_interactive_turn_reaches_idle_without_exit() {
    skip_unless!(common::check_codex_available());

    // Past a deck's telemetry shim, which a run from a deck pane has on PATH:
    // the launcher below would otherwise exec the outer deck's shim.
    let real_codex = std::env::var_os("PATH")
        .and_then(|path| {
            std::env::split_paths(&path)
                .filter(|dir| !common::is_deck_telemetry_shim_dir(dir))
                .map(|dir| dir.join("codex"))
                // Not the deck's telemetry shim, which a deck pane's `PATH`
                // can carry ahead of the real Codex: the shim would find the
                // recorder below as `codex` and the recorder the shim again.
                .find(|candidate| {
                    candidate.is_file() && !dot_agent_deck::telemetry::shim::is_shim_file(candidate)
                })
        })
        .expect("available Codex binary resolves on PATH");
    let launcher_dir = common::harness_tempdir().expect("real Codex launcher directory");
    let launch_record = launcher_dir.path().join("codex-launches.txt");
    write_executable(
        &launcher_dir.path().join("codex"),
        "#!/bin/sh\nprintf 'home=%s args=%s\\n' \"$CODEX_HOME\" \"$*\" >> \"$CODEX_LAUNCH_RECORD\"\nexec \"$REAL_CODEX_BIN\" \"$@\"\n",
    );
    let path = format!(
        "{}:{}",
        launcher_dir.path().display(),
        common::path_with_binary_dir()
    );
    let prompt = format!(
        "Run this exact command with the shell tool: printf {HOOK_SENTINEL_CONTENT} > {HOOK_SENTINEL_NAME}. Do not use apply_patch. After reporting completion, stay open and wait for another prompt."
    );
    let command = format!(
        "codex --model {} --sandbox workspace-write --ask-for-approval never -c 'sandbox_workspace_write.network_access=true' -c 'model_reasoning_effort=\"low\"'",
        common::codex_test_model(),
    );
    let config_dir = common::harness_tempdir().expect("Codex hooks new-pane config");
    let config_path = config_dir.path().join("config.toml");
    std::fs::write(&config_path, format!("default_command = {command:?}\n"))
        .expect("write bare Codex hooks command");
    let deck = TuiDeck::builder()
        .with_pty_size(180, 45)
        .with_env("PATH", path)
        .with_env("CODEX_LAUNCH_RECORD", launch_record.to_string_lossy())
        .with_env("REAL_CODEX_BIN", real_codex.to_string_lossy())
        .with_env("DOT_AGENT_DECK_CONFIG", config_path.to_string_lossy())
        .with_imported_codex_credentials()
        .launch_with_fixture("codex-live");

    deck.wait_for_string("No active agents");
    let events = deck.subscribe_events();
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    deck.wait_for_string("Tab: switch");
    deck.send_keys(b"\x1b[C"); // Issue #2895: the work dir is a git repository, so the form opens on dispatcher; Right → No mode.
    deck.send_keys(b"\r");
    deck.send_keys(b"\r");
    deck.send_keys(b"\r");
    deck.wait_for_string("[Command Mode Ctrl+D]");
    // Wait for Codex's COMPOSER to paint, not for its model name to appear.
    //
    // This gate used to be `wait_for_grid_string_within(codex_test_model(), 30s)`
    // and it proved nothing: traced byte-for-byte through the whole input chain
    // (TUI keystroke → attach `STREAM_IN` → daemon → pane PTY → `wrap` → inner
    // PTY), the model-name needle matched **5.6 ms** after the new-pane form's
    // last Enter was handled, while the `dot-agent-deck wrap` process that hosts
    // Codex had not yet FORKED — its `wrapper_fork` `SessionStart` landed 225 ms
    // later, at the same instant it first put the pane PTY into raw mode. So the
    // prompt below was being typed into a pane that had no agent in it at all.
    //
    // What that costs is PRD #225 Defect 1, and every symptom of it is silent.
    // With no agent yet holding the terminal the pane PTY is still in COOKED
    // mode, so:
    //   * the line discipline ECHOED the typed prompt straight back, and that
    //     echo — not Codex's composer — is what satisfied the
    //     `wait_for_string(HOOK_SENTINEL_NAME)` below; and
    //   * `ICANON` held the whole line until the CR arrived and `ICRNL` rewrote
    //     that CR to LF, which ERASES the 150 ms gap `ui::SUBMIT_DEBOUNCE`
    //     deliberately puts between the last typed byte and the Enter: `wrap`'s
    //     very first read returned all 192 bytes with one LF fused onto the tail.
    //     Codex reads a newline fused to its preceding text as newline-in-input,
    //     so the prompt sat in the composer unsubmitted, no turn began, and — as
    //     Codex's interactive hooks fire at TURN start, not at process start — no
    //     hook fired at all. That is the whole of `codex_hooks_001`'s red, at an
    //     observed submission rate of 1 in 5.
    //
    // The placeholder is Codex's own paint (see the constant), and it is the same
    // boundary `state::NO_SIGNAL_READINESS_BUFFER` measured across 176 real runs
    // for OpenCode's `Ask anything`: written before the composer paints the
    // payload is gone, written after it every run delivered. Gating
    // here removes the race rather than sleeping past it. The dropped model-name
    // check is not lost coverage — the launcher record asserted at the end of
    // this test already pins `--model {codex_test_model()}`.
    if !deck.wait_for_grid_string_within(CODEX_COMPOSER_READY, Duration::from_secs(90)) {
        // Separate "Codex never booted" from "the needle above drifted": the
        // wrapper's interface-ready `SessionStart` is a protocol fact rather
        // than an upstream UI string, so if it is present and the needle is not,
        // the needle is what to fix — do not read this failure as credentials.
        let wrapper_ready = events
            .try_wait_for(
                |event| event.is_wrapper_interface_ready_session_start(),
                Duration::ZERO,
            )
            .is_some();
        panic!(
            "Codex's composer never painted {CODEX_COMPOSER_READY:?} within 90s \
             (wrapper interface-ready observed: {wrapper_ready}):\n{}",
            deck.snapshot_grid()
        );
    }

    // Issue #1493: a freshly started Codex has done nothing yet, so its card
    // must read Idle — it used to read Working from the moment it started.
    // Checked on the dashboard and held for longer than the shell-activity
    // monitor's poll, then back to the pane to type.
    deck.send_bytes(b"\x04");
    deck.wait_for_string("Dir:");
    assert_codex_card_holds_idle(&deck, "started, no prompt sent yet");
    deck.send_bytes(b"\x04");
    assert!(
        deck.wait_for_grid_string_within(CODEX_COMPOSER_READY, Duration::from_secs(15)),
        "back on the Codex pane, its composer is not showing:\n{}",
        deck.snapshot_grid()
    );

    deck.send_keys(prompt.as_bytes());
    // Now that Codex owns the terminal in raw mode this genuinely observes its
    // composer holding the text; before the gate above it could be satisfied by
    // the cooked-mode terminal echo of a pane with no agent in it.
    deck.wait_for_string(HOOK_SENTINEL_NAME);

    // Press Enter, then wait for Codex to VISIBLY take the composer's contents
    // into a turn.
    //
    // The placeholder comes back only once the composer has been emptied, so its
    // return is this test's proof that the Enter was honoured as a submit — and
    // asserting it here, before `Ctrl+D` moves the view off the pane, turns an
    // unsubmitted prompt into a failure that names its own cause instead of a
    // 120 s wait for hook events that cannot arrive.
    //
    // **Codex can hold a submit while its own startup finishes, and says so.**
    // It paints its composer, and accepts typed text into it, before its
    // startup work is done. An Enter in that window does not start a turn: it
    // is accepted and HELD, and Codex's footer reads `Waiting for startup ·
    // esc cancel` until startup ends, then submits once. Measured in PRD
    // #1631's lane-2 run, on a box with `io full` at 73%: the composer painted
    // at 27.1 s of the cast, the first Enter at 34.3 s turned the footer to
    // `Waiting for startup` within 0.1 s, and the prompt went in at 51.9 s,
    // 17.5 s later, as exactly one turn. The quick retry this loop used to make
    // read that hold as "Codex ignored 8 Enters". It was the boundary an earlier
    // version of this comment said nobody had found. The earlier runs that
    // reported one ignored Enter are consistent with a hold longer than one
    // 2 s poll, though none of them was traced.
    //
    // So no second Enter is sent while Codex shows the hold. The 8 sent during
    // that run's hold landed on a composer Codex was already submitting, and
    // the pane shows one user turn, so they did no harm, but they proved
    // nothing either. An Enter is re-sent only when the pane shows neither the
    // placeholder nor the hold, the case where the Enter really was dropped.
    // That stays safe to repeat, the precondition
    // `send_keys_until_grid_string_within`'s doc names: after a submit, an Enter
    // lands on an EMPTY composer, where Codex does nothing. The byte-exact
    // `user_prompt` match below would fail if a re-sent Enter ever put a `\n`
    // into the prompt.
    //
    // The deadline scales with contention because the hold is Codex's startup,
    // and that startup is what a starved box slows down.
    let submit_budget = common::load_scaled(Duration::from_secs(60));
    let submit_deadline = std::time::Instant::now() + submit_budget;
    let mut enters = 0_usize;
    let held_for_startup = std::cell::Cell::new(false);
    let submitted = loop {
        if enters == 0 || !deck.snapshot_grid().contains(CODEX_STARTUP_HOLD) {
            deck.send_keys(b"\r");
            enters += 1;
        }
        if deck.wait_for_grid_predicate_within(Duration::from_secs(2), |grid| {
            if grid.contains(CODEX_STARTUP_HOLD) {
                held_for_startup.set(true);
            }
            grid.contains(CODEX_COMPOSER_READY)
        }) {
            break true;
        }
        if std::time::Instant::now() >= submit_deadline {
            break false;
        }
    };
    let held_for_startup = held_for_startup.get();
    assert!(
        submitted,
        "after {enters} Enter(s) over {submit_budget:?} the prompt is still sitting \
         unsubmitted in Codex's composer (Codex showed {CODEX_STARTUP_HOLD:?}: \
         {held_for_startup}), so no turn started and no hook can fire:\n{}",
        deck.snapshot_grid()
    );
    // Visible only under `--no-capture`: which of the two boundaries above this
    // run met.
    if held_for_startup || enters > 1 {
        eprintln!(
            "codex_hooks_001: submitted after {enters} Enter(s); Codex held the submit \
             for its startup: {held_for_startup}"
        );
    }
    deck.send_bytes(b"\x04");
    deck.wait_for_string("Dir:");
    assert!(
        deck.wait_for_grid_string_within("Thinking", Duration::from_secs(60)),
        "the dashboard card never showed Thinking after Codex prompt submission:\n{}",
        deck.snapshot_grid()
    );

    let prompt_event = events.wait_for(
        |event| {
            event.agent_type == AgentType::Codex
                && event.event_type == EventType::Thinking
                && event.user_prompt.as_deref() == Some(prompt.as_str())
        },
        Duration::from_secs(120),
    );
    assert_eq!(prompt_event.agent_type, AgentType::Codex);
    assert!(
        deck.wait_for_grid_string_within(HOOK_SENTINEL_NAME, Duration::from_secs(30)),
        "the Codex UserPromptSubmit detail never appeared on the dashboard card:\n{}",
        deck.snapshot_grid()
    );

    let tool_start = events.wait_for(
        |event| {
            event.agent_type == AgentType::Codex
                && event.event_type == EventType::ToolStart
                && event.tool_name.as_deref() == Some("Bash")
                && event
                    .tool_detail
                    .as_deref()
                    .is_some_and(|value| value.contains(HOOK_SENTINEL_NAME))
        },
        Duration::from_secs(120),
    );
    assert_eq!(tool_start.tool_name.as_deref(), Some("Bash"));
    assert!(
        deck.wait_for_grid_string_within("Bash", Duration::from_secs(30))
            && deck.wait_for_grid_string_within(HOOK_SENTINEL_NAME, Duration::from_secs(30)),
        "the Codex Bash tool name and command detail never appeared on the dashboard card:\n{}",
        deck.snapshot_grid()
    );

    let tool_end = events.wait_for(
        |event| {
            event.agent_type == AgentType::Codex
                && event.event_type == EventType::ToolEnd
                && event.tool_name.as_deref() == Some("Bash")
                && event
                    .tool_detail
                    .as_deref()
                    .is_some_and(|value| value.contains(HOOK_SENTINEL_NAME))
        },
        Duration::from_secs(120),
    );
    assert!(
        tool_end
            .tool_detail
            .as_deref()
            .is_some_and(|value| value.contains(HOOK_SENTINEL_NAME)),
        "Codex PostToolUse lost the Bash command detail: {tool_end:?}"
    );

    let idle = events.wait_for(
        |event| event.agent_type == AgentType::Codex && event.event_type == EventType::Idle,
        Duration::from_secs(120),
    );
    assert_eq!(idle.agent_type, AgentType::Codex);
    assert!(
        deck.wait_for_grid_string_within("Idle", Duration::from_secs(30)),
        "the Codex card did not return to Idle at Stop-hook turn end:\n{}",
        deck.snapshot_grid()
    );
    // Issue #1493: and it stays Idle while Codex redraws its finished turn —
    // nothing may flip it back to Working.
    assert_codex_card_holds_idle(&deck, "turn finished");

    let sentinel = deck.workdir().join(HOOK_SENTINEL_NAME);
    let sentinel_content = std::fs::read_to_string(&sentinel)
        .expect("real Codex did not create the requested hook sentinel");
    assert_eq!(
        sentinel_content, HOOK_SENTINEL_CONTENT,
        "real Codex did not complete the requested shell work"
    );
    assert!(
        common::agent_records_on(deck.attach_socket_path())
            .iter()
            .any(|record| record.agent_type == Some(AgentType::Codex)),
        "Stop-hook Idle was observed only after Codex exited; the pane must still be live"
    );

    let launches = std::fs::read_to_string(&launch_record)
        .expect("the PATH launcher did not record real Codex invocations");
    assert!(
        launches
            .lines()
            .any(|line| line.contains(" args=app-server"))
            && launches
                .lines()
                .any(|line| line.contains(&format!("--model {}", common::codex_test_model()))),
        "both the trust probe and interactive agent must run through the launcher script:\n{launches}"
    );
    assert!(
        !launches.contains(TRUST_BYPASS_FLAG),
        "the real launcher received the forbidden global trust bypass:\n{launches}"
    );
    let codex_home = launches
        .lines()
        .find_map(|line| {
            line.strip_prefix("home=")
                .and_then(|rest| rest.split_once(" args="))
                .map(|(home, _args)| Path::new(home))
        })
        .expect("launcher record contains CODEX_HOME");
    let trusted_keys = trust_state_keys(codex_home);
    assert_eq!(
        trusted_keys.len(),
        DECK_HOOK_EVENTS.len(),
        "the deck must trust all and only its native hooks in the fresh Codex home"
    );
    assert!(
        trusted_keys
            .iter()
            .all(|key| key.starts_with(&format!("{}/hooks.json:", codex_home.display()))),
        "scoped trust escaped the launcher-inherited Codex home: {trusted_keys:?}"
    );
}

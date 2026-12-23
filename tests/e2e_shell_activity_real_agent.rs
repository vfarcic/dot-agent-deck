#![cfg(all(feature = "e2e", feature = "e2e-live", unix))]

//! L2 PTY-attached real-agent rot canary for PRD #386's descendant-scan
//! shell-activity signal (M6a, catalog `status/shell-activity/005`).
//!
//! Every earlier test in this PRD (`status/shell-activity/001`-`004`) proves
//! the mechanism against a synthetic or stand-in process — a spawned
//! `sleep`, a hand-`setsid()`'d `python3` child. None of them prove Claude
//! Code itself still `setsid`-detaches its real Bash-tool child, which is
//! the one fact the whole signal rests on (PRD #386 Risks: "Claude Code
//! ceasing to `setsid` its Bash-tool child — total false negative, and
//! silent"). This test spawns a genuine interactive Haiku Claude agent
//! through the normal new-pane flow (the same path a user drives), lets it
//! make one real Bash tool call that runs long enough to observe, and
//! asserts the daemon's `run_shell_activity_monitor` actually synthesizes a
//! `ShellBusy` broadcast event for that pane while the call is in flight.
//!
//! Hand-seeds nothing: no synthetic `SessionStart`, no fabricated `pane_id`
//! — the pane id comes from the real spawn path (`AgentType::from_command`
//! infers `ClaudeCode` from the typed command, and the daemon assigns
//! `pane_id_env` itself), exactly as #370's own test failed to do. The
//! assertion is on the broadcast `AgentEvent` observed over a
//! `SubscribeEvents` connection, never on the rendered `Working` badge —
//! the badge is already `Working` from `ToolStart` regardless of whether
//! this signal fires at all, so a badge-only assertion would pass with the
//! mechanism completely dead, which is precisely how #370 shipped green.
//!
//! `sleep` cannot be the long-command instrument: Claude Code blocks long
//! `sleep` at the tool layer and emits no `ToolStart` at all (PRD #386,
//! measured). `ping -c 20 127.0.0.1 > /dev/null` is real, non-blocked,
//! foreground work that runs ~19-20s — long enough to observe the daemon's
//! 500ms poll catch the rising edge well before the command finishes.
//!
//! Cost note (Decision 23): one Haiku-4.5 interactive turn, one Bash tool
//! call. Local-only (Decision 8) and real-agent (lane 2, CLAUDE.md rule 5):
//! gated on the `e2e` feature so CI's `cargo test-fast` never compiles it,
//! and this file's real-agent tier has no CI credentials, so a local run is
//! the only way to exercise it at all.

dot_agent_deck_test_harness::link!();

use std::time::Duration;

use common::TuiDeck;
use dot_agent_deck::event::EventType;
use dot_agent_deck::platform::proc::{
    MEASURED_SHELL_TOOL_SHAPES, descendant_shell_activity, descendants, process_table,
};
use spec::spec;

/// The command lines of `pids`, read directly rather than through
/// [`process_table`] (issue #862).
///
/// The production sampler reads the argv only of a root's **session-boundary**
/// descendants, because a Bash-tool call's whole subtree inherits that call's
/// session and re-reading all of it every 500 ms is what made the poll stall
/// under load. The processes these tests need to *identify* — the `ping` running
/// under the tool shell, the agent's own MCP servers — sit below that boundary,
/// so their `command_line` comes back `NotSampled` by design.
///
/// This is a test diagnostic, so it pays the cost the poll refuses to: one `ps`
/// naming exactly the pids the assertion is about. Any failure yields an empty
/// map rather than a panic — the caller's assertion reports it with better
/// context than a panic here could.
fn command_lines_of(pids: &[i32]) -> std::collections::HashMap<i32, String> {
    if pids.is_empty() {
        return std::collections::HashMap::new();
    }
    let list = pids
        .iter()
        .map(|pid| pid.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let Ok(out) = std::process::Command::new("ps")
        .args(["-w", "-w", "-o", "pid=,args=", "-p"])
        .arg(list)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return std::collections::HashMap::new();
    };
    let mut map = std::collections::HashMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let line = line.trim_start();
        let Some((pid, rest)) = line.split_once(char::is_whitespace) else {
            // A pid with no argv at all is still a real answer.
            if let Ok(pid) = line.parse::<i32>() {
                map.insert(pid, String::new());
            }
            continue;
        };
        if let Ok(pid) = pid.parse::<i32>() {
            map.insert(pid, rest.trim_start().to_string());
        }
    }
    map
}

const HAIKU_MODEL: &str = "claude-haiku-4-5-20251001";

fn background_live_fixture(suffix: &str) -> (TuiDeck, common::EventSub, String) {
    background_live_fixture_allowing(suffix, "Bash Agent")
}

/// [`background_live_fixture`] with Claude Code's `--allowedTools` as `tools`.
fn background_live_fixture_allowing(
    suffix: &str,
    tools: &str,
) -> (TuiDeck, common::EventSub, String) {
    let deck = TuiDeck::builder()
        .with_imported_claude_credentials()
        // The longest of these cases has an 8-minute nextest window
        // (`.config/nextest.toml`); the daemon has to outlive it.
        .with_env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "600")
        .launch_with_fixture("minimal");
    assert!(deck.wait_for_grid_string_within("No active agents", Duration::from_secs(30)));
    let cwd = deck.workdir().to_path_buf();
    let mut paths = vec![cwd.to_string_lossy().into_owned()];
    if let Ok(canonical) = cwd.canonicalize() {
        paths.push(canonical.to_string_lossy().into_owned());
    }
    common::seed_claude_trust_in_home(deck.home_dir(), &paths).unwrap();
    let events = deck.subscribe_events();
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    deck.wait_for_string("┌ New Agent");
    deck.send_keys(b"\x1b[C"); // Issue #2895: the work dir is a git repository, so the form opens on dispatcher; Right → No mode.
    deck.send_keys(b"\t");
    deck.send_keys(suffix.as_bytes());
    deck.send_keys(b"\t");
    deck.send_keys(format!("claude --model {HAIKU_MODEL} --allowedTools {tools}").as_bytes());
    let (col, row) = deck.wait_for_in_grid("[Submit]");
    deck.click(col, row);
    assert!(
        deck.wait_for_grid_string_within("? for shortcuts", Duration::from_secs(120)),
        "interactive Claude not ready:\n{}",
        deck.snapshot_grid()
    );
    let id = common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|r| {
            r.display_name
                .as_deref()
                .is_some_and(|name| name.ends_with(suffix))
        })
        .unwrap()
        .id;
    (deck, events, id)
}

/// Scenario: Start real interactive Haiku Claude through Ctrl+N with trust/onboarding seeded, then ask for one Bash run_in_background ping writing a unique sentinel. After its native Stop the rendered card reads Waiting (issue #1757: the command was started in the turn that just ended) with one background command; kill only that command found in this test's descendant tree and watch the card return to Idle with the indicator gone.
#[spec("status/background/007")]
#[test]
fn background_007_real_background_command_clears_after_scoped_kill() {
    skip_unless!(common::check_claude_available());
    const SENTINEL_BG: &str = "background-007-ping-d960348b.txt";
    let (deck, events, agent_id) = background_live_fixture("background-007-haiku");
    // PRD #1666: the absolute path, so the model need not infer its directory.
    let sentinel_path = deck
        .workdir()
        .canonicalize()
        .expect("absolute fixture directory")
        .join(SENTINEL_BG);
    let prompt = format!(
        "Use Bash exactly once as your first action, with run_in_background=true, to execute exactly: ping -c 180 127.0.0.1 > '{}' 2>&1. Do not use timeout. Do not call TaskOutput, wait, inspect or stop the command. Immediately finish your turn with the single word STARTED after Bash returns the background task id.",
        sentinel_path.display()
    );
    let submitted = deck.submit_claude_prompt(&events, &agent_id, &prompt, SENTINEL_BG);
    events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&agent_id)
                && event.event_type == EventType::ToolStart
                && event.tool_name.as_deref() == Some("Bash")
                && event.timestamp >= submitted.timestamp
        },
        Duration::from_secs(90),
    );
    events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&agent_id)
                && event.event_type == EventType::Idle
                && event.timestamp >= submitted.timestamp
        },
        Duration::from_secs(90),
    );
    assert!(
        common::wait_for_path(&deck.workdir().join(SENTINEL_BG), Duration::from_secs(10)),
        "real command must write the sentinel"
    );
    deck.send_keys(b"\x04");
    deck.wait_for_string("Dir:");
    // Issue #1757: the turn that started the command ended while it runs, so
    // the card reads Waiting rather than Idle.
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(20), |grid| grid
            .contains("Waiting")
            && grid.contains("Background: 1 command")
            && !grid.contains("Working")),
        "ended turn and live command must both be visible as Waiting:\n{}",
        deck.snapshot_grid()
    );

    let root = std::process::id() as i32;
    let table = process_table(&[root]).expect("Unix process sample");
    let own_pids: Vec<_> = descendants(&table, root)
        .into_iter()
        .map(|row| row.pid)
        .collect();
    let argv = command_lines_of(&own_pids);
    let shell = descendants(&table, root)
        .into_iter()
        .find(|row| {
            row.session_leader
                && !row.has_controlling_tty
                && argv
                    .get(&row.pid)
                    .is_some_and(|line| line.contains(SENTINEL_BG))
        })
        .expect("a detached command in this test's own process tree carries the unique sentinel");
    let ping = command_lines_of(
        &descendants(&table, shell.pid)
            .into_iter()
            .map(|row| row.pid)
            .collect::<Vec<_>>(),
    )
    .into_iter()
    .find(|(_, line)| {
        line.split_whitespace()
            .next()
            .is_some_and(|executable| executable.ends_with("ping"))
    })
    .expect("the background shell has a real live ping")
    .0;
    dot_agent_deck::platform::proc::force_kill_pid(ping as u32).expect("kill this test's own ping");
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(30), |grid| grid.contains("Idle")
            && !grid.contains("Waiting")
            && !grid.contains("Background:")),
        "indicator did not clear, or the card stayed Waiting, after command ended:\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Ask real interactive Haiku Claude to launch one Haiku subagent doing three exact slow Bash steps against unique absolute start/completion sentinel paths in the fixture directory, then end the main turn immediately. The rendered card reads Waiting with one background subagent (and may also count its commands), since the main turn that just ended started it (issue #2690), and turns Idle without the indicator only after that paired subagent's terminal hook and completion sentinel.
#[spec("status/background/008")]
#[test]
fn background_008_real_background_subagent_clears_on_paired_stop() {
    skip_unless!(common::check_claude_available());
    const SENTINEL_BG: &str = "background-008-subagent-72841dca.txt";
    let (deck, events, agent_id) = background_live_fixture("background-008-haiku");
    let sentinel = deck
        .workdir()
        .canonicalize()
        .expect("absolute fixture directory")
        .join(SENTINEL_BG);
    let completion_sentinel = sentinel.with_extension("txt.done");
    let quote_path =
        |path: &std::path::Path| format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"));
    let first_command = format!(
        "printf started > {}; ping -c 20 127.0.0.1 > /dev/null",
        quote_path(&sentinel)
    );
    let middle_command = "ping -c 20 127.0.0.1 > /dev/null";
    let last_command = format!(
        "ping -c 20 127.0.0.1 > /dev/null; printf done > {}",
        quote_path(&completion_sentinel)
    );
    let prompt = format!(
        "First call Agent exactly once: general-purpose, model=haiku, run_in_background=true. Pass this prompt verbatim: Use Bash for three sequential calls with timeout=90000 and run_in_background=false. Set command exactly to (1) `{first_command}` (2) `{middle_command}` (3) `{last_command}`. Write at these absolute sentinel paths; do not substitute /tmp/claude or another location. Do not alter commands, delegate or call other tools. Finish with DONE after call 3. End subagent prompt. After Agent returns immediately finish your main turn with STARTED. Do not wait, inspect, call TaskOutput or use other tools."
    );
    // The absolute path can wrap inside its basename in Claude's input box;
    // use a short directive token to confirm the prompt rendered completely.
    let submitted = deck.submit_claude_prompt(&events, &agent_id, &prompt, "timeout=90000");
    let started = events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&agent_id)
                && event.event_type == EventType::SubagentStart
                && event.timestamp >= submitted.timestamp
        },
        Duration::from_secs(90),
    );
    let subagent = started
        .metadata
        .get(dot_agent_deck::event::SUBAGENT_ID_METADATA_KEY)
        .expect("native SubagentStart carries its identity")
        .clone();
    events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&agent_id)
                && event.event_type == EventType::Idle
                && !event.is_from_subagent()
                && event.timestamp >= submitted.timestamp
        },
        Duration::from_secs(90),
    );
    if !common::wait_for_path(&sentinel, Duration::from_secs(30)) {
        let bash_calls: Vec<_> = events
            .snapshot()
            .into_iter()
            .filter(|event| {
                event.agent_id.as_deref() == Some(&agent_id)
                    && event.event_type == EventType::ToolStart
                    && event.tool_name.as_deref() == Some("Bash")
                    && event.timestamp >= submitted.timestamp
            })
            .map(|event| {
                (
                    event.session_id,
                    event.cwd,
                    event.metadata.get("bash_command").cloned(),
                    event.tool_detail,
                )
            })
            .collect();
        panic!(
            "{}",
            common::redact_credentials_for_output(&format!(
                "PRECONDITION NOT MET: subagent must really do its sentinel work at {} within 30s of main Stop. Expected first Bash command: {first_command}. Observed Bash hooks (session, cwd, full bash_command when supplied, tool_detail): {bash_calls:#?}\nFinal pane:\n{}",
                sentinel.display(),
                deck.snapshot_grid()
            ))
        );
    }
    deck.send_keys(b"\x04");
    deck.wait_for_string("Dir:");
    // Issue #2690: the main turn that just ended started the subagent, so the
    // card reads Waiting, not Idle, while it runs. Read the status from the
    // card's own title row: Claude Code's pane prints `Waiting for 1 background
    // agent to finish` beside it, which a whole-grid match would take for it.
    let card_title = |grid: &str| -> String {
        grid.lines()
            .find(|line| line.contains("ClaudeCode"))
            .and_then(|line| line.split('┓').next())
            .unwrap_or_default()
            .to_string()
    };
    // The subagent's own Bash calls are background commands too, and one can
    // hold a card on Waiting by itself, so wait for a moment between them,
    // when the card's line counts the subagent and no command: only the
    // subagent can be holding the card on Waiting then. The card's row is the
    // text between the first two `┃` of a line; the pane is beyond them.
    let card_row =
        |line: &str| -> String { line.split('┃').nth(1).unwrap_or_default().to_string() };
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(120), |grid| card_title(grid)
            .contains("● Waiting")
            && grid
                .lines()
                .map(card_row)
                .any(|row| row.contains("Background:")
                    && row.contains("1 subagent")
                    && !row.contains("command"))
            && !card_title(grid).contains("Working")),
        "the card must read Waiting while only the turn's subagent runs, through unpaired internal stops:\n{}",
        deck.snapshot_grid()
    );
    // Ignore Claude's unpaired internal stops: only this start's id ends
    // the work being asserted, even when another stop arrives first.
    events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&agent_id)
                && event.event_type == EventType::SubagentStop
                && event
                    .metadata
                    .get(dot_agent_deck::event::SUBAGENT_ID_METADATA_KEY)
                    == Some(&subagent)
        },
        Duration::from_secs(180),
    );
    assert!(
        common::wait_for_file_trimmed_eq(&completion_sentinel, "done", Duration::from_secs(10))
            .is_ok(),
        "subagent completion sentinel is required"
    );
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(30), |grid| card_title(grid)
            .contains("● Idle")
            && !grid.contains("Background:")),
        "paired SubagentStop must clear indicator and Waiting:\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Start real interactive Haiku Claude through Ctrl+N with trust/onboarding seeded, then submit, through the harness's Claude prompt helper, a one-line prompt of over 1,000 characters whose only instruction, at its very end, is to touch a uniquely named sentinel file. The helper pastes a prompt that long, and Claude Code shows `[Pasted text #1]` instead of the text; the helper must take that as the prompt sitting in the input, type its short follow-the-paste instruction after it, press Enter, see the hook report the prompt's own text, and the sentinel must appear — proof the whole pasted text, tail included, was submitted.
#[spec("harness/claude-prompt/001")]
#[test]
fn claude_prompt_001_long_prompt_is_pasted_and_submitted_whole() {
    skip_unless!(common::check_claude_available());
    const SENTINEL: &str = "claude-prompt-001-paste-5e81c0d4.txt";
    let (deck, events, agent_id) = background_live_fixture("claude-prompt-001-haiku");
    // One line, well past the 800 characters at which Claude Code collapses a
    // paste, with the only instruction after all of it: a prompt that arrived
    // short of its end cannot create the sentinel.
    let filler =
        "This sentence is padding for a long pasted prompt and asks for nothing. ".repeat(15);
    let prompt = format!(
        "{filler}Ignore the padding above. Your only task: use Bash exactly once to run touch \
         '{}', then reply DONE. Do not use any other tool.",
        // PRD #1666: the absolute path, not "the current directory".
        deck.workdir()
            .canonicalize()
            .expect("absolute fixture directory")
            .join(SENTINEL)
            .display()
    );
    assert!(
        prompt.chars().count() > common::CLAUDE_TYPED_PROMPT_MAX_CHARS,
        "the prompt must be long enough for the helper to paste it"
    );
    let (submitted, shown) = deck.submit_claude_prompt_shown(&events, &agent_id, &prompt, SENTINEL);
    assert_eq!(
        shown,
        common::ClaudePromptShown::PastePlaceholder,
        "PRECONDITION NOT MET: Claude Code showed the pasted prompt's text rather than a \
         placeholder, so this run did not exercise a collapsed paste"
    );
    assert_eq!(submitted.agent_id.as_deref(), Some(agent_id.as_str()));
    assert!(
        common::wait_for_path(&deck.workdir().join(SENTINEL), Duration::from_secs(120)),
        "the agent never created {SENTINEL}, the instruction at the end of the pasted prompt, \
         so the submission did not carry the whole text.\nFinal grid:\n{}",
        deck.snapshot_grid()
    );
}

const PANE_NAME_SUFFIX: &str = "shell-activity-005-haiku";
/// Unique so the prompt unambiguously names one real file rather than
/// leaving the model to invent a command — the sentinel + directive-prompt
/// pairing CLAUDE.md rule 4 asks for so the assertion survives LLM
/// phrasing/tool variance.
const SENTINEL: &str = "shell-activity-005-sentinel-e4b7f1.txt";
const SENTINEL_CONTENT: &str = "SHELL_ACTIVITY_005_OK";

/// Scenario: launch a real interactive Haiku Claude agent through the normal Ctrl+N new-pane flow (per-folder trust pre-seeded, `--allowedTools Bash`), then type a directive prompt naming a uniquely-named sentinel fixture file that instructs the agent to run `ping -c 20 127.0.0.1 > /dev/null` as its one Bash tool call, and confirm Claude Code accepted it (its `UserPromptSubmit` hook) so a lost prompt fails as that rather than as a missing tool call. While that ~20s foreground command is in flight, assert — over a `SubscribeEvents` connection, never against the rendered badge — that the daemon's shell-activity monitor synthesizes a `ShellBusy` broadcast event for the pane.
#[spec("status/shell-activity/005")]
#[test]
fn shell_activity_005_real_claude_bash_child_trips_the_descendant_scan() {
    skip_unless!(common::check_claude_available());

    let deck = TuiDeck::builder()
        .with_imported_claude_credentials()
        .launch_with_fixture("minimal");
    // `wait_for_string`'s shared 10s bound is tight on a loaded machine (this
    // one routinely runs at load average 20+) and this startup race is
    // unrelated to anything this test asserts, so it gets a local, more
    // generous bound here rather than widening the shared constant every
    // other harness test relies on.
    assert!(
        deck.wait_for_grid_string_within("No active agents", Duration::from_secs(30)),
        "startup race: the deck never rendered \"No active agents\" within 30s — this is the \
         known loaded-machine startup flake (harness-side), not a badge or shell-activity \
         assertion:\n{}",
        deck.snapshot_grid()
    );

    std::fs::write(deck.workdir().join(SENTINEL), SENTINEL_CONTENT)
        .expect("write shell-activity-005 sentinel fixture");

    let cwd = deck.workdir().to_path_buf();
    let mut trust_paths = vec![cwd.to_string_lossy().into_owned()];
    if let Ok(canonical) = cwd.canonicalize() {
        let canonical = canonical.to_string_lossy().into_owned();
        if !trust_paths.contains(&canonical) {
            trust_paths.push(canonical);
        }
    }
    common::seed_claude_trust_in_home(deck.home_dir(), &trust_paths)
        .expect("seed Claude onboarding and per-folder trust");

    let events = deck.subscribe_events();

    // The normal, user-driven new-pane flow — no synthetic hook, no
    // fabricated pane id. `AgentType::from_command` infers `ClaudeCode`
    // from the typed command text, which is what makes the daemon's
    // per-pane argv-shape selection (`shell_tool_shape_key`) pick
    // `CLAUDE_BASH_TOOL_SHAPE` for this pane later.
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    deck.wait_for_string("┌ New Agent");
    deck.send_keys(b"\x1b[C"); // Issue #2895: the work dir is a git repository, so the form opens on dispatcher; Right → No mode.
    deck.send_keys(b"\t");
    deck.send_keys(PANE_NAME_SUFFIX.as_bytes());
    deck.send_keys(b"\t");
    deck.send_keys(format!("claude --model {HAIKU_MODEL} --allowedTools Bash").as_bytes());
    let (submit_col, submit_row) = deck.wait_for_in_grid("[Submit]");
    deck.click(submit_col, submit_row);

    assert!(
        deck.wait_for_grid_string_within("? for shortcuts", Duration::from_secs(120)),
        "the genuine interactive Claude prompt never became ready:\n{}",
        deck.snapshot_grid()
    );

    let record = common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|record| {
            record
                .display_name
                .as_deref()
                .is_some_and(|name| name.ends_with(PANE_NAME_SUFFIX))
        })
        .unwrap_or_else(|| {
            panic!("the real Claude pane ending in {PANE_NAME_SUFFIX:?} must be registered")
        });
    let agent_id = record.id;
    let pane_id = record
        .pane_id_env
        .expect("a real spawned pane must carry a pane_id_env — the daemon assigns it at spawn");

    // PRD #1666: the absolute path, so the model need not infer its directory.
    let sentinel = deck
        .workdir()
        .canonicalize()
        .expect("absolute fixture directory")
        .join(SENTINEL)
        .display()
        .to_string();
    let prompt = format!(
        "There is a file at {sentinel}. Use the Bash tool exactly once to run this single \
         command: ping -c 20 127.0.0.1 > /dev/null; cat '{sentinel}'. Do not run any other \
         command. After the tool call finishes, reply with only the exact \
         file contents and nothing else."
    );
    let submitted = deck.submit_claude_prompt(&events, &agent_id, &prompt, SENTINEL);
    eprintln!(
        "shell-activity-005: prompt submitted (Thinking) at {:?}",
        submitted.timestamp
    );

    // Precondition: the real Bash tool call actually started. This is the
    // native ToolStart hook event, not a fabricated one.
    let tool_start = events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(agent_id.as_str())
                && event.event_type == EventType::ToolStart
                && event.tool_name.as_deref() == Some("Bash")
        },
        Duration::from_secs(120),
    );
    eprintln!(
        "shell-activity-005: ToolStart observed at {:?} for pane {pane_id:?}",
        tool_start.timestamp
    );

    // The load-bearing assertion: the daemon's descendant-scan poll must
    // synthesize a ShellBusy event for THIS pane while the ~20s ping is
    // still in flight. `ping` began running the moment ToolStart fired (the
    // whole Bash-tool shell is what Claude Code setsid-detaches, not just a
    // backgrounded sub-command), so a 15s window comfortably sits inside the
    // command's ~19-20s lifetime — if the monitor's 500ms poll can see the
    // detached descendant at all, it has several polls' worth of margin to
    // report it within this window. A miss here means either Claude Code
    // stopped setsid-detaching its Bash-tool child (the total-false-negative
    // risk this canary exists to catch) or the descendant scan itself is not
    // reaching this pane — never an artifact of the window being too tight.
    let shell_busy = events.wait_for(
        |event| {
            event.event_type == EventType::ShellBusy
                && event.pane_id.as_deref() == Some(pane_id.as_str())
        },
        Duration::from_secs(15),
    );
    eprintln!(
        "shell-activity-005: ShellBusy observed at {:?}, {}ms after ToolStart — the descendant \
         scan found Claude Code's real Bash-tool child in a POSIX session of its own",
        shell_busy.timestamp,
        (shell_busy.timestamp - tool_start.timestamp).num_milliseconds()
    );

    // Soft confirmation that the observed ping really was the
    // one the prompt asked for — logged, not gating, since matching the
    // model's final free-text reply is inherently more phrasing-sensitive
    // than the two typed hook/synthetic events above.
    let saw_sentinel_reply =
        deck.wait_for_grid_string_within(SENTINEL_CONTENT, Duration::from_secs(30));
    eprintln!(
        "shell-activity-005: sentinel content echoed back in the pane = {saw_sentinel_reply}"
    );
}

// ---------------------------------------------------------------------------
// M6b, catalog `status/shell-activity/006` — the reported bug, reproduced as
// the user actually sees it: a real Bash call crossing Claude Code's 120s
// default timeout must show the ended turn as `Idle` together with its
// still-live command as `Background: 1 command`.
// ---------------------------------------------------------------------------

const PANE_NAME_SUFFIX_006: &str = "shell-activity-006-haiku";
/// Redirect target for the ping call, not a pre-created fixture — its whole
/// purpose is to appear, uniquely, inside the Bash-tool shell's own argv (the
/// `eval '<user command>'` segment PRD #386 documents), so a later
/// `process_table()` sample can find exactly this invocation among this
/// test's own descendants and nothing else's.
const SENTINEL_006: &str = "shell-activity-006-sentinel-9d21e6.log";
/// `-c 200` (200 pings, ~200s wall clock) comfortably outlives the sample
/// point below by ~70s of margin, matching the PRD's own 200s control run.
const PING_COUNT_006: u32 = 200;
/// Measured `ToolStart` -> `Idle` gap for an identical 200s ping under the
/// 120s default Bash timeout (PRD #386 Problem Statement: `ToolStart`
/// 01:20:53.307, `Idle` 01:23:00.372 = +127.065s). Used only to size how long
/// this test is willing to wait for the real `Idle` below — the assertion
/// itself no longer depends on this number being exactly right, since it now
/// waits for the genuine event rather than sleeping to a computed instant.
const MEASURED_TOOL_START_TO_IDLE_SECS: u64 = 127;
/// Margin added on top of [`MEASURED_TOOL_START_TO_IDLE_SECS`] for the
/// `Idle`-wait bound below. Generous enough to absorb normal jitter around
/// the 120s cap without turning a run that will never see `Idle` (Claude
/// Code ended the capped call with `ToolEnd` and no `Stop`) into an
/// unreasonably long wait.
const IDLE_WAIT_MARGIN_SECS: u64 = 30;

/// Scenario: Launch real interactive Haiku Claude with seeded trust and allowedTools Bash, then direct it to make one default-settings Bash call running a sentinel-tagged ping and finish its turn immediately when Bash returns. Require its real Stop-mapped Idle hook after the 120-second cap (PRECONDITION NOT MET if absent), then assert the rendered badge reads Waiting (issue #1757: the turn that started the ping is the one that ended) with Background: 1 command while the sentinel-tagged shell and its ping remain live.
#[spec("status/shell-activity/006")]
#[test]
fn shell_activity_006_real_claude_bash_call_crossing_the_cap_shows_idle_and_background() {
    skip_unless!(common::check_claude_available());

    let deck = TuiDeck::builder()
        .with_imported_claude_credentials()
        .launch_with_fixture("minimal");
    // `wait_for_string`'s shared 10s bound is tight on a loaded machine (this
    // one routinely runs at load average 20+) and this startup race is
    // unrelated to anything this test asserts, so it gets a local, more
    // generous bound here rather than widening the shared constant every
    // other harness test relies on.
    assert!(
        deck.wait_for_grid_string_within("No active agents", Duration::from_secs(30)),
        "startup race: the deck never rendered \"No active agents\" within 30s — this is the \
         known loaded-machine startup flake (harness-side), not a badge or shell-activity \
         assertion:\n{}",
        deck.snapshot_grid()
    );

    let cwd = deck.workdir().to_path_buf();
    let mut trust_paths = vec![cwd.to_string_lossy().into_owned()];
    if let Ok(canonical) = cwd.canonicalize() {
        let canonical = canonical.to_string_lossy().into_owned();
        if !trust_paths.contains(&canonical) {
            trust_paths.push(canonical);
        }
    }
    common::seed_claude_trust_in_home(deck.home_dir(), &trust_paths)
        .expect("seed Claude onboarding and per-folder trust");

    let events = deck.subscribe_events();

    // The normal, user-driven new-pane flow — no synthetic hook, no
    // fabricated pane id.
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    deck.wait_for_string("┌ New Agent");
    deck.send_keys(b"\x1b[C"); // Issue #2895: the work dir is a git repository, so the form opens on dispatcher; Right → No mode.
    deck.send_keys(b"\t");
    deck.send_keys(PANE_NAME_SUFFIX_006.as_bytes());
    deck.send_keys(b"\t");
    deck.send_keys(format!("claude --model {HAIKU_MODEL} --allowedTools Bash").as_bytes());
    let (submit_col, submit_row) = deck.wait_for_in_grid("[Submit]");
    deck.click(submit_col, submit_row);

    assert!(
        deck.wait_for_grid_string_within("? for shortcuts", Duration::from_secs(120)),
        "the genuine interactive Claude prompt never became ready:\n{}",
        deck.snapshot_grid()
    );

    let record = common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|record| {
            record
                .display_name
                .as_deref()
                .is_some_and(|name| name.ends_with(PANE_NAME_SUFFIX_006))
        })
        .unwrap_or_else(|| {
            panic!("the real Claude pane ending in {PANE_NAME_SUFFIX_006:?} must be registered")
        });
    let agent_id = record.id;

    // PRD #1666: the absolute path, so the model need not infer its directory.
    let sentinel_006 = deck
        .workdir()
        .canonicalize()
        .expect("absolute fixture directory")
        .join(SENTINEL_006)
        .display()
        .to_string();
    let prompt = format!(
        "Use Bash exactly once as your first action. Set command to exactly: ping \
         -c {PING_COUNT_006} 127.0.0.1 > '{sentinel_006}' 2>&1. Omit both timeout and \
         run_in_background; let Bash use its default foreground timeout and automatically \
         move the command to the background if it reaches that timeout. This is a local \
         loopback ping whose output must be written to the named file. As soon as Bash \
         returns, immediately finish your turn with the single word STARTED. Do not call \
         TaskOutput, wait, inspect files, stop the command, or use any other tool."
    );
    let submitted = deck.submit_claude_prompt(&events, &agent_id, &prompt, SENTINEL_006);
    eprintln!(
        "shell-activity-006: prompt submitted (Thinking) at {:?}",
        submitted.timestamp
    );

    // Precondition: the real Bash tool call actually started, under default
    // settings — the native ToolStart hook event, not a fabricated one. The
    // prompt was acknowledged by `submit_claude_prompt`; include both native
    // events and the pane on failure to distinguish prompt adherence, a tool
    // permission prompt, and a hook-delivery failure.
    let tool_start = match events.try_wait_for(
        |event| {
            event.agent_id.as_deref() == Some(agent_id.as_str())
                && event.event_type == EventType::ToolStart
                && event.tool_name.as_deref() == Some("Bash")
                && event.timestamp >= submitted.timestamp
        },
        Duration::from_secs(120),
    ) {
        Some(ev) => ev,
        None => panic!(
            "PRECONDITION NOT MET: no ToolStart/Bash event observed for agent {agent_id:?} \
             within 120s of the acknowledged prompt. Diagnose prompt adherence, tool \
             permissions and hook delivery before reading this as a badge regression. \
             Observed events: {:#?}\nFinal pane:\n{}",
            events.snapshot(),
            common::redact_credentials_for_output(&deck.snapshot_grid())
        ),
    };
    eprintln!(
        "shell-activity-006: ToolStart observed at {:?}",
        tool_start.timestamp
    );

    // Require the real, native Stop after this call starts. The directive to
    // finish immediately when Bash returns avoids leaving Claude to decide
    // whether to poll the background task instead of ending its main turn.
    let idle_wait_timeout =
        Duration::from_secs(MEASURED_TOOL_START_TO_IDLE_SECS + IDLE_WAIT_MARGIN_SECS);
    let idle_event = events.try_wait_for(
        |event| {
            event.agent_id.as_deref() == Some(agent_id.as_str())
                && event.event_type == EventType::Idle
                && !event.is_from_subagent()
                && event.timestamp >= tool_start.timestamp
        },
        idle_wait_timeout,
    );
    let Some(idle_event) = idle_event else {
        panic!(
            "PRECONDITION NOT MET: no native Stop-mapped Idle event observed for pane \
             {PANE_NAME_SUFFIX_006:?} within {idle_wait_timeout:?} of ToolStart — this run never \
             exercises the ended-turn bug path. Diagnose why Claude did not finish its \
             turn after Bash returned. Observed events: {:#?}\nFinal pane:\n{}",
            events.snapshot(),
            deck.snapshot_grid()
        );
    };
    assert!(
        (idle_event.timestamp - tool_start.timestamp).num_milliseconds() >= 120_000,
        "native Stop arrived before the 120s cap; this run did not exercise the capped \
         foreground call: ToolStart={:?}, Idle={:?}\n{}",
        tool_start.timestamp,
        idle_event.timestamp,
        deck.snapshot_grid()
    );
    eprintln!(
        "shell-activity-006: native Idle observed at {:?}, {}ms after ToolStart — this run \
         genuinely exercises the bug path",
        idle_event.timestamp,
        (idle_event.timestamp - tool_start.timestamp).num_milliseconds()
    );

    // Back to the dashboard: what gets sampled next must be the rendered
    // card badge a user actually glances at, not the pane's own terminal
    // content (which is where 005 correctly avoids looking, for the
    // opposite reason — here the badge IS the point). Sampled right after
    // the real Idle above landed — the same instant a broken monitor would
    // have painted the badge Idle.
    deck.send_keys(b"\x04");
    deck.wait_for_string("Dir:");

    // The turn ended, while its command is still alive: both facts must be
    // presented together rather than conflated into a Working badge. Issue
    // #1757: the ping was started in the turn that ended, so the card reads
    // Waiting, not Idle.
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(10), |grid| grid
            .contains("Waiting")
            && grid.contains("Background: 1 command")),
        "after the real Stop the card must read Waiting with Background: 1 command:\n{}",
        deck.snapshot_grid()
    );
    assert!(
        !deck.snapshot_grid().contains("Working"),
        "the ended turn was incorrectly promoted to Working:\n{}",
        deck.snapshot_grid()
    );

    // Also assert the command is genuinely still running at this moment — a
    // Working badge next to a finished command would be a different bug
    // passing as a fix. Scoped to this test's own process tree (walked from
    // this test binary's own pid, which portable_pty made the real parent of
    // the spawned deck binary, its lazily-spawned daemon, and the daemon's
    // own spawned agent — `setsid` changes session/group, never `ppid`) so a
    // concurrently running e2e test's own ping or MCP servers can never be
    // mistaken for this one's.
    // Issue #862: the sample reads command lines only for detached descendants
    // of the roots it is given. This test's own pid is the right root: the
    // Bash-tool shell this assertion cares about `setsid`s off the agent's
    // terminal, so it is a detached descendant of it and gets its argv read,
    // while nothing outside this test's tree does. (The agent itself leads a
    // session on the pane's terminal, which since issue #1493 is not a
    // boundary, so its own argv is not read — this test does not need it.)
    let root_pid = std::process::id() as i32;
    let table = process_table(&[root_pid]).expect("process_table() must enumerate on unix");
    let shell_row = descendants(&table, root_pid)
        .into_iter()
        .find(|p| {
            p.command_line
                .read()
                .is_some_and(|argv| argv.contains(SENTINEL_006))
        })
        .unwrap_or_else(|| {
            panic!(
                "no live descendant of this test carries the sentinel {SENTINEL_006:?} in its \
                 argv at the sample point (right after the native Idle landed) — the Bash-tool \
                 call already finished, which would mean the {PING_COUNT_006}s ping finished \
                 early rather than genuinely testing the cap"
            )
        });
    // The `ping` lives BELOW the tool shell's session boundary, so the
    // production sampler deliberately never read its argv (issue #862) — read it
    // here, for exactly this shell's descendants.
    let ping_argv = command_lines_of(
        &descendants(&table, shell_row.pid)
            .into_iter()
            .map(|p| p.pid)
            .collect::<Vec<_>>(),
    );
    let ping_alive = ping_argv
        .values()
        .any(|argv| argv.contains("ping") && argv.contains("127.0.0.1"));
    assert!(
        ping_alive,
        "the sentinel-tagged Bash-tool shell (pid {}) is alive but has no live `ping` \
         descendant at the sample point — the command must genuinely still be running, not \
         merely its wrapper shell",
        shell_row.pid
    );
    eprintln!(
        "shell-activity-006: command confirmed still running at the sample point (shell pid {}, \
         a live `ping` descendant found beneath it)",
        shell_row.pid
    );
}

// ---------------------------------------------------------------------------
// M6c, catalog `status/shell-activity/007` — no false positive against a
// LIVE process table: a real idle agent, with its real MCP servers (and
// whatever else Claude Code keeps alive) as children, must not pin the pane
// at `Working`. The load-bearing assumption of the whole design — every
// measured confounder stays in the agent's own POSIX session — was measured
// once, on one machine, with one MCP configuration; this is the only test
// that checks it against a live process table rather than a captured one.
// ---------------------------------------------------------------------------

const PANE_NAME_SUFFIX_007: &str = "shell-activity-007-haiku";

/// Scenario: launch a real interactive Haiku Claude agent through the normal Ctrl+N new-pane flow and leave it at its idle prompt — no prompt of ours is ever sent. Poll the real process table until the agent genuinely has live children (its MCP servers, `caffeinate`, whatever Claude Code keeps alive), wait a margin past the daemon's 500ms shell-activity poll, then assert the dashboard's rendered badge reads `Idle`, that the children are still alive at that moment, and that the descendant-scan classifier itself — run directly against that live table — agrees the pane is not busy.
#[spec("status/shell-activity/007")]
#[test]
fn shell_activity_007_real_claude_idle_with_live_mcp_servers_stays_idle() {
    skip_unless!(common::check_claude_available());

    let deck = TuiDeck::builder()
        .with_imported_claude_credentials()
        .launch_with_fixture("minimal");
    // `wait_for_string`'s shared 10s bound is tight on a loaded machine (this
    // one routinely runs at load average 20+) and this startup race is
    // unrelated to anything this test asserts, so it gets a local, more
    // generous bound here rather than widening the shared constant every
    // other harness test relies on.
    assert!(
        deck.wait_for_grid_string_within("No active agents", Duration::from_secs(30)),
        "startup race: the deck never rendered \"No active agents\" within 30s — this is the \
         known loaded-machine startup flake (harness-side), not a badge or shell-activity \
         assertion:\n{}",
        deck.snapshot_grid()
    );

    let cwd = deck.workdir().to_path_buf();
    let mut trust_paths = vec![cwd.to_string_lossy().into_owned()];
    if let Ok(canonical) = cwd.canonicalize() {
        let canonical = canonical.to_string_lossy().into_owned();
        if !trust_paths.contains(&canonical) {
            trust_paths.push(canonical);
        }
    }
    common::seed_claude_trust_in_home(deck.home_dir(), &trust_paths)
        .expect("seed Claude onboarding and per-folder trust");

    // The normal, user-driven new-pane flow — no synthetic hook, no
    // fabricated pane id, no hand-seeded SessionStart.
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    deck.wait_for_string("┌ New Agent");
    deck.send_keys(b"\x1b[C"); // Issue #2895: the work dir is a git repository, so the form opens on dispatcher; Right → No mode.
    deck.send_keys(b"\t");
    deck.send_keys(PANE_NAME_SUFFIX_007.as_bytes());
    deck.send_keys(b"\t");
    deck.send_keys(format!("claude --model {HAIKU_MODEL} --allowedTools Bash").as_bytes());
    let (submit_col, submit_row) = deck.wait_for_in_grid("[Submit]");
    deck.click(submit_col, submit_row);

    assert!(
        deck.wait_for_grid_string_within("? for shortcuts", Duration::from_secs(120)),
        "the genuine interactive Claude prompt never became ready:\n{}",
        deck.snapshot_grid()
    );

    // Never send a prompt: the agent sits at its own idle prompt, exactly as
    // a user who opened a pane and stepped away would leave it.

    let root_pid = std::process::id() as i32;

    // Make sure the agent really has live children before sampling — an
    // agent with none proves nothing here (PRD #386 M6c). MCP servers take a
    // few seconds to come up after the prompt itself turns interactive, so
    // poll rather than assume they are already there.
    // Decision 21: bounded polling only, never a raw sleep, inside an
    // `e2e_*.rs` body — `common::wait_until` owns the actual `sleep`. Interior
    // mutability lets the `Fn` closure stash what it found on the iteration
    // that finally succeeds.
    let claude_pid_cell: std::cell::Cell<Option<i32>> = std::cell::Cell::new(None);
    let children_argv_cell: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());
    // Only a child seen in two samples at least `LASTING` apart counts. Claude
    // Code starts short-lived processes at boot (`ssh … git@github.com`,
    // `dpkg-query --search`, `git` fetches), and a precondition satisfied by one
    // of those died before the sample below, ~3 s and a dashboard switch later,
    // and failed the run about half the time.
    const LASTING: Duration = Duration::from_secs(5);
    let earlier_children: std::cell::RefCell<Option<(std::time::Instant, Vec<i32>)>> =
        std::cell::RefCell::new(None);
    let found_children = common::wait_until(Duration::from_secs(30), || {
        // Issue #862: this test's own pid as the sample's root — see the same
        // note in `status/shell-activity/006` above for why that is the root
        // that makes the deck's whole subtree's argv available here.
        let Some(table) = process_table(&[root_pid]) else {
            return false;
        };
        // Read every descendant's argv here rather than through the sampler,
        // which reads only session-boundary descendants of its root. The pane's
        // Claude leads a session on the pane's own terminal, and since issue
        // #1493 such a nested terminal is not a boundary, so the sampler no
        // longer reads its command line.
        let descendant_pids: Vec<i32> = descendants(&table, root_pid)
            .into_iter()
            .map(|p| p.pid)
            .collect();
        let Some(claude_row_pid) = command_lines_of(&descendant_pids)
            .into_iter()
            .find(|(_, argv)| argv.contains("claude") && argv.contains("--allowedTools"))
            .map(|(pid, _)| pid)
        else {
            return false;
        };
        // Same as in `006`: the agent's own children share its session, so they
        // are below its boundary and the sampler never read their argv.
        let child_pids: Vec<i32> = descendants(&table, claude_row_pid)
            .into_iter()
            .map(|p| p.pid)
            .collect();
        let now = std::time::Instant::now();
        let lasting: Vec<i32> = match earlier_children.borrow().as_ref() {
            Some((at, earlier)) if now.duration_since(*at) >= LASTING => child_pids
                .iter()
                .copied()
                .filter(|pid| earlier.contains(pid))
                .collect(),
            _ => Vec::new(),
        };
        if lasting.is_empty() {
            let mut earlier = earlier_children.borrow_mut();
            if earlier
                .as_ref()
                .is_none_or(|(at, _)| now.duration_since(*at) >= LASTING)
            {
                *earlier = Some((now, child_pids));
            }
            return false;
        }
        let children: Vec<String> = command_lines_of(&lasting).into_values().collect();
        if children.is_empty() {
            return false;
        }
        claude_pid_cell.set(Some(claude_row_pid));
        *children_argv_cell.borrow_mut() = children;
        true
    });
    // A precondition of the host, not an assertion about the deck: an agent
    // with no lasting children proves nothing about the no-false-positive
    // claim, and where Claude Code has no MCP server configured (and, on Linux,
    // no `caffeinate`) it often has none. `DOT_AGENT_DECK_REQUIRE_REAL_E2E=1`
    // turns this skip into a failure.
    skip_unless!(if found_children {
        Ok(())
    } else {
        Err(
            "the real Claude pane grew no child that lasted 5 s within 30 s (no MCP server \
             configured, no caffeinate) — an agent with no children proves nothing about the \
             no-false-positive claim"
                .to_string(),
        )
    });
    let claude_pid = claude_pid_cell
        .get()
        .expect("wait_until reported success so claude_pid_cell must be set");
    let children_argv = children_argv_cell.into_inner();
    eprintln!(
        "shell-activity-007: real Claude agent pid {claude_pid} has {} live children before the \
         sample: {children_argv:?}",
        children_argv.len()
    );

    // Margin past the daemon's 500ms shell-activity poll, so several poll
    // cycles have had a chance to run against this live, children-bearing
    // table before the sample.
    common::wait_until(Duration::from_secs(3), || false);

    deck.send_keys(b"\x04");
    deck.wait_for_string("Dir:");

    assert!(
        deck.wait_for_grid_string_within("Idle", Duration::from_secs(5)),
        "the pane's badge did not read Idle with live MCP servers/caffeinate as children — a \
         false positive that would pin the pane at Working forever, which the PRD's Risks \
         section calls worse than the stale Idle this mechanism replaces:\n{}",
        deck.snapshot_grid()
    );
    assert!(
        !deck.snapshot_grid().contains("Working"),
        "the pane's badge read Working alongside Idle — an inconsistent render:\n{}",
        deck.snapshot_grid()
    );

    // Independent oracle, at (approximately) the same moment: re-sample the
    // real process table, confirm the children are STILL alive (not just
    // before the badge check), and run the descendant-scan classifier
    // directly against this live table — the M2 fixture claim proven against
    // a live process table rather than a captured one.
    // Issue #862: `claude_pid` is the root the classifier below is run against,
    // so it is the root this sample must be taken for — that is what makes the
    // command lines classification could consult present, rather than relying on
    // some other root's set happening to cover them. `root_pid` is named too so
    // the walk from it still resolves. The diagnostic listings do not depend on
    // either: they read the argv they need through `command_lines_of`.
    let table =
        process_table(&[root_pid, claude_pid]).expect("process_table() must enumerate on unix");
    let still_alive: Vec<String> = command_lines_of(
        &descendants(&table, claude_pid)
            .into_iter()
            .map(|p| p.pid)
            .collect::<Vec<_>>(),
    )
    .into_values()
    .collect();
    skip_unless!(if still_alive.is_empty() {
        Err(
            "the real Claude agent's children died out between the liveness check and the \
             sample — this run proves nothing about the no-false-positive claim"
                .to_string(),
        )
    } else {
        Ok(())
    });
    eprintln!(
        "shell-activity-007: {} children still alive at the sample point: {still_alive:?}",
        still_alive.len()
    );
    assert_eq!(
        descendant_shell_activity(&table, claude_pid, MEASURED_SHELL_TOOL_SHAPES),
        Some(false),
        "the descendant-scan classifier, run directly against the live process table, must \
         classify this real idle agent as NOT busy — every one of its live children must share \
         its own POSIX session"
    );
}

/// One line per event the agent sent since `since`, for the D2(c) record of
/// what a completion-wake turn reports first (issue #1757).
fn describe_events_since(
    events: &common::EventSub,
    agent_id: &str,
    since: chrono::DateTime<chrono::Utc>,
) -> Vec<String> {
    events
        .snapshot()
        .into_iter()
        .filter(|event| event.agent_id.as_deref() == Some(agent_id) && event.timestamp >= since)
        .map(|event| {
            format!(
                "{} {:?} tool={:?} prompt={:?} background={:?}",
                event.timestamp.format("%H:%M:%S%.3f"),
                event.event_type,
                event.tool_name,
                event
                    .user_prompt
                    .as_deref()
                    .map(|p| p.chars().take(80).collect::<String>()),
                event.background,
            )
        })
        .collect()
}

/// Whether `grid` shows the card settled: Idle, and neither Waiting, a
/// working state nor a background line.
fn card_settled_idle(grid: &str) -> bool {
    grid.contains("Idle")
        && !grid.contains("Waiting")
        && !grid.contains("Background:")
        && !grid.contains("Working")
        && !grid.contains("Thinking")
}

/// Every detached session leader (a session of its own, no controlling
/// terminal) below this test process, with its own and its children's command
/// lines: what the deck's background count is made of. A diagnostic for the
/// count a real agent's card shows.
fn detached_sessions_report() -> Vec<String> {
    let root = std::process::id() as i32;
    let Some(table) = process_table(&[root]) else {
        return vec!["process table unavailable".into()];
    };
    let rows = descendants(&table, root);
    let argv = command_lines_of(&rows.iter().map(|row| row.pid).collect::<Vec<_>>());
    rows.iter()
        .filter(|row| row.session_leader && !row.has_controlling_tty)
        .map(|row| {
            let children: Vec<String> = descendants(&table, row.pid)
                .into_iter()
                .map(|child| {
                    format!(
                        "{} {}",
                        child.pid,
                        argv.get(&child.pid).map_or("?", String::as_str)
                    )
                })
                .collect();
            format!(
                "session {} (ppid {}): {} | children: {children:?}",
                row.pid,
                row.ppid,
                argv.get(&row.pid).map_or("?", String::as_str)
            )
        })
        .collect()
}

/// Once the awaited command has exited: the card must leave Waiting for Idle
/// with no background line, then — D2(c), issue #1757 — whether the agent
/// starts a completion-wake turn to report the finished command is watched for
/// 45 s past the settle and printed with every event since `running_at`, and
/// the card must end Idle either way.
///
/// `running_at` is a watermark the caller took while the command still ran
/// (just before checking that the sentinel is absent, so it precedes the
/// exit), so a wake the agent sent between the exit and this helper noticing the
/// sentinel is still in the retained interval; the subscription keeps every
/// event, and this only filters by that watermark. The sentinel's observation
/// time is printed too: it is when the poll saw the file, not when the
/// command exited.
fn settle_after_exit(
    deck: &TuiDeck,
    events: &common::EventSub,
    agent_id: &str,
    label: &str,
    running_at: chrono::DateTime<chrono::Utc>,
) {
    let sentinel_seen_at = chrono::Utc::now();
    let settled = deck.wait_for_grid_predicate_within(Duration::from_secs(120), card_settled_idle);
    let after = describe_events_since(events, agent_id, running_at);
    assert!(
        settled,
        "the card must leave Waiting and settle on Idle with no background line once the \
         command it was waiting on has exited; events since the command was last seen \
         running: {after:#?}\n{}",
        deck.snapshot_grid()
    );
    // A completion-wake turn shows up as an agent-sent event after the exit:
    // a Thinking (prompt-carrying or not), a tool call or a compaction. Looked
    // for from the watermark, which precedes the exit.
    let woke = events.try_wait_for(
        |event| {
            event.agent_id.as_deref() == Some(agent_id)
                && event.timestamp >= running_at
                && matches!(
                    event.event_type,
                    EventType::Thinking | EventType::ToolStart | EventType::Compacting
                )
        },
        Duration::from_secs(45),
    );
    if let Some(wake) = &woke {
        events.wait_for(
            |event| {
                event.agent_id.as_deref() == Some(agent_id)
                    && event.event_type == EventType::Idle
                    && event.timestamp >= wake.timestamp
            },
            Duration::from_secs(120),
        );
    }
    let after = describe_events_since(events, agent_id, running_at);
    let wake_seen = woke.as_ref().map_or_else(
        || "not seen within 45s of the settle".to_string(),
        |wake| format!("STARTED ({:?} at {})", wake.event_type, wake.timestamp),
    );
    eprintln!(
        "{}",
        common::redact_credentials_for_output(&format!(
            "{label} D2(c): completion-wake turn {wake_seen}; command last seen running at \
             {running_at}, sentinel observed at {sentinel_seen_at} (observation, not exit, \
             time); events since the command was last seen running ({}):\n{}",
            after.len(),
            after.join("\n")
        ))
    );
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(30), card_settled_idle),
        "the card must end Idle with no background line after the command exited; events \
         since the command was last seen running: {after:#?}\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Start real interactive Haiku Claude through Ctrl+N with trust/onboarding seeded and ask for one Bash run_in_background command that pings for about a minute and then touches a uniquely named sentinel, ending the turn without waiting. After its native Stop the rendered card reads Waiting with `Background: 1 command` while the sentinel is still absent; once the command exits on its own and writes the sentinel, the card settles on Idle with the background line gone (after any turn Claude Code starts to report the finished command).
#[spec("status/waiting/008")]
#[test]
fn status_waiting_008_real_claude_background_command_reads_waiting_until_it_exits() {
    skip_unless!(common::check_claude_available());
    const SENTINEL: &str = "waiting-008-done-5b1e07c2.txt";
    let (deck, events, agent_id) = background_live_fixture("waiting-008-haiku");
    let sentinel_path = deck
        .workdir()
        .canonicalize()
        .expect("absolute fixture directory")
        .join(SENTINEL);
    // `ping`, not `sleep`: Claude Code blocks a long `sleep` at the tool layer
    // (PRD #386). Sixty pings leave about a minute for the Stop and the
    // Waiting check before the command exits. The sentinel is named relative
    // to the fixture directory, where Bash runs: an absolute path's length
    // varies with the temp root, and where it wraps in Claude Code's input it
    // split the sentinel the prompt helper looks for across two rows (first
    // run, 2026-11-10: `PROMPT NOT DELIVERED`).
    let prompt = format!(
        "Use Bash exactly once as your first action, with run_in_background=true, to execute exactly: ping -c 60 127.0.0.1 > /dev/null && touch {SENTINEL} . Do not use timeout. Do not call TaskOutput, wait, inspect or stop the command. Immediately finish your turn with the single word STARTED after Bash returns the background task id."
    );
    let submitted = deck.submit_claude_prompt(&events, &agent_id, &prompt, SENTINEL);
    events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&agent_id)
                && event.event_type == EventType::ToolStart
                && event.tool_name.as_deref() == Some("Bash")
                && event.timestamp >= submitted.timestamp
        },
        Duration::from_secs(90),
    );
    events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&agent_id)
                && event.event_type == EventType::Idle
                && event.timestamp >= submitted.timestamp
        },
        Duration::from_secs(90),
    );
    deck.send_keys(b"\x04");
    deck.wait_for_string("Dir:");
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(20), |grid| grid
            .contains("Waiting")
            && grid.contains("Background: 1 command")
            && !grid.contains("Working")),
        "the turn that started the command ended while it runs, so the card must read Waiting \
         with its background line:\n{}",
        deck.snapshot_grid()
    );
    // The watermark the completion-wake observation keeps events from, taken
    // before the sentinel is found absent below, so it precedes the exit.
    let running_at = chrono::Utc::now();
    assert!(
        !sentinel_path.exists(),
        "the Waiting card was only checked once the command had already finished — the run \
         proves nothing about Waiting while it runs"
    );

    assert!(
        common::wait_for_path(&sentinel_path, Duration::from_secs(120)),
        "the background command never finished on its own:\n{}",
        deck.snapshot_grid()
    );
    settle_after_exit(&deck, &events, &agent_id, "status-waiting-008", running_at);
}

/// Scenario: Start real interactive Haiku Claude through Ctrl+N with trust/onboarding seeded and ask for two Bash run_in_background commands in one turn: a short ping that touches one uniquely named sentinel and a long one that touches another, ending the turn without waiting. After its native Stop the card reads Waiting with `Background: 2 commands`; when the short one finishes, Claude Code opens a turn of its own with a `<task-notification>` prompt and ends it, and the card still reads Waiting with `Background: 1 command` while the long command runs; once the long one exits the card settles on Idle (issue #2505).
#[spec("status/waiting/008")]
#[test]
fn status_waiting_008_real_claude_task_notification_turn_keeps_waiting() {
    skip_unless!(common::check_claude_available());
    const SHORT: &str = "waiting-008-short-3e9a51d4.txt";
    const LONG: &str = "waiting-008-long-a07c6b2e.txt";
    let (deck, events, agent_id) = background_live_fixture("waiting-008-wake");
    let workdir = deck
        .workdir()
        .canonicalize()
        .expect("absolute fixture directory");
    let (short_path, long_path) = (workdir.join(SHORT), workdir.join(LONG));
    // Twenty pings leave the Stop and the first Waiting check room before
    // the short command ends; 150 leave the wake turn room before the long
    // one does.
    let prompt = format!(
        "Use Bash exactly twice, as your first two actions, each with run_in_background=true. First execute exactly: ping -c 20 127.0.0.1 > /dev/null && touch {SHORT} . Then execute exactly: ping -c 150 127.0.0.1 > /dev/null && touch {LONG} . Do not use timeout. Do not call TaskOutput, wait, inspect or stop either command. Immediately finish your turn with the single word STARTED after both background task ids are returned. Later, when you are told a background command completed, reply only with the word NOTED and use no tools."
    );
    let submitted = deck.submit_claude_prompt(&events, &agent_id, &prompt, LONG);
    events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&agent_id)
                && event.event_type == EventType::Idle
                && event.timestamp >= submitted.timestamp
        },
        Duration::from_secs(120),
    );
    let first_stop = chrono::Utc::now();
    deck.send_keys(b"\x04");
    deck.wait_for_string("Dir:");
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(20), |grid| grid
            .contains("Waiting")
            && grid.contains("Background: 2 commands")),
        "the turn that started both commands ended while they run, so the card must read \
         Waiting with both counted; events: {:#?}\n{}",
        describe_events_since(&events, &agent_id, submitted.timestamp),
        deck.snapshot_grid()
    );
    assert!(
        !short_path.exists(),
        "the short command finished before the first Waiting check; the run proves nothing"
    );

    // The short command ends; Claude Code opens a turn to report it.
    assert!(
        common::wait_for_path(&short_path, Duration::from_secs(90)),
        "the short background command never finished:\n{}",
        deck.snapshot_grid()
    );
    let wake = events
        .try_wait_for(
            |event| {
                event.agent_id.as_deref() == Some(&agent_id)
                    && event.event_type == EventType::Thinking
                    && event.timestamp >= first_stop
                    && event
                        .user_prompt
                        .as_deref()
                        .is_some_and(|p| p.trim_start().starts_with("<task-notification>"))
            },
            Duration::from_secs(60),
        )
        .unwrap_or_else(|| {
            panic!(
                "PRECONDITION NOT MET: Claude Code opened no <task-notification> turn after the \
                 short command finished; events: {:#?}\n{}",
                describe_events_since(&events, &agent_id, first_stop),
                deck.snapshot_grid()
            )
        });
    events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&agent_id)
                && event.event_type == EventType::Idle
                && event.timestamp >= wake.timestamp
        },
        Duration::from_secs(90),
    );
    let wake_ended = chrono::Utc::now();
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(20), |grid| grid
            .contains("Waiting")
            && grid.contains("Background: 1 command")),
        "the task-notification turn ended while the long command started earlier in its chain \
         still runs, so the card must still read Waiting; events: {:#?}\n{}",
        describe_events_since(&events, &agent_id, first_stop),
        deck.snapshot_grid()
    );
    // Held, not a passing glimpse: asserted on every redraw for three
    // seconds, past the sampling grace after the turn's end.
    deck.wait_until_grid_then_hold(
        "Waiting held after the task-notification turn, while the long command still runs",
        Duration::from_secs(3),
        |grid| grid.contains("Waiting") && grid.contains("Background: 1 command"),
    );
    assert!(
        !long_path.exists(),
        "the long command finished before the post-wake Waiting check; the run proves nothing"
    );

    assert!(
        common::wait_for_path(&long_path, Duration::from_secs(240)),
        "the long background command never finished:\n{}",
        deck.snapshot_grid()
    );
    settle_after_exit(
        &deck,
        &events,
        &agent_id,
        "status-waiting-008-wake",
        wake_ended,
    );
}

/// Scenario: Start real interactive Haiku Claude through Ctrl+N with trust/onboarding seeded and ask for one long Bash run_in_background command that touches a uniquely named sentinel, ending the turn without waiting. After its native Stop the card reads Waiting with `Background: 1 command`; the deck then posts it a message, Claude Code opens a turn for it that the daemon labels `✉ <subject>`, the agent answers without tools and ends the turn, and the card still reads Waiting while the command runs; once the command exits the card settles on Idle (issue #2888).
#[spec("status/waiting/008")]
#[test]
fn status_waiting_008_real_claude_deck_message_turn_keeps_waiting() {
    skip_unless!(common::check_claude_available());
    const LONG: &str = "waiting-008-message-4c2d9e17.txt";
    // `post_message_on`'s subject, which the daemon labels the turn with.
    const SUBJECT: &str = "task";
    let (deck, events, agent_id) = background_live_fixture("waiting-008-message");
    let long_path = deck
        .workdir()
        .canonicalize()
        .expect("absolute fixture directory")
        .join(LONG);
    // 150 pings leave the message's turn room before the command ends.
    let prompt = format!(
        "Use Bash exactly once as your first action, with run_in_background=true, to execute exactly: ping -c 150 127.0.0.1 > /dev/null && touch {LONG} . Do not use timeout. Do not call TaskOutput, wait, inspect or stop the command. Immediately finish your turn with the single word STARTED after Bash returns the background task id. Later, when you receive a dot-agent-deck message or are told a background command completed, reply only with the word NOTED and use no tools."
    );
    let submitted = deck.submit_claude_prompt(&events, &agent_id, &prompt, LONG);
    events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&agent_id)
                && event.event_type == EventType::Idle
                && event.timestamp >= submitted.timestamp
        },
        Duration::from_secs(120),
    );
    let first_stop = chrono::Utc::now();
    deck.send_keys(b"\x04");
    deck.wait_for_string("Dir:");
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(20), |grid| grid
            .contains("Waiting")
            && grid.contains("Background: 1 command")),
        "the turn that started the command ended while it runs, so the card must read Waiting; \
         events: {:#?}\n{}",
        describe_events_since(&events, &agent_id, submitted.timestamp),
        deck.snapshot_grid()
    );

    // The deck posts the agent a message, as an orchestrator's would arrive.
    let pane_id = common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|record| record.id == agent_id)
        .and_then(|record| record.pane_id_env)
        .expect("the agent's pane id");
    common::post_message_on(
        deck.attach_socket_path(),
        &pane_id,
        &agent_id,
        "Are you still waiting on your background command? Reply only with the word NOTED and \
         use no tools.",
    )
    .expect("post the deck message");
    let message_turn = events
        .try_wait_for(
            |event| {
                event.agent_id.as_deref() == Some(&agent_id)
                    && event.event_type == EventType::Thinking
                    && event.timestamp >= first_stop
                    && event.user_prompt.as_deref() == Some(format!("✉ {SUBJECT}").as_str())
            },
            Duration::from_secs(90),
        )
        .unwrap_or_else(|| {
            panic!(
                "PRECONDITION NOT MET: no turn labelled as the deck message opened; events: \
                 {:#?}\n{}",
                describe_events_since(&events, &agent_id, first_stop),
                deck.snapshot_grid()
            )
        });
    events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&agent_id)
                && event.event_type == EventType::Idle
                && event.timestamp >= message_turn.timestamp
        },
        Duration::from_secs(90),
    );
    let message_ended = chrono::Utc::now();
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(20), |grid| grid
            .contains("Waiting")
            && grid.contains("Background: 1 command")),
        "the deck message's turn ended while the command started before it still runs, so the \
         card must still read Waiting; events: {:#?}\n{}",
        describe_events_since(&events, &agent_id, first_stop),
        deck.snapshot_grid()
    );
    // Held, not a passing glimpse: asserted on every redraw for three
    // seconds, past the sampling grace after the turn's end.
    deck.wait_until_grid_then_hold(
        "Waiting held after the deck message's turn, while the command still runs",
        Duration::from_secs(3),
        |grid| grid.contains("Waiting") && grid.contains("Background: 1 command"),
    );
    assert!(
        !long_path.exists(),
        "the command finished before the post-message Waiting check; the run proves nothing"
    );

    assert!(
        common::wait_for_path(&long_path, Duration::from_secs(240)),
        "the background command never finished:\n{}",
        deck.snapshot_grid()
    );
    settle_after_exit(
        &deck,
        &events,
        &agent_id,
        "status-waiting-008-message",
        message_ended,
    );
}

/// Scenario: Start real interactive Haiku Claude through Ctrl+N with trust/onboarding seeded and ask for one long Bash run_in_background command that touches a uniquely named sentinel, then a ScheduleWakeup in 60 seconds, ending the turn without waiting. After its native Stop the card reads Waiting with `Background: 1 command`; about a minute later Claude Code opens a turn with the scheduled prompt and ends it, and the card still reads Waiting while the command runs; once the command exits the card settles on Idle (issue #2846).
#[spec("status/waiting/030")]
#[test]
fn status_waiting_030_real_claude_scheduled_wakeup_turn_keeps_waiting() {
    skip_unless!(common::check_claude_available());
    const SENTINEL: &str = "waiting-030-done-c41f7e90.txt";
    const WAKE: &str = "WAKE-030 reply NOTED";
    let (deck, events, agent_id) =
        background_live_fixture_allowing("waiting-030-haiku", "Bash ScheduleWakeup ToolSearch");
    let sentinel_path = deck
        .workdir()
        .canonicalize()
        .expect("absolute fixture directory")
        .join(SENTINEL);
    // The shortest wake-up Claude Code takes is 60 seconds, and it fires on a
    // whole minute, so up to about two minutes after the call; 170 pings leave
    // the wake-up's turn and the checks after it room.
    let prompt = format!(
        "First use Bash once with run_in_background=true to execute exactly: ping -c 170 127.0.0.1 > /dev/null && touch {SENTINEL} . Then call ScheduleWakeup once with delaySeconds=60, noop=false, reason='probe' and prompt='{WAKE}' (if it is not loaded, load it with ToolSearch query select:ScheduleWakeup). Do not wait for, inspect or stop the command. Then end your turn with the word STARTED. On any later prompt reply only NOTED and use no tools."
    );
    let submitted = deck.submit_claude_prompt(&events, &agent_id, &prompt, SENTINEL);
    let reads_waiting =
        |grid: &str| grid.contains("● Waiting") && grid.contains("Background: 1 command");
    let turn_ended_after = |since: chrono::DateTime<chrono::Utc>| {
        events.wait_for(
            |event| {
                event.agent_id.as_deref() == Some(&agent_id)
                    && event.event_type == EventType::Idle
                    && event.timestamp >= since
            },
            Duration::from_secs(120),
        );
    };
    turn_ended_after(submitted.timestamp);
    deck.send_keys(b"\x04");
    deck.wait_for_string("Dir:");
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(20), reads_waiting),
        "the turn that started the command ended while it runs, so the card must read Waiting; \
         events: {:#?}\n{}",
        describe_events_since(&events, &agent_id, submitted.timestamp),
        deck.snapshot_grid()
    );

    // The wake-up fires: Claude Code opens a turn with exactly that prompt.
    let wake = events
        .try_wait_for(
            |event| {
                event.agent_id.as_deref() == Some(&agent_id)
                    && event.event_type == EventType::Thinking
                    && event.user_prompt.as_deref() == Some(WAKE)
            },
            Duration::from_secs(150),
        )
        .unwrap_or_else(|| {
            panic!(
                "PRECONDITION NOT MET: the scheduled wake-up opened no turn; events: {:#?}\n{}",
                describe_events_since(&events, &agent_id, submitted.timestamp),
                deck.snapshot_grid()
            )
        });
    turn_ended_after(wake.timestamp);
    let wake_ended = chrono::Utc::now();
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(10), reads_waiting),
        "the scheduled turn ended while the command the agent waits for still runs, so the card \
         must still read Waiting; events: {:#?}\n{}",
        describe_events_since(&events, &agent_id, submitted.timestamp),
        deck.snapshot_grid()
    );
    // Held, not a passing glimpse: past the sampling grace after the turn's end.
    deck.wait_until_grid_then_hold(
        "Waiting held after the scheduled turn, while the command still runs",
        Duration::from_secs(3),
        reads_waiting,
    );
    assert!(
        !sentinel_path.exists(),
        "the command finished before the post-wake Waiting check; the run proves nothing"
    );

    assert!(
        common::wait_for_path(&sentinel_path, Duration::from_secs(200)),
        "the background command never finished:\n{}",
        deck.snapshot_grid()
    );
    settle_after_exit(&deck, &events, &agent_id, "status-waiting-030", wake_ended);
}

/// Launch real interactive OpenCode on the harness's cheap test model through
/// Ctrl+N under the agent name `name`, and wait until its composer takes a
/// prompt. Returns the deck, its event subscription and the agent's id.
fn opencode_background_fixture(name: &str) -> (TuiDeck, common::EventSub, String) {
    let deck = TuiDeck::builder()
        .with_pty_size(180, 45)
        // Above the harness's 300s default and the self-wake case's 480s
        // nextest window (`.config/nextest.toml`), so a slow run reaches its
        // own assertions instead of losing its daemon (PR #2580 review).
        .with_env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "600")
        .with_imported_opencode_credentials()
        .launch_with_fixture("minimal");
    assert!(deck.wait_for_grid_string_within("No active agents", Duration::from_secs(30)));
    let events = deck.subscribe_events();
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    deck.wait_for_string("┌ New Agent");
    deck.send_keys(b"\x1b[C"); // Issue #2895: the work dir is a git repository, so the form opens on dispatcher; Right → No mode.
    deck.send_keys(b"\t");
    deck.send_keys(name.as_bytes());
    deck.send_keys(b"\t");
    deck.send_keys(common::opencode_interactive_command(false, false, "").as_bytes());
    let (col, row) = deck.wait_for_in_grid("[Submit]");
    deck.click(col, row);
    assert!(
        deck.wait_for_grid_string_within("Ask anything", Duration::from_secs(90))
            && deck.wait_for_grid_string_within(
                common::OPENCODE_SUBMIT_READY,
                Duration::from_secs(45)
            ),
        "interactive OpenCode not ready:\n{}",
        deck.snapshot_grid()
    );
    let agent_id = common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|r| r.display_name.as_deref().is_some_and(|n| n.ends_with(name)))
        .expect("the OpenCode agent's record")
        .id;
    (deck, events, agent_id)
}

/// Type `prompt` into OpenCode's composer, wait until `marker` renders there,
/// submit it, and wait for the turn's first tool call. Returns when the prompt
/// was typed and that tool call's event.
fn submit_opencode_prompt(
    deck: &TuiDeck,
    events: &common::EventSub,
    agent_id: &str,
    prompt: &str,
    marker: &str,
) -> (
    chrono::DateTime<chrono::Utc>,
    dot_agent_deck::event::AgentEvent,
) {
    use dot_agent_deck::event::AgentType;

    let typed_at = chrono::Utc::now();
    deck.send_keys(prompt.as_bytes());
    assert!(
        deck.wait_for_grid_string_within(marker, Duration::from_secs(20)),
        "the prompt never rendered in OpenCode's composer:\n{}",
        deck.snapshot_grid()
    );
    deck.send_keys(b"\r");
    let started = events
        .try_wait_for(
            |event| {
                event.agent_id.as_deref() == Some(agent_id)
                    && event.agent_type == AgentType::OpenCode
                    && event.event_type == EventType::ToolStart
                    && event.timestamp >= typed_at
            },
            Duration::from_secs(120),
        )
        .unwrap_or_else(|| {
            panic!(
                "PROMPT NOT DELIVERED or no tool call: OpenCode made no tool call; events: {:#?}\n{}",
                describe_events_since(events, agent_id, typed_at),
                deck.snapshot_grid()
            )
        });
    (typed_at, started)
}

/// Scenario: Start real interactive OpenCode on the harness's cheap test model through Ctrl+N and ask it to run one shell command with the shell tool's background option — a minute of pings, then touching a uniquely named sentinel — and to end its turn at once. After OpenCode's idle report the rendered card reads Waiting with `Background: 1 command` while the sentinel is still absent; once the command exits on its own and writes the sentinel, the card settles on Idle with the background line gone (after any turn OpenCode starts to report the finished command). On OpenCode 2.3 or later the command must have run under OpenCode's process daemon (`opencode-pty daemon`), which is still running when the card settles on Idle.
#[spec("status/waiting/009")]
#[test]
fn status_waiting_009_real_opencode_background_command_reads_waiting_until_it_exits() {
    skip_unless!(common::check_opencode_available());
    // The shell tool's `background` option exists only from OpenCode 2.
    skip_unless!(common::require_opencode_major(2));
    const SENTINEL: &str = "waiting-009-done-8c4d2a91.txt";
    let (deck, events, agent_id) = opencode_background_fixture("waiting-009-opencode");
    let sentinel_path = deck.workdir().join(SENTINEL);
    // A relative path: the command runs in the fixture directory, and a path
    // outside it would make OpenCode ask an external-directory question first.
    let prompt = format!(
        "Use your shell tool exactly once as your first action, with background set to true, to run exactly: ping -c 60 127.0.0.1 > /dev/null && touch {SENTINEL} . Do not wait for it, poll it, read its output or stop it. As soon as the tool returns, finish your turn by replying with the single word STARTED."
    );
    let (typed_at, started) = submit_opencode_prompt(&deck, &events, &agent_id, &prompt, SENTINEL);
    events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&agent_id)
                && event.event_type == EventType::Idle
                && event.timestamp >= started.timestamp
        },
        Duration::from_secs(120),
    );
    deck.send_keys(b"\x04");
    deck.wait_for_string("Dir:");
    let waiting = deck.wait_for_grid_predicate_within(Duration::from_secs(20), |grid| {
        grid.contains("Waiting") && grid.contains("Background: 1 command")
    });
    let sessions = detached_sessions_report();
    eprintln!(
        "status-waiting-009: detached sessions at the Waiting check ({}):\n{}",
        sessions.len(),
        sessions.join("\n")
    );
    assert!(
        waiting,
        "the turn that started the command ended while it runs, so the card must read Waiting \
         with its background line; detached sessions: {sessions:#?}; events: {:#?}\n{}",
        describe_events_since(&events, &agent_id, typed_at),
        deck.snapshot_grid()
    );
    // Issue #2441: from OpenCode 2.3 the command runs under OpenCode's process
    // daemon (`opencode-pty daemon`, in a session of its own, alive for the
    // rest of the agent's life), and the card above counted exactly one
    // command while it runs. Asserted, so a run on 2.3 proves it exercised the
    // daemon rather than passing on a tree without one; the Idle the card must
    // reach below, with the daemon still alive, is the issue's symptom.
    if common::opencode_test_version().is_ok_and(|version| version >= (2, 3, 0)) {
        assert!(
            sessions
                .iter()
                .any(|session| session.contains("opencode-pty daemon")
                    && session.contains("ping -c 60")),
            "OpenCode 2.3 or later must run the command under its process daemon; detached \
             sessions: {sessions:#?}"
        );
    }
    // The watermark the completion-wake observation keeps events from, taken
    // before the sentinel is found absent below, so it precedes the exit.
    let running_at = chrono::Utc::now();
    assert!(
        !sentinel_path.exists(),
        "the Waiting card was only checked once the command had already finished — the run \
         proves nothing about Waiting while it runs"
    );

    assert!(
        common::wait_for_path(&sentinel_path, Duration::from_secs(120)),
        "the background command never finished on its own:\n{}",
        deck.snapshot_grid()
    );
    settle_after_exit(&deck, &events, &agent_id, "status-waiting-009", running_at);
    if common::opencode_test_version().is_ok_and(|version| version >= (2, 3, 0)) {
        let sessions = detached_sessions_report();
        assert!(
            sessions
                .iter()
                .any(|session| session.contains("opencode-pty daemon")),
            "the card settled on Idle only after OpenCode's process daemon had exited, so the \
             run proves nothing about the daemon being exempt; detached sessions: {sessions:#?}"
        );
    }
}

/// Scenario: Start real interactive OpenCode on the harness's cheap test model through Ctrl+N and ask it to start two shell commands with the shell tool's background option in one turn — a short ping that touches one uniquely named sentinel and a long one that touches another — and to end its turn at once. After OpenCode's idle report the card reads Waiting with `Background: 2 commands`; when the short one finishes, OpenCode starts a turn of its own to report it and ends it, and the card still reads Waiting with `Background: 1 command` while the long command runs; once the long one exits the card settles on Idle (issue #2542).
#[spec("status/waiting/009")]
#[test]
fn status_waiting_009_real_opencode_self_wake_turn_keeps_waiting() {
    skip_unless!(common::check_opencode_available());
    // The shell tool's `background` option exists only from OpenCode 2.
    skip_unless!(common::require_opencode_major(2));
    const SHORT: &str = "waiting-009-short-6d2f8b13.txt";
    const LONG: &str = "waiting-009-long-e41c97a5.txt";
    let (deck, events, agent_id) = opencode_background_fixture("waiting-009-wake");
    let (short_path, long_path) = (deck.workdir().join(SHORT), deck.workdir().join(LONG));
    // Twenty pings leave the turn's end and the first Waiting check room
    // before the short command ends; 150 leave the wake turn room before the
    // long one does. Relative paths, for the reason
    // `status_waiting_009_real_opencode_background_command_reads_waiting_until_it_exits`
    // gives.
    let prompt = format!(
        "Use your shell tool exactly twice, as your first two actions, each with background set to true. First run exactly: ping -c 20 127.0.0.1 > /dev/null && touch {SHORT} . Then run exactly: ping -c 150 127.0.0.1 > /dev/null && touch {LONG} . Do not wait for them, poll them, read their output or stop them. As soon as both tools return, finish your turn by replying with the single word STARTED. Later, when you are told a background command finished, reply only with the word NOTED and use no tools."
    );
    let (typed_at, started) = submit_opencode_prompt(&deck, &events, &agent_id, &prompt, SHORT);
    events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&agent_id)
                && event.event_type == EventType::Idle
                && event.timestamp >= started.timestamp
        },
        Duration::from_secs(120),
    );
    let first_idle = chrono::Utc::now();
    deck.send_keys(b"\x04");
    deck.wait_for_string("Dir:");
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(20), |grid| grid
            .contains("Waiting")
            && grid.contains("Background: 2 commands")),
        "the turn that started both commands ended while they run, so the card must read \
         Waiting with both counted; detached sessions: {:#?}; events: {:#?}\n{}",
        detached_sessions_report(),
        describe_events_since(&events, &agent_id, typed_at),
        deck.snapshot_grid()
    );
    assert!(
        !short_path.exists(),
        "the short command finished before the first Waiting check; the run proves nothing"
    );

    // The short command ends; OpenCode starts a turn by itself to report it,
    // which the deck sees as a `Thinking` with no prompt (measured on 2.2.7).
    assert!(
        common::wait_for_path(&short_path, Duration::from_secs(90)),
        "the short background command never finished:\n{}",
        deck.snapshot_grid()
    );
    let wake = events
        .try_wait_for(
            |event| {
                event.agent_id.as_deref() == Some(&agent_id)
                    && event.event_type == EventType::Thinking
                    && event.timestamp >= first_idle
                    && event.user_prompt.is_none()
            },
            Duration::from_secs(60),
        )
        .unwrap_or_else(|| {
            panic!(
                "PRECONDITION NOT MET: OpenCode started no turn of its own after the short \
                 command finished; events: {:#?}\n{}",
                describe_events_since(&events, &agent_id, first_idle),
                deck.snapshot_grid()
            )
        });
    events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&agent_id)
                && event.event_type == EventType::Idle
                && event.timestamp >= wake.timestamp
        },
        Duration::from_secs(90),
    );
    let wake_ended = chrono::Utc::now();
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(20), |grid| grid
            .contains("Waiting")
            && grid.contains("Background: 1 command")),
        "OpenCode's own turn ended while the long command started earlier in its chain still \
         runs, so the card must still read Waiting; events: {:#?}\n{}",
        describe_events_since(&events, &agent_id, first_idle),
        deck.snapshot_grid()
    );
    // Held, not a passing glimpse: asserted on every redraw for three
    // seconds, past the sampling grace after the turn's end.
    deck.wait_until_grid_then_hold(
        "Waiting held after OpenCode's own turn, while the long command still runs",
        Duration::from_secs(3),
        |grid| grid.contains("Waiting") && grid.contains("Background: 1 command"),
    );
    assert!(
        !long_path.exists(),
        "the long command finished before the post-wake Waiting check; the run proves nothing"
    );

    assert!(
        common::wait_for_path(&long_path, Duration::from_secs(240)),
        "the long background command never finished:\n{}",
        deck.snapshot_grid()
    );
    settle_after_exit(
        &deck,
        &events,
        &agent_id,
        "status-waiting-009-wake",
        wake_ended,
    );
}

/// Scenario: Start real interactive OpenCode on the harness's cheap test model through Ctrl+N and ask it to start one long shell command with the shell tool's background option, touching a uniquely named sentinel when it ends, and to end its turn at once. After OpenCode's idle report the card reads Waiting with `Background: 1 command`; the deck then posts it a message, OpenCode takes it into a turn that the agent answers without tools and ends, and the card still reads Waiting while the command runs; once the command exits the card settles on Idle (issue #2888).
#[spec("status/waiting/009")]
#[test]
fn status_waiting_009_real_opencode_deck_message_turn_keeps_waiting() {
    skip_unless!(common::check_opencode_available());
    // The shell tool's `background` option exists only from OpenCode 2.
    skip_unless!(common::require_opencode_major(2));
    const LONG: &str = "waiting-009-message-9b3e5c27.txt";
    let (deck, events, agent_id) = opencode_background_fixture("waiting-009-message");
    let long_path = deck.workdir().join(LONG);
    // 150 pings leave the message's turn room before the command ends. A
    // relative path, for the reason
    // `status_waiting_009_real_opencode_background_command_reads_waiting_until_it_exits`
    // gives.
    let prompt = format!(
        "Use your shell tool exactly once, as your first action, with background set to true, to run exactly: ping -c 150 127.0.0.1 > /dev/null && touch {LONG} . Do not wait for it, poll it, read its output or stop it. As soon as the tool returns, finish your turn by replying with the single word STARTED. Later, when you receive a dot-agent-deck message or are told a background command finished, reply only with the word NOTED and use no tools."
    );
    let (typed_at, started) = submit_opencode_prompt(&deck, &events, &agent_id, &prompt, LONG);
    events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&agent_id)
                && event.event_type == EventType::Idle
                && event.timestamp >= started.timestamp
        },
        Duration::from_secs(120),
    );
    deck.send_keys(b"\x04");
    deck.wait_for_string("Dir:");
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(20), |grid| grid
            .contains("Waiting")
            && grid.contains("Background: 1 command")),
        "the turn that started the command ended while it runs, so the card must read Waiting; \
         detached sessions: {:#?}; events: {:#?}\n{}",
        detached_sessions_report(),
        describe_events_since(&events, &agent_id, typed_at),
        deck.snapshot_grid()
    );

    // The deck posts the agent a message, as an orchestrator's would arrive.
    let posted_at = chrono::Utc::now();
    let pane_id = common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|record| record.id == agent_id)
        .and_then(|record| record.pane_id_env)
        .expect("the agent's pane id");
    common::post_message_on(
        deck.attach_socket_path(),
        &pane_id,
        &agent_id,
        "Are you still waiting on your background command? Reply only with the word NOTED and \
         use no tools.",
    )
    .expect("post the deck message");
    let message_turn = events
        .try_wait_for(
            |event| {
                event.agent_id.as_deref() == Some(&agent_id)
                    && event.event_type == EventType::Thinking
                    && event.timestamp >= posted_at
            },
            Duration::from_secs(90),
        )
        .unwrap_or_else(|| {
            panic!(
                "PRECONDITION NOT MET: OpenCode opened no turn for the deck message; events: \
                 {:#?}\n{}",
                describe_events_since(&events, &agent_id, posted_at),
                deck.snapshot_grid()
            )
        });
    events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&agent_id)
                && event.event_type == EventType::Idle
                && event.timestamp >= message_turn.timestamp
        },
        Duration::from_secs(90),
    );
    let message_ended = chrono::Utc::now();
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(20), |grid| grid
            .contains("Waiting")
            && grid.contains("Background: 1 command")),
        "the deck message's turn ended while the command started before it still runs, so the \
         card must still read Waiting; events: {:#?}\n{}",
        describe_events_since(&events, &agent_id, posted_at),
        deck.snapshot_grid()
    );
    // Held, not a passing glimpse: asserted on every redraw for three
    // seconds, past the sampling grace after the turn's end.
    deck.wait_until_grid_then_hold(
        "Waiting held after the deck message's turn, while the command still runs",
        Duration::from_secs(3),
        |grid| grid.contains("Waiting") && grid.contains("Background: 1 command"),
    );
    assert!(
        !long_path.exists(),
        "the command finished before the post-message Waiting check; the run proves nothing"
    );

    assert!(
        common::wait_for_path(&long_path, Duration::from_secs(240)),
        "the background command never finished:\n{}",
        deck.snapshot_grid()
    );
    settle_after_exit(
        &deck,
        &events,
        &agent_id,
        "status-waiting-009-message",
        message_ended,
    );
}

/// Codex's empty-composer placeholder — see `CODEX_COMPOSER_READY` in
/// `tests/e2e_codex_hooks.rs` for why it is a sound readiness gate.
const CODEX_COMPOSER_READY: &str = "Ask Codex to do anything";

/// The footer Codex shows while it holds a submit for its own startup — see
/// `CODEX_STARTUP_HOLD` in `tests/e2e_codex_hooks.rs`.
const CODEX_STARTUP_HOLD: &str = "Waiting for startup";

/// Scenario: Start real interactive Codex on the harness's cheap test model through Ctrl+N and ask it to start one command with its exec tool and a short yield, so the command keeps running in a Codex background terminal — a minute of sleep, then touching a uniquely named sentinel — and to end its turn at once. After Codex's Stop the rendered card reads Waiting with `Background: 1 command` while the sentinel is still absent; once the command exits on its own and writes the sentinel, the card settles on Idle with the background line gone (after any turn Codex starts to report the finished command).
#[spec("status/waiting/024")]
#[test]
fn status_waiting_024_real_codex_background_command_reads_waiting_until_it_exits() {
    codex_background_command_reads_waiting_until_it_exits(false);
}

/// Scenario: The same as the direct case, with Codex started by a shell command line (`sh -c 'exec codex …'`) in a pane declared as Codex, so Codex starts its home's shared app-server daemon. Before any prompt the card reads Idle and stays Idle while Codex waits at its empty input box (issue #2950); then one background command reads Waiting with `Background: 1 command`, and Idle once it exits.
#[spec("status/waiting/024")]
#[test]
fn status_waiting_024_real_codex_through_a_launcher_reads_idle_then_waiting() {
    codex_background_command_reads_waiting_until_it_exits(true);
}

/// Stops the app-server daemon a launcher-started Codex left in the test's own
/// Codex home. Codex detaches it on purpose, so it outlives the pane and the
/// deck. A helper process does the killing once its stdin closes, which happens
/// when this is dropped and also when nextest kills the test at its timeout,
/// where no destructor runs; it leads a process group of its own so that kill
/// does not take it too. Matched by that home's path, so no other daemon is
/// touched.
struct CodexDaemonReaper {
    helper: std::process::Child,
}

impl CodexDaemonReaper {
    fn new(deck: &TuiDeck) -> Self {
        use std::os::unix::process::CommandExt as _;
        let packages = deck
            .workdir()
            .join("home/.codex/packages/app-server-daemon/");
        let helper = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(
                r#"cat >/dev/null
ps -A -w -w -o pid=,args= | while read -r pid args; do
    case "$args" in "$1"*) kill -9 "$pid" ;; esac
done"#,
            )
            .arg("codex-daemon-reaper")
            .arg(packages)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn()
            .expect("start the Codex daemon reaper");
        Self { helper }
    }
}

impl Drop for CodexDaemonReaper {
    fn drop(&mut self) {
        drop(self.helper.stdin.take());
        let _ = self.helper.wait();
    }
}

/// The premise of a launcher-started Codex: its home's app-server daemon runs
/// below the deck. Fails the test when it never starts.
fn wait_for_codex_daemon(deck: &TuiDeck) {
    // Codex starts the updater after the server and records its pid here.
    let updater = deck
        .workdir()
        .join("home/.codex/app-server-daemon/daemon-updater.pid");
    let started = common::wait_for_path(&updater, common::load_scaled(Duration::from_secs(20)));
    let sessions = detached_sessions_report();
    assert!(
        started
            && sessions
                .iter()
                .skip(1) // The deck's own daemon, whose line lists every process below it.
                .any(|session| session.contains("--managed-daemon")),
        "premise: a Codex started through a launcher starts its app-server daemon \
         (updater recorded: {started}); detached sessions: {sessions:#?}\n{}",
        deck.snapshot_grid()
    );
}

/// Both cases of `status/waiting/024`: `launched` starts Codex through a shell
/// command line in a pane declared as Codex (what the deck runs for a role with
/// `agent = "codex"`), where it cannot add its embedded-mode arguments. That
/// command carries no `-c` override of its own, because any one of them puts
/// Codex in embedded mode and it would start no app-server daemon.
fn codex_background_command_reads_waiting_until_it_exits(launched: bool) {
    use dot_agent_deck::event::AgentType;

    skip_unless!(common::check_codex_available());
    const NAME: &str = "waiting-024-codex";
    const SENTINEL: &str = "waiting-024-done-3f9a6e17.txt";
    let deck = TuiDeck::builder()
        .with_pty_size(180, 45)
        .with_env("PATH", common::path_with_binary_dir())
        .with_imported_codex_credentials()
        // The launcher case has a 6-minute nextest window
        // (`.config/nextest.toml`); the daemon has to outlive it.
        .with_env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "600")
        .launch_with_fixture("codex-live");
    let _daemons = CodexDaemonReaper::new(&deck);
    assert!(deck.wait_for_grid_string_within("No active agents", Duration::from_secs(30)));
    let sentinel_path = deck.workdir().join(SENTINEL);
    let events = deck.subscribe_events();
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    deck.wait_for_string("┌ New Agent");
    deck.send_keys(b"\x1b[C"); // Issue #2895: the work dir is a git repository, so the form opens on dispatcher; Right → No mode.
    deck.send_keys(b"\t");
    deck.send_keys(NAME.as_bytes());
    deck.send_keys(b"\t");
    let options = format!(
        "--model {} --sandbox workspace-write --ask-for-approval never",
        common::codex_test_model()
    );
    let command = if launched {
        format!("dot-agent-deck wrap --agent codex -- sh -c 'exec codex {options}'")
    } else {
        format!("codex {options} -c 'model_reasoning_effort=\"low\"'")
    };
    deck.send_keys(command.as_bytes());
    let (col, row) = deck.wait_for_in_grid("[Submit]");
    deck.click(col, row);
    assert!(
        deck.wait_for_grid_string_within(CODEX_COMPOSER_READY, Duration::from_secs(90)),
        "interactive Codex not ready:\n{}",
        deck.snapshot_grid()
    );
    let agent_id = common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|r| r.display_name.as_deref().is_some_and(|n| n.ends_with(NAME)))
        .expect("the Codex agent's record")
        .id;
    if launched {
        wait_for_codex_daemon(&deck);
        deck.send_keys(b"\x04");
        deck.wait_for_string("Dir:");
        assert!(
            deck.wait_for_grid_predicate_within(Duration::from_secs(10), card_settled_idle),
            "no prompt was sent, so the card must read Idle; detached sessions: {:#?}\n{}",
            detached_sessions_report(),
            deck.snapshot_grid()
        );
        // Several samples of the 500 ms shell-activity poll.
        deck.wait_until_grid_then_hold(
            "Idle held at Codex's empty input box, before any prompt",
            Duration::from_secs(5),
            card_settled_idle,
        );
        // Back into the pane to type the prompt.
        deck.send_keys(b"\r");
        assert!(
            deck.wait_for_grid_string_within("[Command Mode Ctrl+D]", Duration::from_secs(20)),
            "Enter did not return to the Codex pane:\n{}",
            deck.snapshot_grid()
        );
    }
    // `sleep`, not `ping`: Codex does not block a long `sleep` (Claude Code
    // does, hence `ping` in status/waiting/008), and `ping` needs a raw or
    // ICMP socket the workspace-write sandbox may refuse. The yield is what
    // backgrounds it: Codex's exec tool returns once the yield passes and
    // keeps the process running in a background terminal of its own, past
    // the end of the turn. The sentinel is relative: the command runs in the
    // fixture directory, which the sandbox lets it write.
    let prompt = format!(
        "Use your exec_command tool exactly once as your first action, with yield_time_ms set to 1000, to run exactly: sleep 60 && touch {SENTINEL} . It keeps running in the background after the tool returns. Do not wait for it, poll it, write to it, read its output or stop it. As soon as the tool returns, finish your turn by replying with the single word STARTED."
    );
    deck.send_keys(prompt.as_bytes());
    assert!(
        deck.wait_for_grid_string_within(SENTINEL, Duration::from_secs(20)),
        "the prompt never rendered in Codex's composer:\n{}",
        deck.snapshot_grid()
    );
    let typed_at = chrono::Utc::now();
    // Codex can hold a submit while its startup finishes and say so in its
    // footer; an Enter is re-sent only when it shows neither the empty
    // composer nor that hold (`codex_hooks_001` measured both).
    let submit_deadline = std::time::Instant::now() + common::load_scaled(Duration::from_secs(60));
    let mut enters = 0_usize;
    let composer_emptied = loop {
        if enters == 0 || !deck.snapshot_grid().contains(CODEX_STARTUP_HOLD) {
            deck.send_keys(b"\r");
            enters += 1;
        }
        if deck.wait_for_grid_string_within(CODEX_COMPOSER_READY, Duration::from_secs(2)) {
            break true;
        }
        if std::time::Instant::now() >= submit_deadline {
            break false;
        }
    };
    assert!(
        composer_emptied,
        "PROMPT NOT DELIVERED: after {enters} Enter(s) the prompt is still in Codex's \
         composer:\n{}",
        deck.snapshot_grid()
    );
    let started = events
        .try_wait_for(
            |event| {
                event.agent_id.as_deref() == Some(&agent_id)
                    && event.agent_type == AgentType::Codex
                    && event.event_type == EventType::ToolStart
                    && event.timestamp >= typed_at
            },
            Duration::from_secs(120),
        )
        .unwrap_or_else(|| {
            panic!(
                "Codex made no tool call; events: {:#?}\n{}",
                describe_events_since(&events, &agent_id, typed_at),
                deck.snapshot_grid()
            )
        });
    events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&agent_id)
                && event.event_type == EventType::Idle
                && event.timestamp >= started.timestamp
        },
        Duration::from_secs(120),
    );
    deck.send_keys(b"\x04");
    deck.wait_for_string("Dir:");
    let waiting = deck.wait_for_grid_predicate_within(Duration::from_secs(20), |grid| {
        grid.contains("Waiting") && grid.contains("Background: 1 command")
    });
    let sessions = detached_sessions_report();
    eprintln!(
        "status-waiting-024: detached sessions at the Waiting check ({}):\n{}",
        sessions.len(),
        sessions.join("\n")
    );
    assert!(
        waiting,
        "the turn that started the command ended while it runs, so the card must read Waiting \
         with its background line; detached sessions: {sessions:#?}; events: {:#?}\n{}",
        describe_events_since(&events, &agent_id, typed_at),
        deck.snapshot_grid()
    );
    // The watermark the completion-wake observation keeps events from, taken
    // before the sentinel is found absent below, so it precedes the exit.
    let running_at = chrono::Utc::now();
    assert!(
        !sentinel_path.exists(),
        "the Waiting card was only checked once the command had already finished — the run \
         proves nothing about Waiting while it runs"
    );

    assert!(
        common::wait_for_path(&sentinel_path, Duration::from_secs(120)),
        "the background command never finished on its own:\n{}",
        deck.snapshot_grid()
    );
    settle_after_exit(&deck, &events, &agent_id, "status-waiting-024", running_at);
}

/// Scenario: On a host where `codex` exists only inside the launcher (the `devbox run` shape), start real interactive Codex through Ctrl+N as a shell command line in a pane declared as Codex, so the deck cannot get its hooks trusted and Codex starts its home's shared app-server daemon. No prompt is ever sent: once Codex waits at its empty input box the card settles on Idle and never reads Working (issue #2950).
#[spec("status/shell-activity/009")]
#[test]
fn shell_activity_009_real_codex_behind_a_launcher_reads_idle_before_any_prompt() {
    skip_unless!(common::check_codex_available());
    const NAME: &str = "activity-009-codex";
    let codex_dir = std::env::var_os("PATH")
        .and_then(|path| {
            std::env::split_paths(&path).find(|dir| {
                let candidate = dir.join("codex");
                // Not the deck's telemetry shim, which a deck pane's `PATH`
                // can carry ahead of the real Codex.
                candidate.is_file() && !dot_agent_deck::telemetry::shim::is_shim_file(&candidate)
            })
        })
        .expect("the available Codex resolves on PATH");
    let deck_dir = common::contained_deck_path_dir();
    let deck = TuiDeck::builder()
        .with_pty_size(180, 45)
        .with_env("PATH", format!("{}:/usr/bin:/bin", deck_dir.display()))
        .with_imported_codex_credentials()
        .launch_with_fixture("codex-live");
    let _daemons = CodexDaemonReaper::new(&deck);
    assert!(deck.wait_for_grid_string_within("No active agents", Duration::from_secs(30)));
    let events = deck.subscribe_events();
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    deck.wait_for_string("┌ New Agent");
    deck.send_keys(b"\x1b[C"); // Issue #2895: as in `status/waiting/024`, Right → No mode.
    deck.send_keys(b"\t");
    deck.send_keys(NAME.as_bytes());
    deck.send_keys(b"\t");
    // No `-c`: any override puts Codex in embedded mode, with no daemon.
    deck.send_keys(
        format!(
            "dot-agent-deck wrap --agent codex -- sh -c 'PATH=\"{}:/usr/bin:/bin\" exec codex --model {} --sandbox workspace-write --ask-for-approval never'",
            codex_dir.display(),
            common::codex_test_model()
        )
        .as_bytes(),
    );
    let (col, row) = deck.wait_for_in_grid("[Submit]");
    deck.click(col, row);
    assert!(
        deck.wait_for_grid_string_within(CODEX_COMPOSER_READY, Duration::from_secs(90)),
        "interactive Codex not ready:\n{}",
        deck.snapshot_grid()
    );
    let agent_id = common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|r| r.display_name.as_deref().is_some_and(|n| n.ends_with(NAME)))
        .expect("the Codex agent's record")
        .id;
    wait_for_codex_daemon(&deck);
    // Codex asks about the deck's untrusted hooks over its composer. Esc
    // continues without them, back to the empty input box.
    if deck.wait_for_grid_string_within("Hooks need review", Duration::from_secs(10)) {
        deck.send_keys(b"\x1b");
        assert!(
            deck.wait_for_grid_predicate_within(Duration::from_secs(20), |grid| grid
                .contains(CODEX_COMPOSER_READY)
                && !grid.contains("Hooks need review")),
            "Codex did not return to its input box:\n{}",
            deck.snapshot_grid()
        );
    }
    // Untrusted, the card shows Thinking while Codex redraws, so a late redraw
    // of its start screen may leave Idle for a moment. What must not happen is
    // Working: watched over many samples of the 500 ms shell-activity poll.
    let worked = deck
        .wait_for_grid_predicate_within(Duration::from_secs(12), |grid| grid.contains("Working"));
    let settled = deck.wait_for_grid_predicate_within(Duration::from_secs(15), card_settled_idle);
    let busy = events.snapshot().iter().any(|event| {
        event.agent_id.as_deref() == Some(&agent_id) && event.event_type == EventType::ShellBusy
    });
    assert!(
        settled && !worked && !busy,
        "no prompt was sent, so the card must settle on Idle and never read Working \
         (settled={settled}, worked={worked}, ShellBusy sent={busy}); detached sessions: {:#?}; \
         events: {:#?}\n{}",
        detached_sessions_report(),
        describe_events_since(&events, &agent_id, chrono::DateTime::UNIX_EPOCH),
        deck.snapshot_grid()
    );
}

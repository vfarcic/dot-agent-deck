#![cfg(all(feature = "e2e", feature = "e2e-live", unix))]

//! Real interactive agents answering permission prompts and whole forms.
//! Cost: short turns on cheap models; requires the developer's credentials.

dot_agent_deck_test_harness::link!();
#[path = "common/questions.rs"]
mod questions;

use common::TuiDeck;
use dot_agent_deck::agent_registry::{CLAUDE_CODE_QUESTIONS, MenuKind};
use dot_agent_deck::question::{OptionRole, QuestionKind};
use questions::*;
use spec::spec;

fn claude() -> TuiDeck {
    TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("PATH", path())
        .with_env(
            "DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS",
            QUESTION_DAEMON_MAX_LIFETIME_SECS,
        )
        .with_imported_claude_credentials()
        .with_claude_trust_workdir()
        .with_continue_session("question-haiku", "claude --model claude-haiku-4-5-20251001 --permission-mode default --tools Bash,AskUserQuestion")
        .launch_with_fixture("minimal")
}

fn submit_claude(deck: &TuiDeck, id: &str, prompt: &str, probe: &str) {
    visible(deck, "Claude Code v");
    let events = deck.subscribe_events();
    deck.submit_claude_prompt(&events, id, prompt, probe);
}

/// The number Claude Code draws beside No, read off its screen: Claude draws
/// "Yes, and switch to auto mode" only where auto mode is available to the
/// account, so No's number moves with it and only the screen says which it is.
fn screen_no(deck: &TuiDeck) -> u32 {
    // Claude Code 2.1.346 draws the hint as "esc to cancel"; earlier releases
    // capitalised it.
    assert!(
        deck.wait_for_grid_predicate_within(TURN, |grid| grid
            .to_lowercase()
            .contains("esc to cancel")),
        "pane never displayed the prompt's \"esc to cancel\" hint:\n{}",
        deck.snapshot_grid()
    );
    drawn_number(deck, "No")
}

/// The card's question is Claude's permission menu, and the pane draws it.
fn assert_claude_permission(deck: &TuiDeck, q: &dot_agent_deck::question::PendingQuestion) {
    let options = &q.questions[0].options;
    assert_eq!(options[0].label, "Yes");
    assert_eq!(options[0].role, OptionRole::AllowOnce);
    assert_eq!(options.last().unwrap().label, "No");
    assert_eq!(options.last().unwrap().role, OptionRole::Deny);
    visible(deck, "1. Yes");
    visible(deck, &format!("{}. No", screen_no(deck)));
    if let Some(always) = options.iter().find(|o| o.role == OptionRole::AllowAlways) {
        visible(deck, &always.label);
    }
}

/// Scenario: Ask interactive Haiku to touch a uniquely named file outside its
/// working folder, observe Needs Input and the permission menu, and allow once
/// by typing the number Claude draws beside Yes. The file appears and the live
/// agent finishes its turn.
#[spec("question/live/001")]
#[test]
fn question_live_001_claude_permission_allow_once_continues() {
    skip_unless!(common::check_claude_available());
    let target = common::harness_tempdir().unwrap();
    let sentinel = target.path().join("question_touch_71c9a24e.txt");
    let deck = claude();
    let id = agent_id(&deck);
    let prompt = format!(
        "Use Bash to run exactly touch {}. This is the question_touch_71c9a24e check. Do not use another tool or alter the command. After it succeeds, say done and stop.",
        quote(sentinel.to_str().unwrap())
    );
    submit_claude(&deck, &id, &prompt, "question_touch_71c9a24e");
    let q = pending(&deck, &id, QuestionKind::Permission);
    assert_claude_permission(&deck, &q);
    deck.send_keys(b"\x04");
    visible(&deck, "Needs Input");
    deck.send_keys(b"\r");
    visible(&deck, "1. Yes");
    assert!(!sentinel.exists(), "command ran before approval");
    press_option(&deck, "Yes");
    assert!(
        common::wait_until(TURN, || sentinel.is_file()),
        "approved command never created sentinel:\n{}",
        deck.snapshot_grid()
    );
    finished(&deck, &id);
    deck.send_keys(b"\x04");
    visible(&deck, "Idle");
}

/// Scenario: Interactive Haiku asks a two-question form with multiple sizes.
/// Answer it at the keyboard: the number beside Green, then the numbers beside
/// Small and Large (each until its box shows checked), then submit; the pane reports all three chosen labels and
/// the pending form clears.
#[spec("question/live/002")]
#[test]
fn question_live_002_claude_whole_multiselect_form() {
    skip_unless!(common::check_claude_available());
    let deck = claude();
    let id = agent_id(&deck);
    let prompt = format!(
        "question_form_248bf106: Use AskUserQuestion. {FORM_PROMPT} The second question must set multiSelect true."
    );
    submit_claude(&deck, &id, &prompt, "question_form_248bf106");
    let q = pending(&deck, &id, QuestionKind::Choice);
    assert_form(&q, true, "Type something else");
    for question in &q.questions {
        let appended: Vec<_> = question.options[3..]
            .iter()
            .map(|o| (o.label.as_str(), o.role))
            .collect();
        assert_eq!(
            appended,
            [("Type something else", OptionRole::FreeText)],
            "Claude Code appends only its free-text option (issue #2805)"
        );
    }
    // The deck lists the newest release's options whatever is installed (it
    // does not probe the version for a form); the screen shows the options of
    // the release under test, which `DAD_AGENT_BIN` may pin to an older one.
    let release = installed_claude_release();
    eprintln!("Claude Code release under test: {release:?}");
    let (drawn, not_drawn): (Vec<_>, Vec<_>) = CLAUDE_CODE_QUESTIONS
        .menu(MenuKind::ChoiceAppended)
        .iter()
        .partition(|o| o.drawn_on(Some(release)));
    for option in &drawn {
        visible(&deck, option.label);
    }
    let screen = deck.snapshot_grid();
    for option in &not_drawn {
        assert!(
            !screen.contains(option.label),
            "Claude Code {release:?} does not draw {:?}:\n{screen}",
            option.label
        );
    }
    // A digit on a single-select question chooses and moves on; on the
    // multi-select one it toggles, and the review tab submits.
    press_option(&deck, "Green");
    visible(&deck, "Which sizes?");
    toggle_option(&deck, "Small");
    toggle_option(&deck, "Large");
    assert!(
        deck.send_keys_until_grid_string_within(b"\t", "Submit answers", TURN),
        "Claude Code never showed the form's review tab:\n{}",
        deck.snapshot_grid()
    );
    press_option(&deck, "Submit answers");
    finished(&deck, &id);
    visible(&deck, "Green|Small|Large");
}

/// The Claude Code release the harness's `PATH` resolves, which a pane spawns.
fn installed_claude_release() -> (u64, u64, u64) {
    let output = std::process::Command::new("claude")
        .arg("--version")
        .env("PATH", path())
        .output()
        .expect("claude --version runs");
    let line = String::from_utf8(output.stdout).unwrap();
    let version = semver::Version::parse(line.split_whitespace().next().unwrap_or_default())
        .unwrap_or_else(|e| panic!("unparseable claude --version {line:?}: {e}"));
    (version.major, version.minor, version.patch)
}

/// Scenario: Deny a genuine held Haiku permission prompt by typing the number Claude draws beside No.
/// The question clears from the card at once while the card stays on Needs
/// Input, where Claude's "What should Claude do instead?" leaves it; the denied
/// command never creates its sentinel file.
#[spec("question/live/003")]
#[test]
fn question_live_003_claude_keyboard_deny_clears_the_question() {
    skip_unless!(common::check_claude_available());
    let target = common::harness_tempdir().unwrap();
    let sentinel = target.path().join("question_deny_bf1377d2.txt");
    let deck = claude();
    let id = agent_id(&deck);
    let prompt = format!(
        "question_deny_bf1377d2: Use Bash exactly once to run touch {}. If denied, stop immediately without retrying.",
        quote(sentinel.to_str().unwrap())
    );
    submit_claude(&deck, &id, &prompt, "question_deny_bf1377d2");
    let q = pending(&deck, &id, QuestionKind::Permission);
    assert_claude_permission(&deck, &q);
    let no = screen_no(&deck);
    deck.send_keys(no.to_string().as_bytes());
    cleared(&deck, &id);
    visible(&deck, "Interrupted");
    // Claude reports nothing after an interrupted call, and the closed hold
    // says nothing about where the agent went, so the card keeps Needs Input.
    assert_eq!(
        snapshot(&deck, &id).map(|live| live.status),
        Some(dot_agent_deck::state::SessionStatus::WaitingForInput),
        "the keyboard denial must clear the question without moving the status:\n{}",
        deck.snapshot_grid()
    );
    assert!(!sentinel.exists(), "keyboard-denied command ran");
}

/// The Codex tests run on a cheap model only.
fn cheap_codex_model() -> Result<(), String> {
    let model = common::codex_test_model();
    if model.contains("mini") || model == "gpt-5.6-luna" {
        Ok(())
    } else {
        Err(
            "question/live/004 and 010 require a cheap mini or gpt-5.6-luna model in DOT_AGENT_DECK_CODEX_TEST_MODEL"
                .to_string(),
        )
    }
}

/// A deck with one real interactive Codex that asks before it leaves its
/// read-only sandbox.
fn codex() -> TuiDeck {
    let command = format!(
        "codex --model {} --sandbox read-only --ask-for-approval on-request -c 'model_reasoning_effort=\"low\"'",
        quote(common::codex_test_model())
    );
    TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("PATH", path())
        .with_env(
            "DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS",
            QUESTION_DAEMON_MAX_LIFETIME_SECS,
        )
        .with_imported_codex_credentials()
        .with_continue_session("question-codex", command)
        .launch_with_fixture("minimal")
}

/// Prompt Codex to run one command it must ask approval for.
fn ask_codex_to_touch(deck: &TuiDeck, sentinel: &std::path::Path) {
    submit(
        deck,
        &format!(
            "Run exactly touch {} using the shell with sandbox_permissions require_escalated and a justification asking approval. Do not use apply_patch or retry without approval. After success say done and stop.",
            quote(sentinel.to_str().unwrap())
        ),
        "Ask Codex to do anything",
    );
}

/// Scenario: Codex on a cheap model asks to run a command outside its read-only sandbox, then a two-question Plan form.
/// The card shows each question while the keyboard answers it by the numbers Codex draws, creating the sentinel and reporting the choices.
#[spec("question/live/004")]
#[test]
fn question_live_004_codex_permission_and_whole_form_by_keys() {
    skip_unless!(cheap_codex_model());
    skip_unless!(common::check_codex_available());
    let target = common::harness_tempdir().unwrap();
    let sentinel = target.path().join("question_codex_93de612b.txt");
    let deck = codex();
    let id = agent_id(&deck);
    visible(&deck, "Ask Codex to do anything");
    ask_codex_to_touch(&deck, &sentinel);
    let q = pending(&deck, &id, QuestionKind::Permission);
    assert_eq!(
        q.questions[0]
            .options
            .iter()
            .map(|o| o.label.as_str())
            .collect::<Vec<_>>(),
        [
            "Yes, proceed",
            "Yes, and don't ask again for commands that start with the prefix shown",
            "No, and tell Codex what to do differently"
        ]
    );
    visible(&deck, "Yes, proceed");
    visible(&deck, "No, and tell Codex what to do differently");
    assert!(!sentinel.exists());
    press_option(&deck, "Yes, proceed");
    assert!(
        common::wait_until(TURN, || sentinel.is_file()),
        "Codex command did not run:\n{}",
        deck.snapshot_grid()
    );
    finished(&deck, &id);
    visible(&deck, "Ask Codex to do anything");
    let mode_deadline = std::time::Instant::now() + TURN;
    let mut plan_mode = false;
    while std::time::Instant::now() < mode_deadline {
        // The slash-menu description also says "Plan mode". Require the
        // actual footer, and retry if Codex has not finished its turn yet.
        if deck.snapshot_grid().contains("Ask Codex to do anything") {
            deck.send_keys(b"/plan");
        }
        deck.send_keys(b"\r");
        if deck.wait_for_grid_predicate_within(std::time::Duration::from_secs(2), |grid| {
            // The footer names the mode beside the folder, or, from Codex
            // 0.169.0, on the line below it with its cycling hint.
            grid.lines().any(|line| {
                line.contains("Plan mode")
                    && (line.contains(deck.workdir().to_string_lossy().as_ref())
                        || line.contains("Plan mode (shift+tab to cycle)"))
            })
        }) {
            plan_mode = true;
            break;
        }
    }
    assert!(
        plan_mode,
        "Codex did not enter Plan mode:\n{}",
        deck.snapshot_grid()
    );
    submit(
        &deck,
        &format!("Use request_user_input. {FORM_PROMPT} Both questions are single select."),
        "Ask Codex to do anything",
    );
    let q = pending(&deck, &id, QuestionKind::Choice);
    assert_form(&q, false, "None of the above");
    visible(&deck, "None of the above");
    // A digit answers the current question and moves to the next; the last
    // one submits the form.
    press_option(&deck, "Green");
    visible(&deck, "Large");
    press_option(&deck, "Large");
    finished(&deck, &id);
    visible(&deck, "Green|Large");
}

/// Scenario: Codex on a cheap model asks to run a command outside its
/// read-only sandbox, and the person denies it by typing the number Codex draws
/// beside No. With no further prompt, the question leaves the card and the
/// card reads Idle, because Codex reports the interrupted turn; the denied
/// command never creates its sentinel file (issue #2927).
#[spec("question/live/010")]
#[test]
fn question_live_010_codex_keyboard_deny_clears_the_question() {
    skip_unless!(cheap_codex_model());
    skip_unless!(common::check_codex_available());
    let target = common::harness_tempdir().unwrap();
    let sentinel = target.path().join("question_codex_deny_5b1e40a7.txt");
    let deck = codex();
    let id = agent_id(&deck);
    visible(&deck, "Ask Codex to do anything");
    ask_codex_to_touch(&deck, &sentinel);
    pending(&deck, &id, QuestionKind::Permission);
    press_option(&deck, "No, and tell Codex what to do differently");
    cleared(&deck, &id);
    finished(&deck, &id);
    assert!(!sentinel.exists(), "keyboard-denied command ran");
}

/// Scenario: OpenCode on a cheap model asks permission for Bash and then asks a form
/// with one multiselect question. The card shows each question while the
/// keyboard answers it in OpenCode's own dialog; the sentinel appears, the
/// form closes, and the chosen labels are reported.
#[spec("question/live/005")]
#[test]
fn question_live_005_opencode_permission_and_multiselect_reply() {
    skip_unless!(if common::opencode_test_model().contains("mini")
        || common::opencode_test_model() == "openai/gpt-5.6-luna"
        || common::opencode_test_model() == common::OPENCODE_TEST_MODEL_DEFAULT
    {
        Ok(())
    } else {
        Err("question/live/005 requires the default Haiku model or a cheap mini or openai/gpt-5.6-luna override in DOT_AGENT_DECK_OPENCODE_TEST_MODEL".to_string())
    });
    skip_unless!(common::check_opencode_available());
    let config = common::harness_tempdir().unwrap();
    let settings = config.path().join("opencode.json");
    // PRD #2050: the model rides in the config too, because OpenCode 2.x's
    // top-level `opencode` takes no `--model`
    // (`common::opencode_interactive_command`).
    std::fs::write(
        &settings,
        serde_json::json!({
            "$schema": "https://opencode.ai/config.json",
            "model": common::opencode_test_model(),
            "permission": {"bash": "ask"},
        })
        .to_string(),
    )
    .unwrap();
    let command = common::opencode_interactive_command(false, false, "");
    let deck = TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("PATH", path())
        .with_env(
            "DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS",
            QUESTION_DAEMON_MAX_LIFETIME_SECS,
        )
        .with_env("OPENCODE_CONFIG", settings.to_string_lossy())
        .with_imported_opencode_credentials()
        .with_continue_session("question-opencode", command)
        .launch_with_fixture("minimal");
    // Bash is configured to ask. Keep its target inside the project so an
    // unrelated external-directory permission cannot become the first question.
    let sentinel = deck.workdir().join("question_opencode_542c01e8.txt");
    let id = agent_id(&deck);
    visible(&deck, "Ask anything");
    visible(&deck, common::OPENCODE_SUBMIT_READY);
    submit(
        &deck,
        &format!(
            "Use bash exactly once to run only touch {}. Do not list files, check paths, add commands, or use another tool. After success stop and report done.",
            quote(sentinel.to_str().unwrap())
        ),
        "Ask anything",
    );
    let mut q = pending(&deck, &id, QuestionKind::Permission);
    // OpenCode 1.19.0 asks for the sentinel's directory before the command,
    // even inside the deck's working folder [observed 2026-11-09 with
    // `openai/gpt-5.6-luna`]: allow that one at the keyboard too, and go on
    // with the command's own prompt.
    if q.tool
        .as_ref()
        .is_some_and(|t| t.name == "external_directory")
    {
        opencode_allow_once(&deck);
        let directory = q.id.clone();
        assert!(
            common::wait_until(TURN, || snapshot(&deck, &id)
                .and_then(|s| s.pending_question)
                .is_some_and(|p| p.id != directory && p.kind == QuestionKind::Permission)),
            "no command permission after the directory one:\n{}",
            deck.snapshot_grid()
        );
        q = snapshot(&deck, &id)
            .and_then(|s| s.pending_question)
            .expect("the command's permission");
    }
    assert_eq!(
        q.questions[0]
            .options
            .iter()
            .map(|o| o.label.as_str())
            .collect::<Vec<_>>(),
        ["Allow once", "Allow always", "Reject"]
    );
    visible(&deck, "Allow once");
    // OpenCode's own dialog: 2.x labels the second option `Always allow`
    // (measured on 2.2.5) where 1.x said `Allow always`; the deck's labels
    // asserted above are the deck's, not OpenCode's.
    visible(
        &deck,
        if common::opencode_test_is_v2() {
            "Always allow"
        } else {
            "Allow always"
        },
    );
    assert!(!sentinel.exists());
    opencode_allow_once(&deck);
    assert!(
        common::wait_until(TURN, || sentinel.is_file()),
        "OpenCode command did not run; approved={q:?}; live={:?}\n{}",
        snapshot(&deck, &id),
        deck.snapshot_grid()
    );
    finished(&deck, &id);
    submit(
        &deck,
        &format!("Use question. {FORM_PROMPT} The second question must set multiple true."),
        "Ask anything",
    );
    let q = pending(&deck, &id, QuestionKind::Choice);
    assert_form(&q, true, "Type your own answer");
    opencode_answer_form(&deck);
    finished(&deck, &id);
    visible(&deck, "Green|Small|Large");
}

/// Allow OpenCode's permission dialog once at the keyboard: its first
/// option, Allow once, is the one selected when the dialog opens, and Enter
/// confirms it.
fn opencode_allow_once(deck: &TuiDeck) {
    visible(deck, "Allow once");
    deck.send_keys(b"\r");
}

/// Answer the colour-and-sizes form in OpenCode's own question dialog at the
/// keyboard: Green on the first question, Small and Large toggled on the
/// second (multi-select), then Tab to its Submit tab and Enter.
fn opencode_answer_form(deck: &TuiDeck) {
    press_option(deck, "Green");
    visible(deck, "Which sizes?");
    press_option(deck, "Small");
    press_option(deck, "Large");
    assert!(
        deck.wait_for_grid_predicate_within(TURN, |grid| grid.contains("[✓] Large")),
        "OpenCode never ticked Large:\n{}",
        deck.snapshot_grid()
    );
    deck.send_keys(b"\t");
    // The Submit tab reviews the choices and names Enter as its key.
    visible(deck, "enter submit");
    visible(deck, "Sizes: Small, Large");
    deck.send_keys(b"\r");
}

/// Scenario: Ask interactive Haiku to touch a uniquely named file, with the
/// question notification set to one minute, and leave its permission prompt
/// unanswered. The hook the deck installed holds it with the longest timeout
/// Claude Code keeps; the card shows `QUESTION` and the prompt's age; after a
/// minute the TUI sends exactly one terminal notification for it; and the
/// prompt, still open, is allowed at the keyboard, so the file appears
/// (issue #2075).
#[spec("question/live/008")]
#[test]
fn question_live_008_claude_unanswered_permission_shows_its_age_notifies_once_and_is_answered() {
    skip_unless!(common::check_claude_available());
    let target = common::harness_tempdir().unwrap();
    let sentinel = target.path().join("question_wait_5d0e7a31.txt");
    let config = target.path().join("config.toml");
    std::fs::write(&config, "[notifications]\nquestion_after_minutes = 1\n").unwrap();
    let deck = TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("PATH", path())
        .with_env(
            "DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS",
            QUESTION_DAEMON_MAX_LIFETIME_SECS,
        )
        .with_env("DOT_AGENT_DECK_CONFIG", config.to_string_lossy())
        .with_imported_claude_credentials()
        .with_claude_trust_workdir()
        .with_continue_session("question-haiku", "claude --model claude-haiku-4-5-20251001 --permission-mode default --tools Bash,AskUserQuestion")
        .launch_with_fixture("minimal");
    let settings: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(deck.home_dir().join(".claude/settings.json"))
            .expect("the deck installed Claude Code's hooks"),
    )
    .unwrap();
    assert_eq!(
        settings["hooks"]["PermissionRequest"][0]["hooks"][0]["timeout"],
        dot_agent_deck::hooks_manage::PERMISSION_REQUEST_HOOK_TIMEOUT_SECS,
        "{settings}"
    );
    let id = agent_id(&deck);
    let prompt = format!(
        "Use Bash to run exactly touch {}. This is the question_wait_5d0e7a31 check. Do not use another tool or alter the command. After it succeeds, say done and stop.",
        quote(sentinel.to_str().unwrap())
    );
    submit_claude(&deck, &id, &prompt, "question_wait_5d0e7a31");
    let q = pending(&deck, &id, QuestionKind::Permission);
    assert_claude_permission(&deck, &q);
    deck.send_keys(b"\x04");
    visible(&deck, "QUESTION ");
    assert!(
        deck.wait_for_stream_string_within(
            "\x1b]9;Question waiting 1m",
            std::time::Duration::from_secs(90)
        ),
        "no notification after a minute unanswered:\n{}",
        deck.snapshot_grid()
    );
    // Still exactly one five seconds on: the TUI checks every frame, so a
    // second notification would land well inside the hold.
    deck.wait_until_grid_then_hold(
        "the prompt has notified exactly once",
        std::time::Duration::from_secs(5),
        |_| deck.stream_text().matches("\x1b]9;").count() == 1,
    );
    assert_eq!(
        deck.stream_text().matches("\x1b]9;").count(),
        1,
        "the prompt notified more than once"
    );
    assert!(!sentinel.exists(), "command ran before approval");
    deck.send_keys(b"\r");
    visible(&deck, "1. Yes");
    press_option(&deck, "Yes");
    assert!(
        common::wait_until(TURN, || sentinel.is_file()),
        "approved command never created sentinel after the wait:\n{}",
        deck.snapshot_grid()
    );
    finished(&deck, &id);
}
